//! 本地图片路径 → WebView 可用 URL，以及游戏列表的合并 / 排序（对应 main.js 的 buildAll / applyHomeOrder）。
//!
//! 为什么不用 file://：
//!   Tauri 在 Windows 上用 http://tauri.localhost 提供页面，http 页面加载 file:// 图片会被 WebView2 拦截。
//!   所以主进程注册了自定义协议 `pcm`（Windows 下实际 URL 为 http://pcm.localhost/<编码后的路径>），
//!   把 userData 下缓存的封面/背景/徽标喂给界面；只放行图片扩展名。

use crate::state::AppState;
use serde_json::{json, Map, Value};

pub const ASSET_SCHEME: &str = "pcm";

/// 本地绝对路径判断（与 JS 版 isLocalPath 同义）
pub fn is_local_path(p: &str) -> bool {
    if p.is_empty() {
        return false;
    }
    let b = p.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
        || p.starts_with('/')
        || p.starts_with("file://")
}

/// 去掉 file:// 前缀，得到 Windows 路径
pub fn strip_file_scheme(p: &str) -> String {
    if let Some(rest) = p.strip_prefix("file:///") {
        rest.to_string()
    } else if let Some(rest) = p.strip_prefix("file://") {
        rest.to_string()
    } else {
        p.to_string()
    }
}

/// 路径百分号编码：保留字母数字与 - _ . ~ / : ，其余（空格、中文、#、? 等）按 UTF-8 字节编码
pub fn percent_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 16);
    for &b in path.as_bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/' | b':');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// 本地绝对路径 → 自定义协议 URL；不做存在性检查
pub fn file_url(path: &str) -> String {
    let cleaned = strip_file_scheme(path).replace('\\', "/");
    // UNC 路径（//server/share）暂不通过自定义协议提供
    let cleaned = cleaned.trim_start_matches("//").to_string();
    format!("http://{}.localhost/{}", ASSET_SCHEME, percent_encode_path(&cleaned))
}

/// 将本地绝对路径转为渲染层可用的 URL；非本地路径原样返回（对应原 main.js 的 toLocalUrl）
pub fn to_local_url(p: &str) -> String {
    if p.is_empty() {
        return String::new();
    }
    if is_local_path(p) {
        let raw = percent_decode(&strip_file_scheme(p));
        if std::path::Path::new(&raw).exists() {
            return file_url(&raw);
        }
    }
    p.to_string()
}

/* ----------------------------- JSON 取值小工具 ----------------------------- */

