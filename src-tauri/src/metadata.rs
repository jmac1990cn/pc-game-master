//! 游戏基本信息库：根据 Steam appid 抓取元数据并缓存到本地（对应原 metadata.js）。
//!   - 游戏名（中文优先）：Steam 商店 API appdetails（cc=us&l=schinese → english → 国区兜底）
//!   - 手柄支持档位 + 官方图片地址：同一次 appdetails 完整响应（不能带 filters=basic）
//!   - 封面 / 背景 / 徽标：Steam CDN 多候选（双图床、商店官方图兜底），按真实格式落盘
//!   - 图片缓存：cacheImages 开启时下载到 userData/assets/<id>/ 或 userData/images/<appid>/
//!
//! 所有网络调用走 netfetch（reqwest + 系统代理）；下载失败区分「服务器明确 404」与「连不上」，
//! 只有明确答复过才记 tried，避免网络恢复后永远补不上。

#![allow(dead_code)]

use crate::games::vstr;
use crate::netfetch;
use crate::store::Store;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const META_V: i64 = 2;
pub const ASSET_V: i64 = 4;
pub const CTRL_V: i64 = 2;
pub const DETAIL_V: i64 = 2;

const CDN: &str = "https://cdn.cloudflare.steamstatic.com/steam/apps";
const CDN_AKAMAI: &str = "https://cdn.akamai.steamstatic.com/steam/apps";
const STORE_API: &str = "https://store.steampowered.com/api/appdetails";
const TIMEOUT_MS: u64 = 15_000;
const CDN_IMG_TIMEOUT_MS: u64 = 15_000;
const NET_ERROR_BUDGET: u32 = 2;
const NAME_CHUNK: usize = 12;

/* ----------------------------- 纯函数 ----------------------------- */

/// 是否本地路径（本地缓存 vs 远程链接）
pub fn is_local_file(p: &str) -> bool {
    if p.is_empty() {
        return false;
    }
    let b = p.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
        || p.starts_with('/')
}

/// 是否远程链接
pub fn is_remote_url(p: &str) -> bool {
    let low = p.to_ascii_lowercase();
    low.starts_with("http://") || low.starts_with("https://")
}

/// 名字里是否含中日文字符
pub fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        let u = c as u32;
        (0x3040..=0x30ff).contains(&u)
            || (0x3400..=0x4dbf).contains(&u)
            || (0x4e00..=0x9fff).contains(&u)
            || (0xf900..=0xfaff).contains(&u)
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub url: String,
    pub fallback: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ExtraImages {
    pub store_background: Option<String>,
    pub header_image: Option<String>,
    pub screenshot: Option<String>,
}

/// 每个「图名」在多个图床上各生成一条候选，同名两个域名相邻
fn build_candidates(appid: &str, entries: &[(&str, bool)]) -> Vec<Candidate> {
    let mut out = Vec::new();
    for (name, fallback) in entries {
        for base in [CDN, CDN_AKAMAI] {
            out.push(Candidate {
                url: format!("{}/{}/{}", base, appid, name),
                fallback: *fallback,
            });
        }
    }
    out
}

fn cover_candidates(appid: &str, extra: &ExtraImages) -> Vec<Candidate> {
    let mut out = build_candidates(
        appid,
        &[
            ("library_600x900_2x.jpg", false),
            ("library_600x900.jpg", false),
            ("capsule_616x353.jpg", true),
        ],
    );
    if let Some(u) = extra.store_background.as_deref().filter(|s| !s.is_empty()) {
        out.push(Candidate { url: u.to_string(), fallback: true });
    }
    if let Some(u) = extra.header_image.as_deref().filter(|s| !s.is_empty()) {
        out.push(Candidate { url: u.to_string(), fallback: true });
    }
    if let Some(u) = extra.screenshot.as_deref().filter(|s| !s.is_empty()) {
        out.push(Candidate { url: u.to_string(), fallback: true });
    }
    out.extend(build_candidates(appid, &[("header.jpg", true)]));
    out
}

