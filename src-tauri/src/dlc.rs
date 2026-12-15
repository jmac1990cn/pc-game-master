//! DLC 管理模块（对应原 dlc.js）。
//!
//! 各平台在各自平台内查询（不跨平台）：
//!   - Steam：本机已装 appmanifest 的 InstalledDepots.dlcappid ∩ 商店 API data.dlc 全量清单，
//!            再用 IStoreBrowseService 批量取中文名；不在商店清单里的已装 dlcappid 也显示
//!   - Epic：扫 ProgramData\Epic\...\Manifests\*.item（AppCategories 含 dlc 且 MainGameAppName 等于本体）
//!   - 非 Steam 平台但填了 Steam appid：按 appid 拉商店 DLC 清单，让用户自己勾选
//!   - 其它：不支持自动检测
//!
//! 本地缓存 userData/dlc-cache.json（正常 7 天、失败 1 天）；已安装/已拥有永远现算。

#![allow(dead_code)]

use crate::games::vstr;
use crate::netfetch;
use crate::scanner;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const CACHE_FILE: &str = "dlc-cache.json";
const CACHE_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const CACHE_TTL_FAIL_MS: i64 = 24 * 60 * 60 * 1000;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/* ============================ 纯函数 ============================ */

/// 从 appmanifest 文本解析「已安装 DLC」的 appid（只取 InstalledDepots 区块内）
pub fn parse_installed_dlc(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let Some(i) = text.find("\"InstalledDepots\"") else {
        return Vec::new();
    };
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut started = false;
    let mut end = text.len();
    for (p, &ch) in bytes.iter().enumerate().skip(i) {
        if ch == b'{' {
            depth += 1;
            started = true;
        } else if ch == b'}' {
            depth -= 1;
            if started && depth == 0 {
                end = p;
                break;
            }
        }
    }
    let block = if end + 1 <= text.len() { &text[i..=end.min(text.len() - 1)] } else { &text[i..] };
    let re = regex::Regex::new(r#"(?i)"dlcappid"\s+"(\d+)""#).unwrap();
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for cap in re.captures_iter(block) {
        let id = cap[1].to_string();
        if seen.insert(id.clone()) {
            out.push(id);
        }
    }
    out
}

/// 判断一个 Epic manifest 对象是不是某本体游戏的 DLC
pub fn is_epic_dlc_of(m: &Value, base_name: &str) -> bool {
    if base_name.is_empty() {
        return false;
    }
    let cats = match m.get("AppCategories").and_then(|v| v.as_array()) {
        Some(a) => a,
        None => return false,
    };
    if !cats.iter().any(|c| c.as_str() == Some("dlc")) {
        return false;
    }
    m.get("MainGameAppName").and_then(|v| v.as_str()) == Some(base_name)
}

/// 合并手动覆盖到自动检测列表
pub fn merge_manual(list: &[Value], manual: &Map<String, Value>) -> Vec<Value> {
    let mut items: Vec<Value> = Vec::new();
    let mut have: HashSet<String> = HashSet::new();
    for it in list {
        let appid = vstr(it, "appid");
        have.insert(appid.clone());
        let mut obj = it.as_object().cloned().unwrap_or_default();
        obj.insert("appid".into(), json!(appid));
        if let Some(ov) = manual.get(&appid) {
            if let Some(b) = ov.as_bool() {
                obj.insert("installed".into(), json!(b));
                obj.insert("manual".into(), json!(true));
            }
        }
        items.push(Value::Object(obj));
    }
    for (k, v) in manual {
        if !have.contains(k) {
            items.push(json!({
                "appid": k,
                "name": format!("DLC #{}", k),
                "installed": v.as_bool().unwrap_or(false),
                "manual": true
            }));
        }
    }
    items
}

/// 在线搜索链接：h.juij.fun 用游戏名检索
pub fn dlc_search_url(name: &str) -> String {
    format!("https://h.juij.fun/search/?keyword={}", netfetch::url_encode_component(name))
}

/// 缓存是否新鲜（失败/空结果只认 1 天）
pub fn is_cache_fresh(entry: &Value, now: i64) -> bool {
    let ts = entry.get("ts").and_then(|v| v.as_i64()).unwrap_or(0);
    if ts <= 0 {
        return false;
    }
    let failed = entry.get("failed").and_then(|v| v.as_bool()).unwrap_or(false);
    let ttl = if failed { CACHE_TTL_FAIL_MS } else { CACHE_TTL_MS };
    now - ts < ttl
}

/// 取出 game 对应的 Steam appid
pub fn game_appid(game: &Value) -> String {
    let direct = vstr(game, "appid");
    if !direct.is_empty() {
        return direct;
    }
    let id = vstr(game, "id");
    if let Some(rest) = id.strip_prefix("steam:") {
        return rest.to_string();
    }
    String::new()
}

/* ============================ 本地缓存 ============================ */

fn cache_path(user_data: &Path) -> std::path::PathBuf {
    user_data.join(CACHE_FILE)
}

fn read_cache_all(user_data: &Path) -> Map<String, Value> {
    let p = cache_path(user_data);
    match fs::read_to_string(&p).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

fn write_cache_all(user_data: &Path, obj: &Map<String, Value>) -> bool {
    let p = cache_path(user_data);
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let text = serde_json::to_string_pretty(&Value::Object(obj.clone())).unwrap_or_else(|_| "{}".into());
    fs::write(&p, text.as_bytes()).is_ok()
}

pub fn read_dlc_cache(user_data: &Path, appid: &str) -> Option<Value> {
    let all = read_cache_all(user_data);
    let e = all.get(appid)?;
    if e.get("items").map(|v| v.is_array()).unwrap_or(false) {
        Some(e.clone())
    } else {
        None
    }
}

pub fn write_dlc_cache(user_data: &Path, appid: &str, mut entry: Map<String, Value>) -> Value {
    let mut all = read_cache_all(user_data);
    entry.insert("appid".into(), json!(appid));
    entry.insert("ts".into(), json!(now_ms()));
    let rec = Value::Object(entry);
    all.insert(appid.to_string(), rec.clone());
    write_cache_all(user_data, &all);
    rec
}

pub fn clear_dlc_cache(user_data: &Path, appid: &str) -> bool {
    let mut all = read_cache_all(user_data);
    if all.remove(appid).is_some() {
        write_cache_all(user_data, &all);
        true
    } else {
        false
    }
}

/* ============================ 平台查询实现 ============================ */

fn read_steam_manifest(appid: &str) -> Option<String> {
    if appid.is_empty() {
        return None;
    }
    let steam_path = crate::registry::read_value("HKCU\\Software\\Valve\\Steam", "SteamPath")?;
    if !Path::new(&steam_path).exists() {
        return None;
    }
    for lib in scanner::find_steam_libraries(&steam_path) {
        let p = Path::new(&lib)
            .join("steamapps")
            .join(format!("appmanifest_{}.acf", appid));
        if p.exists() {
            return fs::read_to_string(&p).ok();
        }
    }
    None
}

/// 商店 API 取该游戏全部 DLC appid（data.dlc 数组）
pub fn fetch_store_dlc_list(appid: &str) -> Vec<String> {
    let url = format!(
        "https://store.steampowered.com/api/appdetails?appids={}&cc=us&l=schinese",
        appid
    );
    let j = match netfetch::get_json(&url, &[], 15_000, 2) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let Some(entry) = j.get(appid) else {
        return Vec::new();
    };
    let success = entry.get("success").and_then(|v| v.as_bool()).unwrap_or(false);
    if !success {
        return Vec::new();
    }
    entry
        .get("data")
        .and_then(|d| d.get("dlc"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| match x {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 批量取 DLC 中文名（IStoreBrowseService.GetItems）
pub fn fetch_dlc_names(appids: &[String]) -> HashMap<String, String> {
    if appids.is_empty() {
        return HashMap::new();
    }
    let ids: Vec<Value> = appids
        .iter()
        .filter_map(|a| a.parse::<i64>().ok().map(|n| json!({"appid": n})))
        .collect();
    let inputs = json!({
        "ids": ids,
        "context": {"language": "schinese", "country_code": "US", "steam_realm": 1},
        "data_request": {
            "include_basic_info": true,
            "include_assets": false,
            "include_release": false,
            "include_platforms": false,
            "include_all_purchase_options": false
        }
    });
    let input_json = serde_json::to_string(&inputs).unwrap_or_default();
    let url = format!(
        "https://api.steampowered.com/IStoreBrowseService/GetItems/v1/?input_json={}",
        netfetch::url_encode_component(&input_json)
    );
    let j = match netfetch::get_json(&url, &[], 20_000, 2) {
        Ok(v) => v,
        Err(_) => return HashMap::new(),
    };
    let mut map = HashMap::new();
    if let Some(items) = j.get("response").and_then(|r| r.get("store_items")).and_then(|v| v.as_array()) {
        for it in items {
            if !it.is_object() {
                continue;
            }
            let a = match it.get("appid") {
                Some(Value::Number(n)) => n.to_string(),
                Some(Value::String(s)) => s.clone(),
                _ => continue,
            };
            if a.is_empty() {
                continue;
            }
            let nm = it
                .get("name")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| it.get("basic_info").and_then(|b| b.get("name")).and_then(|v| v.as_str()))
                .unwrap_or("")
                .to_string();
            map.insert(a, nm);
        }
    }
    map
}

/// DLC 清单目录（带本地缓存）。联网失败且有旧缓存时用旧缓存兜底（stale）
pub fn get_dlc_catalog(user_data: &Path, appid: &str, force: bool, installed_appids: &[String]) -> Value {
    let cached = read_dlc_cache(user_data, appid);
    if !force {
        if let Some(c) = &cached {
            if is_cache_fresh(c, now_ms()) {
                return json!({
                    "appid": appid,
                    "items": c.get("items").cloned().unwrap_or_else(|| json!([])),
                    "note": c.get("note").and_then(|v| v.as_str()).unwrap_or(""),
                    "cached": true,
                    "ts": c.get("ts").and_then(|v| v.as_i64()).unwrap_or(0)
                });
            }
        }
    }

    let store_list = fetch_store_dlc_list(appid);
    let mut all_appids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for a in store_list.iter().chain(installed_appids.iter()) {
        let s = a.trim().to_string();
        if !s.is_empty() && seen.insert(s.clone()) {
            all_appids.push(s);
        }
    }
    let name_map = if all_appids.is_empty() {
        HashMap::new()
    } else {
        fetch_dlc_names(&all_appids)
    };
    let items: Vec<Value> = all_appids
        .iter()
        .map(|a| {
            json!({
                "appid": a,
                "name": name_map.get(a).cloned().filter(|s| !s.is_empty()).unwrap_or_else(|| format!("DLC #{}", a))
            })
        })
        .collect();

    if items.is_empty() {
        if let Some(c) = &cached {
            return json!({
                "appid": appid,
                "items": c.get("items").cloned().unwrap_or_else(|| json!([])),
                "note": "联网更新失败，仍显示上次缓存",
                "cached": true,
                "ts": c.get("ts").and_then(|v| v.as_i64()).unwrap_or(0),
                "stale": true,
                "failed": true
            });
        }
        let note = "未获取到该游戏的 DLC 清单（商店无 DLC 数据或网络不可用），可稍后点「↻ 更新」重试";
        let mut entry = Map::new();
        entry.insert("items".into(), json!([]));
        entry.insert("note".into(), json!(note));
        entry.insert("failed".into(), json!(true));
        let rec = write_dlc_cache(user_data, appid, entry);
        return json!({
            "appid": appid,
            "items": [],
            "note": note,
            "cached": false,
            "ts": rec.get("ts").and_then(|v| v.as_i64()).unwrap_or_else(now_ms),
            "failed": true
        });
    }

    let mut entry = Map::new();
    entry.insert("items".into(), Value::Array(items.clone()));
    entry.insert("note".into(), json!(""));
    let rec = write_dlc_cache(user_data, appid, entry);
    json!({
        "appid": appid,
        "items": items,
        "note": "",
        "cached": false,
        "ts": rec.get("ts").and_then(|v| v.as_i64()).unwrap_or_else(now_ms)
    })
}

fn string_list(items: &[Value], want_installed: bool) -> Vec<String> {
    items
        .iter()
        .filter(|i| i.get("installed").and_then(|v| v.as_bool()).unwrap_or(false) == want_installed)
        .map(|i| vstr(i, "appid"))
        .collect()
}

fn get_steam_dlc(user_data: &Path, game: &Value, force: bool) -> Value {
    let appid = game_appid(game);
    let installed = parse_installed_dlc(&read_steam_manifest(&appid).unwrap_or_default());
    let cat = get_dlc_catalog(user_data, &appid, force, &installed);

    let mut by_appid: Vec<(String, String)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    if let Some(arr) = cat.get("items").and_then(|v| v.as_array()) {
        for it in arr {
            let a = vstr(it, "appid");
            if index.contains_key(&a) {
                continue;
            }
            let nm = vstr(it, "name");
            index.insert(a.clone(), by_appid.len());
            by_appid.push((a, nm));
        }
    }
    for a in &installed {
        if !index.contains_key(a) {
            index.insert(a.clone(), by_appid.len());
            by_appid.push((a.clone(), String::new()));
        }
    }
    let items: Vec<Value> = by_appid
        .iter()
        .map(|(a, nm)| {
            json!({
                "appid": a,
                "name": if nm.is_empty() { format!("DLC #{}", a) } else { nm.clone() },
                "installed": installed.contains(a)
            })
        })
        .collect();

    let cat_note = cat.get("note").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let cat_items_empty = cat.get("items").and_then(|v| v.as_array()).map(|a| a.is_empty()).unwrap_or(true);
    let mut note = cat_note;
    if installed.is_empty() && cat_items_empty {
        if note.is_empty() {
            note = "未检测到该游戏的 DLC（或读取安装清单失败）".to_string();
        }
    } else if cat_items_empty {
        note = "商店 DLC 清单暂不可用，仅显示本地安装清单里的内容".to_string();
    } else if installed.is_empty() && note.is_empty() {
        note = "本地安装清单里没有 DLC（商店清单已列出，可手动勾选核对）".to_string();
    }

    json!({
        "platform": "steam",
        "supported": true,
        "source": "steam",
        "appid": appid,
        "items": items,
        "installed": string_list(&items, true),
        "uninstalled": string_list(&items, false),
        "cached": cat.get("cached").and_then(|v| v.as_bool()).unwrap_or(false),
        "ts": cat.get("ts").and_then(|v| v.as_i64()).unwrap_or(0),
        "note": note,
        "stale": cat.get("stale").and_then(|v| v.as_bool()).unwrap_or(false)
    })
}

fn epic_local_dlc_items(game: &Value) -> Vec<Value> {
    let program_data = std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_string());
    let manifest_dir = Path::new(&program_data)
        .join("Epic")
        .join("EpicGamesLauncher")
        .join("Data")
        .join("Manifests");
    if !manifest_dir.exists() {
        return Vec::new();
    }
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(rd) = fs::read_dir(&manifest_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()).map(|s| s.eq_ignore_ascii_case("item")).unwrap_or(false) {
                files.push(p);
            }
        }
    }

    let game_id = vstr(game, "id");
    let game_name = vstr(game, "name");
    let mut base_name: Option<String> = None;
    for f in &files {
        let Ok(text) = fs::read_to_string(f) else { continue };
        let Ok(m) = serde_json::from_str::<Value>(&text) else { continue };
        let app_name = vstr(&m, "AppName");
        let display = vstr(&m, "DisplayName");
        let catalog = vstr(&m, "CatalogItemId");
        let mid_core = if !catalog.is_empty() {
            catalog
        } else if !app_name.is_empty() {
            app_name.clone()
        } else {
            display.clone()
        };
        let mid = format!("epic:{}", mid_core);
        let disp_or_app = if !display.is_empty() { display.clone() } else { app_name.clone() };
        if mid == game_id || (!disp_or_app.is_empty() && disp_or_app == game_name) {
            let candidate = if !app_name.is_empty() {
                app_name.clone()
            } else if !display.is_empty() {
                display.clone()
            } else {
                vstr(&m, "MainGameAppName")
            };
            if !candidate.is_empty() {
                base_name = Some(candidate);
                break;
            }
        }
    }
    let base = base_name.unwrap_or(game_name);

    let mut items = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for f in &files {
        let Ok(text) = fs::read_to_string(f) else { continue };
        let Ok(m) = serde_json::from_str::<Value>(&text) else { continue };
        if !is_epic_dlc_of(&m, &base) {
            continue;
        }
        let appid = {
            let c = vstr(&m, "CatalogItemId");
            let a = vstr(&m, "AppName");
            let d = vstr(&m, "DisplayName");
            if !c.is_empty() { c } else if !a.is_empty() { a } else { d }
        };
        if appid.is_empty() || !seen.insert(appid.clone()) {
            continue;
        }
        let name = {
            let d = vstr(&m, "DisplayName");
            let a = vstr(&m, "AppName");
            if !d.is_empty() { d } else if !a.is_empty() { a } else { appid.clone() }
        };
        items.push(json!({ "appid": appid, "name": name, "installed": true }));
    }
    items
}

fn get_epic_dlc(user_data: &Path, game: &Value, force: bool) -> Value {
    let local = epic_local_dlc_items(game);
    let appid = game_appid(game);
    if appid.is_empty() {
        let installed = string_list(&local, true);
        let note = if local.is_empty() {
            "该 Epic 游戏没有检测到 DLC；可在「管理」里填 Steam appid 后拉取全部 DLC 自行勾选".to_string()
        } else {
            String::new()
        };
        return json!({
            "platform": "epic", "supported": true, "source": "epic", "appid": Value::Null,
            "items": local, "installed": installed, "uninstalled": [],
            "cached": false, "ts": 0, "note": note
        });
    }
    let cat = get_dlc_catalog(user_data, &appid, force, &[]);
    let mut map: Vec<(String, Value)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    if let Some(arr) = cat.get("items").and_then(|v| v.as_array()) {
        for it in arr {
            let a = vstr(it, "appid");
            if index.contains_key(&a) {
                continue;
            }
            index.insert(a.clone(), map.len());
            map.push((
                a.clone(),
                json!({"appid": a, "name": vstr(it, "name"), "installed": false}),
            ));
        }
    }
    for l in &local {
        let k = vstr(l, "appid");
        if let Some(&idx) = index.get(&k) {
            if let Some(obj) = map[idx].1.as_object_mut() {
                obj.insert("installed".into(), json!(true));
            }
        } else {
            index.insert(k.clone(), map.len());
            map.push((k, l.clone()));
        }
    }
    let items: Vec<Value> = map.into_iter().map(|(_, v)| v).collect();
    let cat_items_empty = cat.get("items").and_then(|v| v.as_array()).map(|a| a.is_empty()).unwrap_or(true);
    let note = if !items.is_empty() {
        format!("已并入 Steam appid {} 的全部 DLC 清单，可手动勾选已拥有的项", appid)
    } else {
        cat.get("note")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("未检测到该游戏的 DLC")
            .to_string()
    };
    let _ = cat_items_empty;
    json!({
        "platform": "epic", "supported": true, "source": "epic", "appid": appid,
        "items": items,
        "installed": string_list(&items, true),
        "uninstalled": string_list(&items, false),
        "cached": cat.get("cached").and_then(|v| v.as_bool()).unwrap_or(false),
        "ts": cat.get("ts").and_then(|v| v.as_i64()).unwrap_or(0),
        "note": note,
        "stale": cat.get("stale").and_then(|v| v.as_bool()).unwrap_or(false)
    })
}

fn get_appid_dlc(user_data: &Path, game: &Value, force: bool) -> Value {
    let appid = game_appid(game);
    let platform = game.get("platform").cloned().unwrap_or(Value::Null);
    if appid.is_empty() {
        return json!({
            "platform": platform, "supported": false, "source": "none",
            "items": [], "installed": [], "uninstalled": [],
            "note": "该平台不支持自动检测 DLC；可在「管理」里填 Steam appid 后拉取全部 DLC 自行勾选"
        });
    }
    let cat = get_dlc_catalog(user_data, &appid, force, &[]);
    let items: Vec<Value> = cat
        .get("items")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|i| json!({"appid": vstr(i, "appid"), "name": vstr(i, "name"), "installed": false}))
                .collect()
        })
        .unwrap_or_default();
    let mut note = format!("按 Steam appid {} 列出全部 DLC，请勾选你已拥有的项", appid);
    if items.is_empty() {
        let cn = cat.get("note").and_then(|v| v.as_str()).unwrap_or("");
        note = if cn.is_empty() {
            format!("未获取到 appid {} 的 DLC 清单", appid)
        } else {
            cn.to_string()
        };
    }
    json!({
        "platform": platform, "supported": true, "source": "steam-appid", "appid": appid,
        "items": items,
        "installed": [],
        "uninstalled": string_list(&items, false),
        "cached": cat.get("cached").and_then(|v| v.as_bool()).unwrap_or(false),
        "ts": cat.get("ts").and_then(|v| v.as_i64()).unwrap_or(0),
        "note": note,
        "stale": cat.get("stale").and_then(|v| v.as_bool()).unwrap_or(false)
    })
}