pub fn vstr(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

pub fn vbool(v: &Value, key: &str, default: bool) -> bool {
    v.get(key).and_then(|x| x.as_bool()).unwrap_or(default)
}

fn appid_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/* ----------------------------- 列表合并 ----------------------------- */

/// 把检测到的游戏 + 手动游戏 + 本地配置 + 信息库 + 游玩时长合并成最终列表（不过滤隐藏项）
pub fn build_all(state: &AppState, detected: &[Value]) -> Vec<Value> {
    let store = &state.store;
    let manual = store.get_manual_games();

    // 按 id 去重（自动扫描与手动添加可能撞同一 id）
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut all: Vec<Value> = Vec::new();
    for g in detected.iter().chain(manual.iter()) {
        let id = vstr(g, "id");
        if id.is_empty() {
            continue;
        }
        let key = id.to_lowercase();
        if seen.insert(key) {
            all.push(g.clone());
        }
    }

    // 平台游玩时长（Steam 本地 localconfig.vdf，120 秒缓存）；其它平台没有可离线读取的时长
    let steam_play = crate::playtime::read_steam_playtime();
    // Steam 侧「启动选项」（同一个 localconfig.vdf，纯本地读取、不联网，60 秒缓存）：
    // 管理弹窗里显示 Steam 当前值 / 一键读取 / 保存时写回，见 steamlaunch.rs
    let steam_launch_opts = crate::steamlaunch::read_all(false);
    let now = chrono::Local::now().timestamp_millis();

    let merged: Vec<Value> = all
        .into_iter()
        .map(|g| {
            let id = vstr(&g, "id");
            let cfg = store.get_game_config(&id);
            let platform = vstr(&g, "platform");
            let custom_background = cfg.get("customBackground").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(to_local_url);
            let custom_cover = cfg.get("customCover").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(to_local_url);

            // 解析 appid：Steam 平台一律以 id（steam:<appid>）为准 —— 管理弹窗误填的 cfg.appid 不能顶掉真实 appid；
            // 其它平台：游戏自带 → 管理弹窗补的（只影响资料与展示，不影响启动）
            let steam_id_appid = if platform == "steam" {
                id.strip_prefix("steam:")
                    .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
                    .map(|s| s.to_string())
            } else {
                None
            };
            let mut appid_val: Option<Value> = steam_id_appid.map(Value::String);
            if appid_val.is_none() {
                appid_val = g.get("appid").filter(|v| !v.is_null() && v.as_str() != Some("")).cloned();
            }
            if appid_val.is_none() {
                if let Some(a) = cfg.get("appid").filter(|v| !v.is_null() && v.as_str() != Some("")) {
                    appid_val = Some(a.clone());
                }
            }
            let appid_key = appid_val.as_ref().map(appid_str).unwrap_or_default();

            let mut merged: Map<String, Value> = g.as_object().cloned().unwrap_or_default();

            // 信息库富集：中文名 + 封面/背景/徽标
            let md = if appid_key.is_empty() { None } else { store.get_metadata(&appid_key) };
            if let Some(md) = &md {
                for k in ["name", "cover", "background", "logo"] {
                    if let Some(v) = md.get(k).filter(|v| !v.is_null() && v.as_str() != Some("")) {
                        merged.insert(k.to_string(), v.clone());
                    }
                }
            }
            // 手动填写的显示名优先级最高
            let custom_name = vstr(&cfg, "customName");
            if !custom_name.is_empty() {
                merged.insert("name".into(), json!(custom_name));
            }

            // 游玩时长：平台数据优先（仅 Steam 平台按 appid 对齐，其它平台填的 appid 只补资料不查时长），
            // 没有则用本地累计
            let local_pt = store.get_playtime(&id).unwrap_or_else(|| json!({"ms": 0, "last": 0}));
            let local_ms = local_pt.get("ms").and_then(|v| v.as_i64()).unwrap_or(0);
            let local_last = local_pt.get("last").and_then(|v| v.as_i64()).unwrap_or(0);
            let steam_pt = if platform == "steam" && !appid_key.is_empty() {
                steam_play.get(&appid_key)
            } else {
                None
            };
            let platform_minutes = steam_pt.map(|p| p.minutes).unwrap_or(0);
            let local_minutes = local_ms / 60000;
            let (playtime_minutes, playtime_source) = if platform_minutes > 0 {
                (platform_minutes, Some("steam"))
            } else if local_minutes > 0 {
                (local_minutes, Some("local"))
            } else {
                (0, None)
            };
            // 最后游玩时间：Steam 时间戳（秒 → 毫秒）与本地时间戳取较新者
            let steam_last_ms = steam_pt.map(|p| p.last_played * 1000).unwrap_or(0);
            let last_played = local_last.max(steam_last_ms);
            // 近两周游玩时长（分钟）：Steam 的 Playtime2wks 优先，否则本地近 14 天会话累计
            let local_recent_ms = store.get_recent_ms(&id, now);
            let platform_recent = steam_pt.map(|p| p.minutes2wks).unwrap_or(0);
            let playtime2wks = if platform_recent > 0 {
                platform_recent
            } else if local_recent_ms > 0 {
                local_recent_ms / 60000
            } else {
                0
            };

            let steam_args = if platform == "steam" && !appid_key.is_empty() {
                steam_launch_opts.get(&appid_key).cloned().unwrap_or_default()
            } else {
                String::new()
            };

            let cfg_launch_args = vstr(&cfg, "launchArgs");
            let g_launch_args = vstr(&g, "launchArgs");
            let launch_args = if !cfg_launch_args.is_empty() {
                cfg_launch_args
            } else if !g_launch_args.is_empty() {
                g_launch_args
            } else {
                // 都没有则用 Steam 里已设置的启动项兜底（用户可能只在 Steam 侧填过）
                crate::steamlaunch::to_local_args(&steam_args)
            };

            // 封面/背景/徽标一律取「合并后的 merged」（信息库本地缓存优先，其次扫描结果里的本地路径），
            // 不能取扫描原始对象 g —— Steam 扫描结果里的 cover/background 是远程 CDN 地址、logo 为空
            let local_url = |p: &str| -> Option<String> {
                if !is_local_path(p) {
                    return None;
                }
                let u = to_local_url(p);
                if u != p {
                    Some(u)
                } else {
                    None
                }
            };
            let merged_str = |k: &str| -> String {
                merged.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string()
            };
            let final_cover = custom_cover.or_else(|| local_url(&merged_str("cover")));
            let final_background = custom_background.or_else(|| local_url(&merged_str("background")));
            let final_logo = local_url(&merged_str("logo"));

            let out = json!({
                "appid": appid_val,
                "customName": custom_name,
                "nameEn": md.as_ref().map(|m| vstr(m, "nameEn")).unwrap_or_default(),
                "cover": final_cover,
                "background": final_background,
                "logo": final_logo,
                "controllerSupport": md.as_ref().and_then(|m| m.get("controllerSupport")).cloned().unwrap_or(Value::Null),
                "trainer": cfg.get("trainer").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null),
                "launchOrder": if vstr(&cfg, "launchOrder").is_empty() { json!("game-first") } else { cfg.get("launchOrder").cloned().unwrap() },
                "trainerDelay": cfg.get("trainerDelay").filter(|v| !v.is_null()).cloned().unwrap_or(json!(0)),
                "hasCustomBg": cfg.get("customBackground").and_then(|v| v.as_str()).map(|s| !s.is_empty()).unwrap_or(false),
                "customBackgroundPath": cfg.get("customBackground").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null),
                "hasCustomCover": cfg.get("customCover").and_then(|v| v.as_str()).map(|s| !s.is_empty()).unwrap_or(false),
                "customCoverPath": cfg.get("customCover").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null),
                // 空串按未指定处理（原版 saveDir: cfg.saveDir || null）
                "saveDir": cfg
                    .get("saveDir")
                    .filter(|v| !v.is_null() && v.as_str() != Some(""))
                    .cloned()
                    .unwrap_or(Value::Null),
                "launchArgs": launch_args,
                "steamLaunchOptions": steam_args,
                "launchArgsMode": if vstr(&cfg, "launchArgsMode") == "ask" { json!("ask") } else { json!("normal") },
                "audioDevice": cfg.get("audioDevice").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null),
                "playtimeMinutes": playtime_minutes,
                "playtimeSource": playtime_source,
                "playtime2wks": playtime2wks,
                "playtimeMs": local_ms.max(0),
                "lastPlayed": last_played.max(0),
                "isManual": platform == "manual"
            });
            if let Some(extra) = out.as_object() {
                for (k, v) in extra {
                    merged.insert(k.clone(), v.clone());
                }
            }
            Value::Object(merged)
        })
        .collect();

    let mut merged = merged;
    merged.sort_by(|a, b| {
        let na = vstr(a, "name").to_lowercase();
        let nb = vstr(b, "name").to_lowercase();
        na.cmp(&nb)
    });
    merged
}