fn background_candidates(appid: &str, extra: &ExtraImages) -> Vec<Candidate> {
    let mut out = build_candidates(appid, &[("library_hero.jpg", false)]);
    if let Some(u) = extra.store_background.as_deref().filter(|s| !s.is_empty()) {
        out.push(Candidate { url: u.to_string(), fallback: false });
    }
    if let Some(u) = extra.screenshot.as_deref().filter(|s| !s.is_empty()) {
        out.push(Candidate { url: u.to_string(), fallback: false });
    }
    out.extend(build_candidates(
        appid,
        &[
            ("page_bg_raw.jpg", false),
            ("capsule_616x353.jpg", true),
            ("header.jpg", true),
        ],
    ));
    out
}

fn logo_candidates(appid: &str) -> Vec<Candidate> {
    build_candidates(appid, &[("logo.png", false), ("logo_2x.png", false)])
}

/// 某类图的候选列表（顺序与完整性是核心）
pub fn asset_candidates(appid: &str, kind: &str, extra: &ExtraImages) -> Vec<Candidate> {
    match kind {
        "cover" => cover_candidates(appid, extra),
        "background" => background_candidates(appid, extra),
        "logo" => logo_candidates(appid),
        _ => Vec::new(),
    }
}

/// 本地缓存文件名（同一 appid 只留一份，重抓即覆盖）
pub fn asset_file_name(kind: &str, url: &str) -> String {
    if kind == "logo" {
        let low = url.to_ascii_lowercase();
        if low.ends_with(".png") || low.contains(".png?") {
            return "logo.png".to_string();
        }
        return "logo.jpg".to_string();
    }
    format!("{}.jpg", kind)
}

/// 记录是否需要重抓资源
pub fn needs_asset_retry(md: &Value, cache_images: bool) -> bool {
    if md.is_null() || md.get("appid").is_none() {
        return true;
    }
    if md.get("assetV").and_then(|v| v.as_i64()) != Some(ASSET_V) {
        return true;
    }
    let detail_ok = md.get("detailV").and_then(|v| v.as_i64()) == Some(DETAIL_V);
    let has_cover = md.get("cover").and_then(|v| v.as_str()).map(|s| !s.is_empty()).unwrap_or(false);
    let has_bg = md.get("background").and_then(|v| v.as_str()).map(|s| !s.is_empty()).unwrap_or(false);
    if !detail_ok && (!has_cover || !has_bg) {
        return true;
    }
    if cache_images {
        let flag = |k: &str| md.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
        if md.get("cover").and_then(|v| v.as_str()).map(is_remote_url).unwrap_or(false) && !flag("coverTried") {
            return true;
        }
        if md.get("background").and_then(|v| v.as_str()).map(is_remote_url).unwrap_or(false) && !flag("bgTried") {
            return true;
        }
        if md.get("logo").and_then(|v| v.as_str()).map(is_remote_url).unwrap_or(false) && !flag("logoTried") {
            return true;
        }
    }
    if !has_bg && !md.get("bgTried").and_then(|v| v.as_bool()).unwrap_or(false) {
        return true;
    }
    false
}

/// 记录里标了本地图片路径、但文件实际已不存在（目录改名 / 被手动删除）→ 需要重抓
fn missing_local_assets(md: &Value) -> bool {
    let missing = |k: &str| {
        md.get(k)
            .and_then(|v| v.as_str())
            .map(|s| is_local_file(s) && !Path::new(s).exists())
            .unwrap_or(false)
    };
    missing("cover") || missing("background") || missing("logo")
}

/// 从 appdetails 的 data 里挑手势支持档位
pub fn pick_controller_support(d: &Value) -> Option<String> {
    if !d.is_object() {
        return None;
    }
    if let Some(cs) = d.get("controller_support").and_then(|v| v.as_str()) {
        if matches!(cs, "full" | "partial" | "none") {
            return Some(cs.to_string());
        }
    }
    let ids: Vec<i64> = d
        .get("categories")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|c| c.get("id").and_then(|v| v.as_i64())).collect())
        .unwrap_or_default();
    if ids.contains(&28) {
        return Some("full".to_string());
    }
    if ids.contains(&18) {
        return Some("partial".to_string());
    }
    None
}