/// 分发器：按平台选数据源
pub fn get_dlc(user_data: &Path, game: &Value, force: bool) -> Value {
    if !game.is_object() || game.as_object().map(|o| o.is_empty()).unwrap_or(true) {
        return json!({"platform": Value::Null, "supported": false, "items": [], "note": "无游戏信息"});
    }
    let platform = vstr(game, "platform");
    if platform == "steam" {
        return get_steam_dlc(user_data, game, force);
    }
    if platform == "epic" {
        return get_epic_dlc(user_data, game, force);
    }
    if !game_appid(game).is_empty() {
        return get_appid_dlc(user_data, game, force);
    }
    json!({
        "platform": platform,
        "supported": false,
        "source": "none",
        "items": [],
        "note": "该平台不支持自动检测 DLC；可在「管理」里填 Steam appid 后拉取全部 DLC 自行勾选，或用下方搜索核对"
    })
}

/// 供测试使用：直接读 Store 根目录的缓存文件路径
pub fn dlc_cache_path_for(user_data: &Path) -> std::path::PathBuf {
    cache_path(user_data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_manifest_installed_dlc() {
        let text = r#"
"AppState"
{
    "appid" "570"
    "InstalledDepots"
    {
        "570" { "dlcappid" "12345" }
        "571" { "dlcappid" "67890" }
        "572" { "dlcappid" "12345" }
    }
    "Other" { "dlcappid" "99999" }
}
"#;
        assert_eq!(parse_installed_dlc(text), vec!["12345", "67890"]);
        assert!(parse_installed_dlc("").is_empty());
        assert!(parse_installed_dlc("\"AppState\" { \"appid\" \"1\" }").is_empty());
        // 与原版一致：区块名按原样匹配（Steam 清单固定为 "InstalledDepots"）
        let lower = "\"installeddepots\" { \"x\" { \"dlcappid\" \"42\" } }";
        assert!(parse_installed_dlc(lower).is_empty());
    }

    #[test]
    fn epic_dlc_match() {
        let m = json!({"AppCategories": ["games", "dlc"], "MainGameAppName": "Base"});
        assert!(is_epic_dlc_of(&m, "Base"));
        assert!(!is_epic_dlc_of(&m, "Other"));
        assert!(!is_epic_dlc_of(&m, ""));
        assert!(!is_epic_dlc_of(&json!({"AppCategories": ["games"], "MainGameAppName": "Base"}), "Base"));
        assert!(!is_epic_dlc_of(&json!({"AppCategories": ["dlc"]}), "Base"));
        assert!(!is_epic_dlc_of(&json!({}), "Base"));
    }

    #[test]
    fn merge_manual_override_and_extra() {
        let list = vec![
            json!({"appid": "1", "name": "DLC One", "installed": false}),
            json!({"appid": "2", "name": "DLC Two", "installed": true}),
        ];
        let mut manual = Map::new();
        manual.insert("1".into(), json!(true));
        manual.insert("2".into(), json!(false));
        manual.insert("3".into(), json!(true));
        let merged = merge_manual(&list, &manual);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0]["installed"], json!(true));
        assert_eq!(merged[0]["manual"], json!(true));
        assert_eq!(merged[1]["installed"], json!(false));
        assert_eq!(merged[2]["appid"], json!("3"));
        assert_eq!(merged[2]["name"], json!("DLC #3"));
        assert_eq!(merged[2]["installed"], json!(true));
    }

    #[test]
    fn search_url_and_freshness() {
        assert_eq!(dlc_search_url("A B"), "https://h.juij.fun/search/?keyword=A%20B");
        let now = 1_000_000_000i64;
        assert!(!is_cache_fresh(&json!({}), now));
        assert!(is_cache_fresh(&json!({"ts": now - 1000}), now));
        assert!(!is_cache_fresh(&json!({"ts": now - CACHE_TTL_MS - 1}), now));
        let failed = json!({"ts": now - CACHE_TTL_FAIL_MS - 1, "failed": true});
        assert!(!is_cache_fresh(&failed, now));
        let failed_fresh = json!({"ts": now - 1000, "failed": true});
        assert!(is_cache_fresh(&failed_fresh, now));
    }

    #[test]
    fn appid_resolution() {
        assert_eq!(game_appid(&json!({"appid": "570", "id": "steam:730"})), "570");
        assert_eq!(game_appid(&json!({"id": "steam:730"})), "730");
        assert_eq!(game_appid(&json!({"id": "epic:abc"})), "");
        assert_eq!(game_appid(&json!({})), "");
    }

    #[test]
    fn unsupported_platform_without_appid() {
        let dir = std::env::temp_dir().join(format!("pcm-dlc-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let r = get_dlc(&dir, &json!({"id": "manual:1", "platform": "manual", "name": "X"}), false);
        assert_eq!(r["supported"], json!(false));
        assert_eq!(r["source"], json!("none"));
        assert_eq!(r["items"].as_array().unwrap().len(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_roundtrip_and_clear() {
        let dir = std::env::temp_dir().join(format!("pcm-dlc-cache-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut entry = Map::new();
        entry.insert("items".into(), json!([{"appid": "1", "name": "DLC"}]));
        entry.insert("note".into(), json!(""));
        write_dlc_cache(&dir, "570", entry);
        let got = read_dlc_cache(&dir, "570").expect("缓存应可读回");
        assert_eq!(got["items"][0]["name"], json!("DLC"));
        assert!(got["ts"].as_i64().unwrap() > 0);
        assert!(dlc_cache_path_for(&dir).exists());
        assert!(clear_dlc_cache(&dir, "570"));
        assert!(read_dlc_cache(&dir, "570").is_none());
        assert!(!clear_dlc_cache(&dir, "570"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "真机诊断：读取本机 Steam DLC 安装清单与 DLC 商店清单（联网）"]
    fn real_machine_steam_dlc() {
        let dir = std::env::temp_dir().join("pcm-dlc-real");
        let _ = fs::create_dir_all(&dir);
        let game = json!({"id": "steam:570", "platform": "steam", "name": "Dota 2"});
        let manifest = read_steam_manifest("570").unwrap_or_default();
        println!("appmanifest 长度={} 已装DLC={:?}", manifest.len(), parse_installed_dlc(&manifest));
        let r = get_dlc(&dir, &game, true);
        println!("DLC 结果: note={} items={} cached={}", r["note"], r["items"].as_array().map(|a| a.len()).unwrap_or(0), r["cached"]);
        for it in r["items"].as_array().cloned().unwrap_or_default().iter().take(10) {
            println!("  {} {} installed={}", it["appid"], it["name"], it["installed"]);
        }
    }
}