/// 首页排序：最后游玩 1 席 → 近两周最多 2 席 → 总时长最多 2 席，同款不重复占位；无记录保持字母序
pub fn apply_home_order(merged: Vec<Value>) -> Vec<Value> {
    let has_any = merged.iter().any(|g| g.get("lastPlayed").and_then(|v| v.as_i64()).unwrap_or(0) > 0);
    if !has_any {
        return merged;
    }
    let mut picked: Vec<Value> = Vec::new();
    let mut picked_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let take = |g: Option<&Value>, picked: &mut Vec<Value>, picked_ids: &mut std::collections::HashSet<String>| {
        if let Some(g) = g {
            let id = vstr(g, "id");
            if picked_ids.insert(id) {
                picked.push(g.clone());
            }
        }
    };

    // 1) 最后游玩
    let recent = merged
        .iter()
        .filter(|g| g.get("lastPlayed").and_then(|v| v.as_i64()).unwrap_or(0) > 0)
        .max_by_key(|g| g.get("lastPlayed").and_then(|v| v.as_i64()).unwrap_or(0));
    take(recent, &mut picked, &mut picked_ids);

    let num = |g: &Value, k: &str| g.get(k).and_then(|v| v.as_i64()).unwrap_or(0);

    // 2) 近两周最多两款
    let mut two_weeks: Vec<&Value> = merged
        .iter()
        .filter(|g| !picked_ids.contains(&vstr(g, "id")) && num(g, "playtime2wks") > 0)
        .collect();
    two_weeks.sort_by(|a, b| num(b, "playtime2wks").cmp(&num(a, "playtime2wks")).then(num(b, "lastPlayed").cmp(&num(a, "lastPlayed"))));
    for g in two_weeks.into_iter().take(2) {
        take(Some(g), &mut picked, &mut picked_ids);
    }

    // 3) 总时长最多两款
    let mut total: Vec<&Value> = merged
        .iter()
        .filter(|g| !picked_ids.contains(&vstr(g, "id")) && num(g, "playtimeMinutes") > 0)
        .collect();
    total.sort_by(|a, b| num(b, "playtimeMinutes").cmp(&num(a, "playtimeMinutes")).then(num(b, "lastPlayed").cmp(&num(a, "lastPlayed"))));
    for g in total.into_iter().take(2) {
        take(Some(g), &mut picked, &mut picked_ids);
    }

    let tail: Vec<Value> = merged.iter().filter(|g| !picked_ids.contains(&vstr(g, "id"))).cloned().collect();
    picked.extend(tail);
    picked
}