pub fn build_controller_support_url(appid: &str) -> String {
    format!("{}?appids={}&cc=us&l=schinese", STORE_API, appid)
}

/* ----------------------------- 网络请求 ----------------------------- */

struct FetchNamesResult {
    names: HashMap<String, String>,
    ok: bool,
}

fn fetch_names(appids: &[String], lang: &str, cc: &str) -> FetchNamesResult {
    let mut names = HashMap::new();
    let url = format!(
        "{}?appids={}&cc={}&l={}&filters=basic",
        STORE_API,
        appids.join(","),
        cc,
        lang
    );
    let data = match netfetch::get_json(&url, &[], TIMEOUT_MS, 2) {
        Ok(v) => v,
        Err(_) => return FetchNamesResult { names, ok: false },
    };
    if !data.is_object() {
        return FetchNamesResult { names, ok: false };
    }
    for id in appids {
        if let Some(entry) = data.get(id.as_str()) {
            let success = entry.get("success").and_then(|v| v.as_bool()).unwrap_or(false);
            if let Some(name) = entry.get("data").and_then(|d| d.get("name")).and_then(|v| v.as_str()) {
                if success && !name.is_empty() {
                    names.insert(id.clone(), name.to_string());
                }
            }
        }
    }
    FetchNamesResult { names, ok: true }
}

struct SteamName {
    name: String,
    name_en: String,
    store_ok: bool,
}

fn fetch_steam_name(appid: &str) -> Option<SteamName> {
    let ids = vec![appid.to_string()];
    let zh = fetch_names(&ids, "schinese", "us");
    let en = fetch_names(&ids, "english", "us");
    let mut zh_name = zh.names.get(appid).cloned().unwrap_or_default();
    let mut store_ok = zh.ok || en.ok;
    if !has_cjk(&zh_name) {
        let cn = fetch_names(&ids, "schinese", "cn");
        if let Some(cn_name) = cn.names.get(appid) {
            if has_cjk(cn_name) {
                zh_name = cn_name.clone();
            }
        }
        store_ok = store_ok || cn.ok;
    }
    let en_name = en.names.get(appid).cloned().unwrap_or_default();
    let name = if !zh_name.is_empty() { zh_name.clone() } else { en_name.clone() };
    if name.is_empty() {
        return None;
    }
    let name_en = if !en_name.is_empty() {
        en_name
    } else if has_cjk(&zh_name) {
        String::new()
    } else {
        zh_name
    };
    Some(SteamName { name, name_en, store_ok })
}

#[derive(Debug, Default)]
struct StoreDetails {
    net_failed: bool,
    none: bool,
    controller_support: Option<String>,
    header_image: Option<String>,
    store_background: Option<String>,
    screenshot: Option<String>,
}

fn fetch_store_details(appid: &str) -> StoreDetails {
    let url = build_controller_support_url(appid);
    let data = match netfetch::get_json(&url, &[], TIMEOUT_MS, 2) {
        Ok(v) => v,
        Err(_) => return StoreDetails { net_failed: true, ..Default::default() },
    };
    if !data.is_object() {
        return StoreDetails { net_failed: true, ..Default::default() };
    }
    let Some(entry) = data.get(appid) else {
        return StoreDetails { net_failed: true, ..Default::default() };
    };
    let success = entry.get("success").and_then(|v| v.as_bool()).unwrap_or(false);
    let d = entry.get("data").filter(|v| v.is_object());
    if !success || d.is_none() {
        return StoreDetails { none: true, ..Default::default() };
    }
    let d = d.unwrap();
    let first_shot = d
        .get("screenshots")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.iter().find_map(|s| s.get("path_full").and_then(|v| v.as_str())))
        .map(|s| s.to_string());
    let store_background = d
        .get("background_raw")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| d.get("background").and_then(|v| v.as_str()).filter(|s| !s.is_empty()))
        .map(|s| s.to_string());
    StoreDetails {
        net_failed: false,
        none: false,
        controller_support: pick_controller_support(d),
        header_image: d.get("header_image").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string()),
        store_background,
        screenshot: first_shot,
    }
}

/* ----------------------------- 名称批量本地化 ----------------------------- */

pub struct LocalizeResult {
    pub updated: usize,
    pub missing: Vec<String>,
    pub network_ok: bool,
    pub total: usize,
}

/// 把若干游戏的名称本地化为中文并写回信息库；只更新 name/nameEn/nameTried，不覆盖图片
pub fn localize_names(store: &Store, entries: &[(String, String)], force: bool) -> LocalizeResult {
    let todo: Vec<(String, String)> = entries
        .iter()
        .map(|(appid, fallback)| (appid.trim().to_string(), fallback.clone()))
        .filter(|(appid, _)| !appid.is_empty() && appid.chars().all(|c| c.is_ascii_digit()))
        .filter(|(appid, _)| {
            if force {
                return true;
            }
            match store.get_metadata(appid) {
                Some(md) => !md.get("nameTried").and_then(|v| v.as_bool()).unwrap_or(false),
                None => true,
            }
        })
        .collect();

    let mut updated = 0usize;
    let mut missing: Vec<String> = Vec::new();
    let mut network_ok = true;
    let total = todo.len();
    if todo.is_empty() {
        return LocalizeResult { updated, missing, network_ok, total: 0 };
    }

    for chunk in todo.chunks(NAME_CHUNK) {
        let ids: Vec<String> = chunk.iter().map(|(a, _)| a.clone()).collect();
        let zh = fetch_names(&ids, "schinese", "us");
        let en = fetch_names(&ids, "english", "us");
        let mut zh_names = zh.names;
        let mut batch_ok = zh.ok || en.ok;

        if batch_ok && !ids.iter().any(|id| zh_names.get(id).map(|s| has_cjk(s)).unwrap_or(false)) {
            let cn = fetch_names(&ids, "schinese", "cn");
            if cn.ok {
                for (k, v) in cn.names {
                    zh_names.insert(k, v);
                }
                batch_ok = true;
            }
        }
        if !batch_ok {
            network_ok = false;
        }

        for (appid, fallback) in chunk {
            let zh_name = zh_names.get(appid).cloned().unwrap_or_default();
            let en_name = en.names.get(appid).cloned().unwrap_or_default();
            let name = if !zh_name.is_empty() { zh_name.clone() } else { en_name.clone() };
            if name.is_empty() || !batch_ok {
                missing.push(appid.clone());
                continue;
            }
            let existing = store.get_metadata(appid);
            let mut md: Map<String, Value> = match &existing {
                Some(Value::Object(m)) => m.clone(),
                _ => {
                    let mut m = Map::new();
                    m.insert("appid".into(), json!(appid));
                    m.insert("cover".into(), Value::Null);
                    m.insert("background".into(), Value::Null);
                    m.insert("logo".into(), Value::Null);
                    m.insert("source".into(), json!("unknown"));
                    m
                }
            };
            let existing_name_en = md.get("nameEn").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let name_en = if !en_name.is_empty() {
                en_name
            } else if !existing_name_en.is_empty() {
                existing_name_en
            } else if has_cjk(&zh_name) {
                String::new()
            } else if !zh_name.is_empty() {
                zh_name.clone()
            } else {
                fallback.clone()
            };
            md.insert("appid".into(), json!(appid));
            md.insert("name".into(), json!(name));
            md.insert("nameEn".into(), json!(name_en));
            md.insert("nameTried".into(), json!(batch_ok));
            store.set_metadata(&Value::Object(md));
            updated += 1;
        }
    }
    LocalizeResult { updated, missing, network_ok, total }
}

/* ----------------------------- 资源解析 ----------------------------- */

#[derive(Debug, Clone)]
struct AssetCap {
    url: Option<String>,
    local: Option<String>,
    fallback: bool,
    tried: bool,
}

fn cap(url: Option<String>, local: Option<String>, fallback: bool, tried: bool) -> AssetCap {
    AssetCap { url, local, fallback, tried }
}

fn resolve_asset(
    appid: &str,
    kind: &str,
    dir: Option<&Path>,
    remote: Option<&str>,
    existing: Option<&str>,
    existing_fallback: bool,
    force: bool,
    extra: &ExtraImages,
) -> AssetCap {
    let cached: Option<String> = match existing {
        Some(e) if is_local_file(e) && Path::new(e).exists() => Some(e.to_string()),
        _ => None,
    };
    let want_upgrade = force && existing_fallback;
    if let Some(c) = &cached {
        if !want_upgrade {
            return cap(Some(c.clone()), Some(c.clone()), existing_fallback, true);
        }
    }

    // 1) 远程原图（SteamGridDB，配了 Key 才有；当前版本 key 固定为空）
    if let Some(remote_url) = remote.filter(|s| !s.is_empty()) {
        if let Some(d) = dir {
            let dest = d.join(asset_file_name(kind, remote_url));
            let r = netfetch::download_detail(remote_url, &dest, 30_000);
            if r.ok {
                let p = r.path.unwrap_or_else(|| dest.to_string_lossy().to_string());
                return cap(Some(p.clone()), Some(p), false, true);
            }
            if r.network && cached.is_none() {
                return cap(Some(remote_url.to_string()), None, false, false);
            }
        }
        return cap(Some(remote_url.to_string()), None, false, true);
    }

    // 2) Steam CDN 多候选逐个试
    let mut net_errors = 0u32;
    let mut saw_response = false;
    for cand in asset_candidates(appid, kind, extra) {
        if let Some(d) = dir {
            let dest = d.join(asset_file_name(kind, &cand.url));
            let r = netfetch::download_detail(&cand.url, &dest, CDN_IMG_TIMEOUT_MS);
            if r.ok {
                let p = r.path.unwrap_or_else(|| dest.to_string_lossy().to_string());
                return cap(Some(p.clone()), Some(p), cand.fallback, true);
            }
            if r.network {
                net_errors += 1;
                if net_errors >= NET_ERROR_BUDGET {
                    break;
                }
            } else {
                saw_response = true;
            }
        } else {
            let (ok, network) = netfetch::probe_detail(&cand.url, 8_000);
            if ok {
                return cap(Some(cand.url.clone()), None, cand.fallback, true);
            }
            if network {
                net_errors += 1;
                if net_errors >= NET_ERROR_BUDGET {
                    break;
                }
            } else {
                saw_response = true;
            }
        }
    }
    if saw_response {
        return cap(None, None, false, true);
    }
    let keep = existing.filter(|s| is_remote_url(s)).map(|s| s.to_string());
    cap(keep, None, false, false)
}

/* ----------------------------- 主流程 ----------------------------- */

/// 抓取并写入信息库。已存在且非 force 时直接返回缓存。
pub fn fetch_and_store(
    store: &Store,
    appid_input: &str,
    force: bool,
    asset_dir: Option<PathBuf>,
) -> Result<Value, String> {
    let appid = appid_input.trim().to_string();
    if appid.is_empty() || !appid.chars().all(|c| c.is_ascii_digit()) {
        return Err("appid 必须是数字".to_string());
    }
    let settings = store.get_settings();
    let cache_images = settings.get("cacheImages").and_then(|v| v.as_bool()).unwrap_or(true);
    let key = vstr(&settings, "steamGridDbKey").trim().to_string();

    let existing = store.get_metadata(&appid);
    if let Some(ex) = &existing {
        if !force {
            let upgrade_old = !key.is_empty() && ex.get("metaV").and_then(|v| v.as_i64()) != Some(META_V);
            let needs_controller = ex.get("controllerV").and_then(|v| v.as_i64()) != Some(CTRL_V);
            let needs_assets = needs_asset_retry(ex, cache_images) || missing_local_assets(ex);
            if !upgrade_old && !needs_controller && !needs_assets {
                return Ok(ex.clone());
            }
        }
    }

    let mut meta: Map<String, Value> = match &existing {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    meta.entry("appid").or_insert_with(|| json!(appid));
    meta.entry("name").or_insert_with(|| json!(""));
    meta.entry("nameEn").or_insert_with(|| json!(""));
    meta.entry("cover").or_insert(Value::Null);
    meta.entry("background").or_insert(Value::Null);
    meta.entry("logo").or_insert(Value::Null);
    meta.entry("source").or_insert_with(|| json!("unknown"));
    meta.insert("appid".into(), json!(appid));

    // 1) 游戏名（中文优先）
    if let Some(nm) = fetch_steam_name(&appid) {
        meta.insert("name".into(), json!(nm.name));
        let cur_en = meta.get("nameEn").and_then(|v| v.as_str()).unwrap_or("").to_string();
        meta.insert("nameEn".into(), json!(if !nm.name_en.is_empty() { nm.name_en } else { cur_en }));
        let cur_header = meta.get("headerImage").cloned().unwrap_or(Value::Null);
        if cur_header.is_null() {
            meta.insert("headerImage".into(), cur_header);
        }
        if nm.store_ok {
            meta.insert("nameTried".into(), json!(true));
        }
    }

    // 1.5) 商店详情：手柄支持档位 + 官方图片地址
    let details = fetch_store_details(&appid);
    if !details.net_failed && !details.none {
        meta.insert(
            "controllerSupport".into(),
            details.controller_support.as_ref().map(|s| json!(s)).unwrap_or(Value::Null),
        );
        meta.insert("controllerTried".into(), json!(true));
        meta.insert("controllerV".into(), json!(CTRL_V));
        meta.insert("detailV".into(), json!(DETAIL_V));
    }

    // 2) 图片
    let dir: Option<PathBuf> = if cache_images {
        Some(asset_dir.unwrap_or_else(|| store.images_dir().join(&appid)))
    } else {
        None
    };
    if let Some(d) = &dir {
        let _ = std::fs::create_dir_all(d);
    }
    let extra = ExtraImages {
        header_image: details.header_image.clone(),
        store_background: details.store_background.clone(),
        screenshot: details.screenshot.clone(),
    };
    let existing_str = |k: &str| -> Option<String> {
        existing
            .as_ref()
            .and_then(|e| e.get(k))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    };
    let existing_cover_fallback = existing
        .as_ref()
        .and_then(|e| e.get("coverFallback"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let mut assets: HashMap<&str, AssetCap> = HashMap::new();
    for kind in ["cover", "background", "logo"] {
        let existing_val = existing_str(kind);
        assets.insert(
            kind,
            resolve_asset(
                &appid,
                kind,
                dir.as_deref(),
                None,
                existing_val.as_deref(),
                kind == "cover" && existing_cover_fallback,
                force,
                &extra,
            ),
        );
    }
    let cover = assets.get("cover").unwrap();
    let background = assets.get("background").unwrap();
    let logo = assets.get("logo").unwrap();

    meta.insert("cover".into(), cover.url.as_ref().map(|s| json!(s)).unwrap_or(Value::Null));
    meta.insert("background".into(), background.url.as_ref().map(|s| json!(s)).unwrap_or(Value::Null));
    meta.insert("logo".into(), logo.url.as_ref().map(|s| json!(s)).unwrap_or(Value::Null));
    meta.insert("coverFallback".into(), json!(cover.fallback));
    meta.insert("coverTried".into(), json!(cover.tried));
    meta.insert("bgTried".into(), json!(background.tried));
    meta.insert("logoTried".into(), json!(logo.tried));
    if cover.tried && background.tried && logo.tried {
        meta.insert("assetV".into(), json!(ASSET_V));
    }
    let now_iso = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    meta.insert("updatedAt".into(), json!(now_iso));
    meta.insert("metaV".into(), json!(META_V));
    meta.insert("source".into(), json!("steam-cdn"));

    let out = Value::Object(meta);
    store.set_metadata(&out);
    Ok(out)
}

/// 某 appid 是否「本地还缺图」：需要后台预取到 userData/assets/<id>/
pub fn needs_local_image(store: &Store, appid: &str) -> bool {
    match store.get_metadata(appid) {
        None => true,
        Some(md) => {
            let cover = md.get("cover").and_then(|v| v.as_str()).unwrap_or("");
            let bg = md.get("background").and_then(|v| v.as_str()).unwrap_or("");
            !is_local_file(cover)
                || !is_local_file(bg)
                || !Path::new(cover).exists()
                || !Path::new(bg).exists()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_and_paths() {
        assert!(has_cjk("赛博朋克"));
        assert!(has_cjk("ゲーム"));
        assert!(!has_cjk("Cyberpunk 2077"));
        assert!(is_local_file("D:\\Games\\a.jpg"));
        assert!(is_local_file("d:/games/a.jpg"));
        assert!(!is_local_file("https://x/a.jpg"));
        assert!(is_remote_url("https://cdn/a.jpg"));
        assert!(is_remote_url("HTTP://x"));
        assert!(!is_remote_url("D:\\a.jpg"));
    }

    #[test]
    fn candidates_order_and_mirrors() {
        let extra = ExtraImages {
            store_background: Some("https://store/bg.jpg".into()),
            header_image: Some("https://store/header.jpg".into()),
            screenshot: Some("https://store/shot.jpg".into()),
        };
        let cover = asset_candidates("570", "cover", &extra);
        // 3 个 CDN 名 × 2 图床 = 6，再加商店 3 张 + header 2 条 = 11
        assert_eq!(cover.len(), 11);
        assert!(cover[0].url.contains("cloudflare") && cover[0].url.ends_with("library_600x900_2x.jpg"));
        assert!(cover[1].url.contains("akamai") && cover[1].url.ends_with("library_600x900_2x.jpg"));
        assert!(!cover[0].fallback);
        assert!(cover[4].fallback, "capsule 是横版兜底");
        assert_eq!(cover[6].url, "https://store/bg.jpg");
        assert_eq!(cover[7].url, "https://store/header.jpg");
        assert_eq!(cover[8].url, "https://store/shot.jpg");
        assert!(cover[9].url.ends_with("header.jpg"));
        assert!(cover[10].url.ends_with("header.jpg"));

        let bg = asset_candidates("570", "background", &ExtraImages::default());
        assert_eq!(bg.len(), 8);
        assert!(bg[0].url.ends_with("library_hero.jpg"));
        let logo = asset_candidates("570", "logo", &ExtraImages::default());
        assert_eq!(logo.len(), 4);
        assert!(asset_candidates("570", "unknown", &ExtraImages::default()).is_empty());
    }

    #[test]
    fn asset_file_names() {
        assert_eq!(asset_file_name("cover", "https://x/a.jpg"), "cover.jpg");
        assert_eq!(asset_file_name("background", "https://x/a.png"), "background.jpg");
        assert_eq!(asset_file_name("logo", "https://x/logo.png"), "logo.png");
        assert_eq!(asset_file_name("logo", "https://x/logo.png?t=1"), "logo.png");
        assert_eq!(asset_file_name("logo", "https://x/logo.jpg"), "logo.jpg");
    }

    #[test]
    fn asset_retry_rules() {
        assert!(needs_asset_retry(&Value::Null, true));
        let good = json!({
            "appid": "570", "assetV": ASSET_V, "detailV": DETAIL_V,
            "cover": "C:\\a\\cover.jpg", "background": "C:\\a\\background.jpg",
            "logo": "C:\\a\\logo.png", "coverTried": true, "bgTried": true, "logoTried": true
        });
        assert!(!needs_asset_retry(&good, true));
        let old = json!({"appid": "570", "assetV": 3});
        assert!(needs_asset_retry(&old, true));
        let no_detail = json!({"appid": "570", "assetV": ASSET_V, "cover": "C:\\c.jpg"});
        assert!(needs_asset_retry(&no_detail, true));
        let remote = json!({
            "appid": "570", "assetV": ASSET_V, "detailV": DETAIL_V,
            "cover": "https://x/c.jpg", "background": "C:\\b.jpg", "logo": null,
            "coverTried": false, "bgTried": true, "logoTried": true
        });
        assert!(needs_asset_retry(&remote, true));
        assert!(!needs_asset_retry(&remote, false));
        let no_bg = json!({
            "appid": "570", "assetV": ASSET_V, "detailV": DETAIL_V,
            "cover": "C:\\c.jpg", "background": null, "logo": null, "bgTried": false
        });
        assert!(needs_asset_retry(&no_bg, true));
    }

    #[test]
    fn controller_support_pick() {
        assert_eq!(pick_controller_support(&json!({"controller_support": "full"})).as_deref(), Some("full"));
        assert_eq!(pick_controller_support(&json!({"controller_support": "partial"})).as_deref(), Some("partial"));
        assert_eq!(pick_controller_support(&json!({"controller_support": "none"})).as_deref(), Some("none"));
        assert_eq!(
            pick_controller_support(&json!({"categories": [{"id": 1}, {"id": 28}]})).as_deref(),
            Some("full")
        );
        assert_eq!(
            pick_controller_support(&json!({"categories": [{"id": 18}]})).as_deref(),
            Some("partial")
        );
        assert_eq!(pick_controller_support(&json!({"categories": [{"id": 1}]})), None);
        assert_eq!(pick_controller_support(&json!({"controller_support": "weird"})), None);
        assert_eq!(pick_controller_support(&Value::Null), None);
    }

    #[test]
    #[ignore = "真机诊断：联网抓取 appid=570 的元数据与图片（写入临时目录）"]
    fn real_machine_metadata_fetch() {
        use crate::store::Store;
        let dir = std::env::temp_dir().join(format!("pcm-md-real-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::init(dir.clone());
        match fetch_and_store(&store, "570", true, Some(dir.join("assets"))) {
            Ok(meta) => {
                println!(
                    "name={:?} nameEn={:?} ctrl={:?} ctrlTried={:?} detailV={:?} assetV={:?} source={:?}",
                    meta.get("name"), meta.get("nameEn"), meta.get("controllerSupport"),
                    meta.get("controllerTried"), meta.get("detailV"), meta.get("assetV"), meta.get("source")
                );
                println!("cover={:?}", meta.get("cover"));
                println!("background={:?}", meta.get("background"));
                println!("logo={:?}", meta.get("logo"));
                println!("network_label={}", netfetch::network_label());
                assert!(meta.get("name").and_then(|v| v.as_str()).map(|s| !s.is_empty()).unwrap_or(false));
            }
            Err(e) => panic!("抓取失败：{}", e),
        }
        let list = vec![("570".to_string(), "Dota 2".to_string())];
        let r = localize_names(&store, &list, true);
        println!("localize updated={} missing={:?} networkOk={} total={}", r.updated, r.missing, r.network_ok, r.total);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn controller_url_has_no_basic_filter() {
        let u = build_controller_support_url("570");
        assert!(u.contains("appids=570"));
        assert!(u.contains("cc=us"));
        assert!(u.contains("l=schinese"));
        assert!(!u.contains("filters=basic"));
    }

    #[test]
    fn missing_local_assets_detects_deleted_files() {
        let tmp = std::env::temp_dir().join(format!("pcm-meta-test-{}.jpg", std::process::id()));
        std::fs::write(&tmp, b"x").unwrap();
        let p = tmp.to_string_lossy().to_string();
        let ok = json!({"cover": p, "background": "https://x/bg.jpg", "logo": null});
        assert!(!missing_local_assets(&ok));
        let _ = std::fs::remove_file(&tmp);
        assert!(missing_local_assets(&ok));
        assert!(missing_local_assets(&json!({"cover": "C:\\no\\such\\cover.jpg"})));
        assert!(!missing_local_assets(&json!({"cover": "https://x/c.jpg", "background": null})));
    }
}
