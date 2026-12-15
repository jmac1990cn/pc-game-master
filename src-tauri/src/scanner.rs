//! 多平台游戏扫描器（对应原 src/scanner.js）。
//!
//! 每个平台独立容错：失败时返回空数组，不影响其它平台与手动添加的游戏。
//! 扫描结果为「检测到的游戏」列表，state 再与本地配置（自定义背景/修改器）合并。
//!
//! 平台来源：
//!   - Steam   ：注册表 SteamPath + steamapps/libraryfolders.vdf + appmanifest_*.acf
//!   - Epic    ：旧版 ProgramData\Epic\*\Data\Manifests\*.item + 新版 EGL v2 installations.jsonl
//!   - 战网    ：HKCU LaunchOptions（老客户端）+ 卸载表（国服/新版客户端）
//!   - 育碧    ：HKLM/HKCU Ubisoft\Launcher\Installs + games 目录兜底
//!   - Xbox    ：各盘 XboxGames 目录 + MSIX/Appx 包（MicrosoftGame.config 过滤）
//!   - 文件夹  ：find_exes（手动添加游戏用）

use crate::games::vbool;
use crate::registry;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/* ----------------------------- 通用小工具 ----------------------------- */

fn make_game(fields: Vec<(&str, Value)>) -> Value {
    let mut base = Map::new();
    let defaults: [(&str, Value); 11] = [
        ("id", json!("")),
        ("name", json!("未知游戏")),
        ("platform", json!("steam")),
        ("appid", Value::Null),
        ("cover", Value::Null),
        ("background", Value::Null),
        ("defaultBackground", Value::Null),
        ("executable", Value::Null),
        ("launchCommand", Value::Null),
        ("installPath", Value::Null),
        ("icon", Value::Null),
    ];
    for (k, v) in defaults {
        base.insert(k.to_string(), v);
    }
    for (k, v) in fields {
        base.insert(k.to_string(), v);
    }
    Value::Object(base)
}

fn opt_str(v: Option<String>) -> Value {
    match v {
        Some(s) => json!(s),
        None => Value::Null,
    }
}

/// JS 真值语义（undefined / null / false / "" / 0 为假）
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

fn jstr(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// 真值字符串字段：缺失 / null / 空串返回 None
fn jtruthy_str(v: &Value, key: &str) -> Option<String> {
    if !truthy(v.get(key)) {
        return None;
    }
    match v.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => Some(other.to_string()),
        None => None,
    }
}

fn path_exists(p: &str) -> bool {
    !p.is_empty() && Path::new(p).exists()
}

#[cfg(windows)]
fn run_hidden_timeout(program: &str, args: &[&str], timeout_ms: u64) -> Option<(bool, String)> {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let start = Instant::now();
    let mut success = false;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                success = st.success();
                break;
            }
            Ok(None) => {
                if start.elapsed() > Duration::from_millis(timeout_ms) {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(_) => break,
        }
    }
    let buf = reader.join().unwrap_or_default();
    Some((success, String::from_utf8_lossy(&buf).to_string()))
}

#[cfg(not(windows))]
fn run_hidden_timeout(_program: &str, _args: &[&str], _timeout_ms: u64) -> Option<(bool, String)> {
    None
}

/// 名称归一化：小写、去掉所有非字母数字字符（含中文保留）。用于跨来源比较游戏名
pub fn normalize_name_key(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(c))
        .collect()
}

fn strip_exe_suffix(name: &str) -> String {
    let lower = name.to_lowercase();
    if lower.ends_with(".exe") {
        name[..name.len() - 4].to_string()
    } else {
        name.to_string()
    }
}

/* ----------------------------- Steam ----------------------------- */

static RE_VDF_KV: OnceLock<Regex> = OnceLock::new();
static RE_APP_MANIFEST: OnceLock<Regex> = OnceLock::new();
static RE_STEAM_SKIP: OnceLock<Regex> = OnceLock::new();
static RE_LIB_PATH: OnceLock<Regex> = OnceLock::new();
static RE_LIB_LEGACY: OnceLock<Regex> = OnceLock::new();
static RE_MULTI_SEP: OnceLock<Regex> = OnceLock::new();

fn re_vdf_kv() -> &'static Regex {
    RE_VDF_KV.get_or_init(|| Regex::new(r#""([^"]+)"\s+"([^"]*)""#).unwrap())
}
fn re_app_manifest() -> &'static Regex {
    RE_APP_MANIFEST.get_or_init(|| Regex::new(r"^appmanifest_\d+\.acf$").unwrap())
}
fn re_steam_skip() -> &'static Regex {
    RE_STEAM_SKIP.get_or_init(|| {
        Regex::new(r"(?i)redistributable|steamworks|common redist|\bsdk\b|visual c\+\+|directx|microsoft.*runtime").unwrap()
    })
}
fn re_lib_path() -> &'static Regex {
    RE_LIB_PATH.get_or_init(|| Regex::new(r#""path"\s+"([^"]+)""#).unwrap())
}
fn re_lib_legacy() -> &'static Regex {
    RE_LIB_LEGACY.get_or_init(|| Regex::new(r#""\d+"\s+"([A-Za-z]:[\\/][^"]*)""#).unwrap())
}
fn re_multi_sep() -> &'static Regex {
    RE_MULTI_SEP.get_or_init(|| Regex::new(r"[\\/]+").unwrap())
}

/// 极简 VDF 解析：按行取 `"键" "值"` 对（只取需要的文本）
fn read_vdf_key_values(file_path: &Path) -> HashMap<String, String> {
    let text = fs::read_to_string(file_path).unwrap_or_default();
    let mut result = HashMap::new();
    for line in text.lines() {
        if let Some(c) = re_vdf_kv().captures(line) {
            result.insert(c[1].to_string(), c[2].to_string());
        }
    }
    result
}

/// 规范化库路径，用于「同一目录只算一次」的判断。
/// 必须处理两种来源的差异，否则同一个库会被当成两个：
///   - 注册表 SteamPath 返回 `d:/steam`（正斜杠、可能小写）
///   - libraryfolders.vdf 的 "path" 是 VDF 转义过的 `D:\\steam`（双反斜杠）
pub fn normalize_lib_path(p: &str) -> Option<String> {
    if p.is_empty() {
        return None;
    }
    let s = p.replace("\\\\", "\\");
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let unified = re_multi_sep().replace_all(s, "/");
    let trimmed = unified.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_string())
}

fn lib_path_to_fs(norm: &str) -> String {
    norm.replace('/', &std::path::MAIN_SEPARATOR.to_string())
}

/// 找出所有 Steam 库根目录（去重；返回本机路径分隔符形式）
pub fn find_steam_libraries(steam_path: &str) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut libs: Vec<String> = Vec::new();

    let mut add = |p: &str| {
        if let Some(norm) = normalize_lib_path(p) {
            let key = norm.to_lowercase(); // Windows 路径不区分大小写
            if seen.insert(key) {
                libs.push(lib_path_to_fs(&norm));
            }
        }
    };

    add(steam_path);

    let lf = Path::new(steam_path).join("steamapps").join("libraryfolders.vdf");
    if lf.exists() {
        let text = fs::read_to_string(&lf).unwrap_or_default();
        // 新格式: "path"  "D:\\..."
        for m in re_lib_path().captures_iter(&text) {
            if let Some(c) = m.get(1) {
                add(c.as_str());
            }
        }
        // 旧格式: "1"  "D:\\..."
        for m in re_lib_legacy().captures_iter(&text) {
            if let Some(c) = m.get(1) {
                add(c.as_str());
            }
        }
    }
    libs
}

pub fn scan_steam() -> Vec<Value> {
    let mut games = Vec::new();
    let Some(steam_path) = registry::read_value("HKCU\\Software\\Valve\\Steam", "SteamPath") else {
        return games;
    };
    if !path_exists(&steam_path) {
        return games;
    }

    for lib in find_steam_libraries(&steam_path) {
        let app_dir = Path::new(&lib).join("steamapps");
        if !app_dir.exists() {
            continue;
        }
        let Ok(rd) = fs::read_dir(&app_dir) else { continue };
        let mut files: Vec<String> = rd
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(|s| s.to_string()))
            .filter(|f| re_app_manifest().is_match(f))
            .collect();
        files.sort();
        for f in files {
            let kv = read_vdf_key_values(&app_dir.join(&f));
            let Some(appid) = kv.get("appid").filter(|s| !s.is_empty()) else {
                continue;
            };
            let name = kv
                .get("name")
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| "Steam 游戏".to_string());
            // 跳过 Steam 组件（Steamworks Common Redistributables、SDK、运行库等），不当作游戏列出
            if re_steam_skip().is_match(&name) {
                continue;
            }
            let display_icon = registry::read_value(
                &format!(
                    "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Steam App {}",
                    appid
                ),
                "DisplayIcon",
            );
            let executable = display_icon.as_deref().and_then(registry::clean_exe_from_icon);
            // 同样查 32 位视图（Steam 作为 32 位程序通常把卸载项写在 WOW6432Node 下）
            let executable = executable.or_else(|| {
                let icon32 = registry::read_value(
                    &format!(
                        "HKLM\\SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Steam App {}",
                        appid
                    ),
                    "DisplayIcon",
                );
                icon32.as_deref().and_then(registry::clean_exe_from_icon)
            });
            let launch_command = if executable.is_some() {
                Value::Null
            } else {
                json!(format!("steam://rungameid/{}", appid))
            };
            let install_path = kv
                .get("installdir")
                .filter(|s| !s.is_empty())
                .map(|dir| app_dir.join("common").join(dir).to_string_lossy().to_string());

            games.push(make_game(vec![
                ("id", json!(format!("steam:{}", appid))),
                ("name", json!(name)),
                ("platform", json!("steam")),
                (
                    "cover",
                    json!(format!(
                        "https://cdn.cloudflare.steamstatic.com/steam/apps/{}/library_600x900_2x.jpg",
                        appid
                    )),
                ),
                (
                    "background",
                    json!(format!(
                        "https://cdn.cloudflare.steamstatic.com/steam/apps/{}/library_hero.jpg",
                        appid
                    )),
                ),
                (
                    "defaultBackground",
                    json!(format!(
                        "https://cdn.cloudflare.steamstatic.com/steam/apps/{}/library_hero.jpg",
                        appid
                    )),
                ),
                ("executable", opt_str(executable.clone())),
                ("launchCommand", launch_command),
                ("installPath", opt_str(install_path)),
                ("icon", opt_str(executable)),
            ]));
        }
    }
    games
}

/* ----------------------------- Epic ----------------------------- */

/// 旧版 Epic 启动 URI：命名空间 : CatalogItemId : AppName（顺序不能错，写反会被 Epic 报
/// 「Application Not Owned」——它把最后一段当应用 ID 查所有权）
pub fn build_epic_uri(m: &Value) -> Option<String> {
    let parts: Vec<String> = ["CatalogNamespace", "CatalogItemId", "AppName"]
        .iter()
        .filter_map(|k| jtruthy_str(m, k))
        .collect();
    if parts.is_empty() {
        return None;
    }
    Some(format!(
        "com.epicgames.launcher://apps/{}?action=launch&silent=true",
        parts.join("%3A")
    ))
}

/// 新版 Epic（EGL v2）启动 URI：namespace%3AitemId%3AartifactId
pub fn build_epic_uri_v2(e: &Value) -> Option<String> {
    let parts: Vec<String> = ["namespace", "itemId", "artifactId"]
        .iter()
        .filter_map(|k| jtruthy_str(e, k))
        .collect();
    if parts.is_empty() {
        return None;
    }
    Some(format!(
        "com.epicgames.launcher://apps/{}?action=launch&silent=true",
        parts.join("%3A")
    ))
}

/// 从 eglv2 缓存构建 "namespace:itemId -> 游戏显示名" 映射。
/// 数据源（任一存在即可）：
///   - cache/prod/catalog-cache.json            : { items: { <itemId>: { item: { namespace, title } } } }
///   - cache/prod/account/<hash>/library-cache.json : { items: [ { appId:{namespaceId,itemId}, title } ] }
pub fn build_epic_title_map(roots: &[PathBuf]) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    for root in roots {
        if !root.exists() {
            continue;
        }
        let cat = root.join("cache").join("prod").join("catalog-cache.json");
        if cat.exists() {
            if let Ok(text) = fs::read_to_string(&cat) {
                if let Ok(data) = serde_json::from_str::<Value>(&text) {
                    if let Some(items) = data.get("items").and_then(|v| v.as_object()) {
                        for (k, val) in items {
                            let it = val.get("item").unwrap_or(val);
                            if let (Some(ns), Some(title)) = (jtruthy_str(it, "namespace"), jtruthy_str(it, "title")) {
                                map.insert(format!("{}:{}", ns, k), title);
                            }
                        }
                    }
                }
            }
        }
        let acct_dir = root.join("cache").join("prod").join("account");
        if acct_dir.is_dir() {
            if let Ok(rd) = fs::read_dir(&acct_dir) {
                for acct in rd.flatten() {
                    let lib = acct.path().join("library-cache.json");
                    if !lib.exists() {
                        continue;
                    }
                    let Ok(text) = fs::read_to_string(&lib) else { continue };
                    let Ok(data) = serde_json::from_str::<Value>(&text) else { continue };
                    let Some(items) = data.get("items").and_then(|v| v.as_array()) else {
                        continue;
                    };
                    for it in items {
                        let title = jtruthy_str(it, "title");
                        let app_id = it.get("appId");
                        if let (Some(title), Some(app_id)) = (title, app_id) {
                            if let (Some(ns), Some(item_id)) =
                                (jtruthy_str(app_id, "namespaceId"), jtruthy_str(app_id, "itemId"))
                            {
                                map.insert(format!("{}:{}", ns, item_id), title);
                            }
                        }
                    }
                }
            }
        }
    }
    map
}

/// 解析 eglv2 的 installations.jsonl（JSONL），返回已定位的游戏对象数组。
/// 处理：跳过 header 行（含 version 无 dir）、跳过 deleted、按 installationId 取最新非 deleted 记录。
pub fn parse_eglv2_installations(jsonl_path: &Path, title_map: &HashMap<String, String>) -> Vec<Value> {
    let Ok(text) = fs::read_to_string(jsonl_path) else {
        return Vec::new();
    };
    // 有序表：保持首次插入顺序（对应 JS Map）
    let mut latest: Vec<(String, Value)> = Vec::new();
    for line in text.lines() {
        let s = line.trim();
        if s.is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(s) else { continue };
        // header 行：带 version 且没有 dir
        if obj.get("version").is_some() && !truthy(obj.get("dir")) {
            continue;
        }
        let (Some(installation_id), Some(_dir), Some(_launch)) = (
            jtruthy_str(&obj, "installationId"),
            jtruthy_str(&obj, "dir"),
            jtruthy_str(&obj, "launchExecutable"),
        ) else {
            continue;
        };
        if truthy(obj.get("deleted")) {
            latest.retain(|(k, _)| k != &installation_id);
            continue;
        }
        if let Some(entry) = latest.iter_mut().find(|(k, _)| k == &installation_id) {
            entry.1 = obj;
        } else {
            latest.push((installation_id, obj));
        }
    }

    let mut out = Vec::new();
    for (_, e) in latest {
        let Some(install_location) = jtruthy_str(&e, "dir") else { continue };
        // 安装目录已不存在 → 游戏已卸载（卸载删了目录 / 手动删文件夹），跳过，避免幽灵条目
        if !Path::new(&install_location).exists() {
            continue;
        }
        let launch_executable = jstr(&e, "launchExecutable");
        let exe_path = Path::new(&install_location).join(&launch_executable);
        let executable = if exe_path.exists() {
            Some(exe_path.to_string_lossy().to_string())
        } else {
            None
        };
        let map_key = format!("{}:{}", jstr(&e, "namespace"), jstr(&e, "itemId"));
        let name = title_map.get(&map_key).cloned().unwrap_or_else(|| {
            Path::new(&install_location)
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        });
        let id_part = ["itemId", "namespace"]
            .iter()
            .find_map(|k| jtruthy_str(&e, k))
            .unwrap_or_else(|| install_location.clone());
        let id = format!("epic:{}", id_part);
        let launch_command = build_epic_uri_v2(&e);

        out.push(make_game(vec![
            ("id", json!(id)),
            ("name", json!(name)),
            ("platform", json!("epic")),
            ("executable", opt_str(executable.clone())),
            ("launchCommand", opt_str(launch_command)),
            ("installPath", json!(install_location)),
            ("icon", opt_str(executable)),
        ]));
    }
    out
}

fn merge_epic_game(by_id: &mut Vec<(String, Value)>, g: Value) {
    let id = jstr(&g, "id");
    match by_id.iter_mut().find(|(k, _)| k == &id) {
        Some(entry) => {
            // 已有条目没有 executable、新条目有 → 用新条目替换
            let prev_has_exe = !truthy(entry.1.get("executable"));
            let new_has_exe = truthy(g.get("executable"));
            if prev_has_exe && new_has_exe {
                entry.1 = g;
            }
        }
        None => by_id.push((id, g)),
    }
}

pub fn scan_epic() -> Vec<Value> {
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData").join("Local")));
    let program_data = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\ProgramData"));
    scan_epic_from(local_app_data.as_deref(), Some(program_data.as_path()))
}

fn scan_epic_from(local_app_data: Option<&Path>, program_data: Option<&Path>) -> Vec<Value> {
    let mut by_id: Vec<(String, Value)> = Vec::new();

    // 1) 新版 / 预览版（EGL v2）用户级清单：%LOCALAPPDATA%\com.epicgames.eglv2\installations.jsonl
    //    以及旧版用户级安装：%LOCALAPPDATA%\Epic Games\installations.jsonl
    let mut eglv2_roots: Vec<PathBuf> = Vec::new();
    if let Some(local) = local_app_data {
        eglv2_roots.push(local.join("com.epicgames.eglv2"));
        eglv2_roots.push(local.join("Epic Games"));
    }
    let title_map = build_epic_title_map(&eglv2_roots);
    for root in &eglv2_roots {
        let jsonl = root.join("installations.jsonl");
        if !jsonl.exists() {
            continue;
        }
        for g in parse_eglv2_installations(&jsonl, &title_map) {
            merge_epic_game(&mut by_id, g);
        }
    }

    // 2) 旧版（稳定版 / 预览版通道，机器级安装）：ProgramData\Epic\*\Data\Manifests\*.item
    if let Some(pd) = program_data {
        let epic_root = pd.join("Epic");
        let mut manifest_dirs: Vec<PathBuf> = Vec::new();
        manifest_dirs.push(epic_root.join("EpicGamesLauncher").join("Data").join("Manifests"));
        manifest_dirs.push(
            epic_root
                .join("EpicGamesLauncherPreview")
                .join("Data")
                .join("Manifests"),
        );
        if epic_root.exists() {
            if let Ok(rd) = fs::read_dir(&epic_root) {
                for sub in rd.flatten() {
                    let name = sub.file_name().to_string_lossy().to_string();
                    if name == "." || name == ".." {
                        continue;
                    }
                    let candidate = sub.path().join("Data").join("Manifests");
                    if candidate.exists() {
                        manifest_dirs.push(candidate);
                    }
                }
            }
        }
        let mut seen_dirs: HashSet<String> = HashSet::new();
        for dir in manifest_dirs {
            let dir_key = dir.to_string_lossy().to_string();
            if !dir.exists() || !seen_dirs.insert(dir_key) {
                continue;
            }
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            let mut files: Vec<String> = rd
                .flatten()
                .filter_map(|e| e.file_name().to_str().map(|s| s.to_string()))
                .filter(|f| f.ends_with(".item"))
                .collect();
            files.sort();
            for f in files {
                let Ok(text) = fs::read_to_string(dir.join(&f)) else { continue };
                let Ok(m) = serde_json::from_str::<Value>(&text) else { continue };
                let name = jtruthy_str(&m, "DisplayName")
                    .or_else(|| jtruthy_str(&m, "AppName"))
                    .unwrap_or_else(|| "Epic 游戏".to_string());
                let install_location = jtruthy_str(&m, "InstallLocation").unwrap_or_default();
                // 安装目录不存在 → 已卸载，跳过
                if install_location.is_empty() || !Path::new(&install_location).exists() {
                    continue;
                }
                let executable = jtruthy_str(&m, "LaunchExecutable").and_then(|le| {
                    let p = Path::new(&install_location).join(le);
                    if p.exists() {
                        Some(p.to_string_lossy().to_string())
                    } else {
                        None
                    }
                });
                let id_part = jtruthy_str(&m, "CatalogItemId")
                    .or_else(|| jtruthy_str(&m, "AppName"))
                    .unwrap_or_else(|| name.clone());
                let id = format!("epic:{}", id_part);
                let g = make_game(vec![
                    ("id", json!(id)),
                    ("name", json!(name)),
                    ("platform", json!("epic")),
                    ("executable", opt_str(executable.clone())),
                    ("launchCommand", opt_str(build_epic_uri(&m))),
                    ("installPath", json!(install_location)),
                    ("icon", opt_str(executable)),
                ]);
                merge_epic_game(&mut by_id, g);
            }
        }
    }

    by_id.into_iter().map(|(_, v)| v).collect()
}

/* ----------------------------- 战网 (Battle.net / 国服) ----------------------------- */

// 战网产品代码 -> 显示名
const BNET_GAMES: &[(&str, &str)] = &[
    ("wow", "魔兽世界"),
    ("wow_classic", "魔兽世界（怀旧服）"),
    ("wow_classic_beta", "魔兽世界（怀旧服测试）"),
    ("d3", "暗黑破坏神 III"),
    ("sc2", "星际争霸 II"),
    ("wtcg", "炉石传说"),
    ("ow", "守望先锋"),
    ("ow2", "守望先锋 2"),
    ("pro", "Call of Duty"),
    ("fore", "使命召唤：黑色行动 4"),
    ("viper", "使命召唤：先锋"),
    ("laurel", "使命召唤"),
    ("odin", "使命召唤"),
];

// 卸载表子键/显示名 -> 战网官方产品代码（用于 --exec="launch <CODE>"）
const BNET_NAME_TO_CODE: &[(&str, &str)] = &[
    ("hearthstone", "WTCG"),
    ("hearthstone and battlenet", "WTCG"),
    ("world of warcraft", "WoW"),
    ("world of warcraft classic", "wow_classic"),
    ("diablo iii", "D3"),
    ("diablo ii resurrected", "OSI"),
    ("diablo iv", "Fen"),
    ("starcraft ii", "S2"),
    ("starcraft", "S1"),
    ("starcraft remastered", "S1"),
    ("warcraft iii", "W3"),
    ("warcraft iii reforged", "W3"),
    ("heroes of the storm", "Hero"),
    ("overwatch", "Pro"),
    ("overwatch 2", "Pro"),
    ("destiny 2", "DST2"),
];

/// 战网产品代码 → 中文名（大小写不敏感）
pub fn bnet_display_name(code: &str) -> Option<&'static str> {
    if code.is_empty() {
        return None;
    }
    let lower = code.to_lowercase();
    BNET_GAMES.iter().find(|(c, _)| *c == lower).map(|(_, n)| *n)
}

/// 战网游戏的启动命令：有客户端时用官方命令行 `"<Battle.net.exe>" --exec="launch <代码>"`，
/// 找不到客户端才退回 `battlenet://<代码>`（国服客户端该协议只唤起/登录、不启动游戏）
pub fn build_bnet_launch_command(code: &str, launcher: Option<&str>) -> String {
    if let Some(l) = launcher {
        if !l.is_empty() && Path::new(l).exists() {
            return format!("\"{}\" --exec=\"launch {}\"", l, code);
        }
    }
    format!("battlenet://{}", code)
}

fn re_bnet_launcher_key() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)battle\.?net").unwrap())
}

fn re_bnet_skip_key() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)battle\.?net|^agent$|blizzard battle\.?net").unwrap())
}

pub fn detect_battle_net_launcher(settings: &Value) -> Option<String> {
    if let Some(s) = settings.get("battleNetLauncher").and_then(|v| v.as_str()) {
        if !s.is_empty() && Path::new(s).exists() {
            return Some(s.to_string());
        }
    }
    // 卸载表里查找 Battle.net
    let uninstall_key = "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
    let mut candidates: Vec<String> = Vec::new();
    for k in registry::list_subkeys(uninstall_key) {
        if re_bnet_launcher_key().is_match(&k) {
            if let Some(loc) = registry::read_value(&format!("{}\\{}", uninstall_key, k), "InstallLocation") {
                if !loc.is_empty() {
                    candidates.push(Path::new(&loc).join("Battle.net.exe").to_string_lossy().to_string());
                }
            }
        }
    }
    let common = [
        "C:\\Program Files (x86)\\Battle.net\\Battle.net.exe",
        "C:\\Program Files\\Battle.net\\Battle.net.exe",
        "C:\\Program Files (x86)\\NetEase\\Battle.net\\Battle.net.exe",
    ];
    for c in candidates.iter().map(|s| s.as_str()).chain(common.iter().copied()) {
        if path_exists(c) {
            return Some(c.to_string());
        }
    }
    None
}

/// 订阅表子键名 / 显示名 → 战网产品代码
fn resolve_bnet_code(key_lower: &str, display_name: &str) -> Option<String> {
    if let Some((_, c)) = BNET_NAME_TO_CODE.iter().find(|(k, _)| *k == key_lower) {
        return Some((*c).to_string());
    }
    let name_key = normalize_name_key(display_name);
    if !name_key.is_empty() {
        for (n, c) in BNET_NAME_TO_CODE {
            let nk = normalize_name_key(n);
            if name_key == nk || (!nk.is_empty() && name_key.contains(&nk)) {
                return Some((*c).to_string());
            }
        }
    }
    // 中文名对照 BNET_GAMES 的值（如 "炉石传说"）
    if !display_name.is_empty() {
        for (c, cn) in BNET_GAMES {
            if normalize_name_key(cn) == name_key {
                return Some((*c).to_string());
            }
        }
    }
    None
}

/// 来源 1（老）：HKCU\...\Battle.net\LaunchOptions\<code>\Executable（国际服老客户端）
fn scan_bnet_launch_options(launcher: Option<&str>, games: &mut Vec<Value>) {
    let key = "HKCU\\Software\\Blizzard Entertainment\\Battle.net\\LaunchOptions";
    for code in registry::list_subkeys(key) {
        let lower = code.to_lowercase();
        if lower == "battle.net" || lower == "bnet" {
            continue;
        }
        let exe = registry::read_value(&format!("{}\\{}", key, code), "Executable");
        let exe = exe.filter(|e| !e.is_empty());
        let executable = exe.clone().filter(|e| Path::new(e).exists());
        let install_path = exe
            .as_deref()
            .and_then(|e| Path::new(e).parent().map(|p| p.to_string_lossy().to_string()));
        let name = bnet_display_name(&code)
            .map(|s| s.to_string())
            .unwrap_or_else(|| code.to_uppercase());
        games.push(make_game(vec![
            ("id", json!(format!("battlenet:{}", lower))),
            ("name", json!(name)),
            ("platform", json!("battlenet")),
            ("executable", opt_str(executable)),
            ("launchCommand", json!(build_bnet_launch_command(&code, launcher))),
            ("installPath", opt_str(install_path)),
            ("icon", opt_str(exe)),
        ]));
    }
}

/// 来源 2（新）：卸载表。国服战网 / 新版客户端不写 LaunchOptions，
/// 但已安装游戏在卸载表里一定有条目（DisplayName / DisplayIcon）
fn scan_bnet_uninstall(launcher: Option<&str>, games: &mut Vec<Value>) {
    let roots = [
        "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        "HKLM\\SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
    ];
    let mut seen_codes: HashSet<String> = games
        .iter()
        .map(|g| jstr(g, "id").to_lowercase())
        .collect();

    for root in roots {
        for (k, display_name) in registry::subkeys_with_value(root, "DisplayName") {
            // 排除启动器自身与通用框架
            if re_bnet_skip_key().is_match(&k) {
                continue;
            }
            let Some(code) = resolve_bnet_code(&k.to_lowercase(), &display_name) else {
                continue;
            };
            let id = format!("battlenet:{}", code.to_lowercase());
            if seen_codes.contains(&id) {
                continue; // LaunchOptions 来源已收录
            }
            seen_codes.insert(id.clone());

            let exe = registry::read_value(&format!("{}\\{}", root, k), "DisplayIcon")
                .as_deref()
                .and_then(registry::clean_exe_from_icon);
            let executable = exe.clone().filter(|e| Path::new(e).exists());
            let install_path = exe
                .as_deref()
                .and_then(|e| Path::new(e).parent().map(|p| p.to_string_lossy().to_string()));
            // 显示名优先用标准中文名（注册表乱码时注册表名不可读）
            let is_clean = !display_name.is_empty() && !display_name.contains('\u{FFFD}');
            let name = if is_clean {
                display_name.clone()
            } else {
                bnet_display_name(&code)
                    .map(|s| s.to_string())
                    .or_else(|| if display_name.is_empty() { None } else { Some(display_name.clone()) })
                    .unwrap_or_else(|| k.clone())
            };
            games.push(make_game(vec![
                ("id", json!(id)),
                ("name", json!(name)),
                ("platform", json!("battlenet")),
                ("executable", opt_str(executable)),
                ("launchCommand", json!(build_bnet_launch_command(&code, launcher))),
                ("installPath", opt_str(install_path)),
                ("icon", opt_str(exe)),
            ]));
        }
    }
}

pub fn scan_battle_net(settings: &Value) -> Vec<Value> {
    let launcher = detect_battle_net_launcher(settings);
    let mut games = Vec::new();
    scan_bnet_launch_options(launcher.as_deref(), &mut games);
    scan_bnet_uninstall(launcher.as_deref(), &mut games);

    // 按 id 去重：两个来源可能命中同一款游戏
    let mut seen: HashSet<String> = HashSet::new();
    games
        .into_iter()
        .filter(|g| seen.insert(jstr(g, "id").to_lowercase()))
        .collect()
}

/* ----------------------------- 育碧 (Ubisoft Connect) ----------------------------- */

/// 育碧的安装登记表有三处，必须都查（新版 Ubisoft Connect 只写 HKCU 的 InstallState）
const UBI_INSTALL_KEYS: [&str; 3] = [
    "HKLM\\SOFTWARE\\WOW6432Node\\Ubisoft\\Launcher\\Installs",
    "HKLM\\SOFTWARE\\Ubisoft\\Launcher\\Installs",
    "HKCU\\SOFTWARE\\Ubisoft\\Launcher\\Installs",
];

/// 育碧启动器自身的登记键（Installs 的父键，从中取启动器安装位置）
const UBI_LAUNCHER_KEYS: [&str; 2] = [
    "HKLM\\SOFTWARE\\WOW6432Node\\Ubisoft\\Launcher",
    "HKLM\\SOFTWARE\\Ubisoft\\Launcher",
];

/// 安装目录名 → 显示名：Watch_Dogs → Watch Dogs
pub fn pretty_ubisoft_name(dir: &str) -> String {
    let trimmed = dir.trim_end_matches(['\\', '/']);
    let base = trimmed.rsplit(['\\', '/']).next().unwrap_or("");
    let mut out = String::new();
    let mut prev_space = false;
    for ch in base.chars() {
        let c = if ch == '_' { ' ' } else { ch };
        if c == ' ' {
            if !prev_space && !out.is_empty() {
                out.push(' ');
            }
            prev_space = true;
        } else {
            out.push(c);
            prev_space = false;
        }
    }
    out.trim().to_string()
}

/// 育碧游戏的根目录候选（启动器安装位置下的 games/ + 默认位置），只返回真实存在的
fn ubisoft_games_roots() -> Vec<PathBuf> {
    let mut roots: Vec<String> = Vec::new();
    let mut push = |p: &str| {
        let s = p.replace('/', &std::path::MAIN_SEPARATOR.to_string());
        let s = s.trim_end_matches(['\\', '/']).to_string();
        if !s.is_empty() && !roots.iter().any(|r| r.eq_ignore_ascii_case(&s)) {
            roots.push(s);
        }
    };
    for k in UBI_LAUNCHER_KEYS {
        if let Some(dir) = registry::read_value(k, "InstallDir") {
            push(&dir);
        }
    }
    let pf86 = std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| "C:\\Program Files (x86)".to_string());
    push(&Path::new(&pf86).join("Ubisoft").join("Ubisoft Game Launcher").to_string_lossy());
    roots
        .iter()
        .map(|r| Path::new(r).join("games"))
        .filter(|d| d.exists())
        .collect()
}

/// 在目录里找第一个 .exe（最多两层，避免过深扫描；最多取 3 个）
fn walk_for_exe(dir: &str, depth: usize) -> Vec<String> {
    if depth > 2 {
        return Vec::new();
    }
    let mut found: Vec<String> = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else { return found };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            found.extend(walk_for_exe(&p.to_string_lossy(), depth + 1));
        } else if p.is_file() && e.file_name().to_string_lossy().to_lowercase().ends_with(".exe") {
            found.push(p.to_string_lossy().to_string());
        }
        if found.len() >= 3 {
            break;
        }
    }
    found
}

pub fn scan_ubisoft() -> Vec<Value> {
    let mut games: Vec<Value> = Vec::new();

    // 1) 注册表登记的游戏
    let mut ids: Vec<String> = Vec::new();
    let mut id_seen: HashSet<String> = HashSet::new();
    for k in UBI_INSTALL_KEYS {
        for id in registry::list_subkeys(k) {
            if id_seen.insert(id.clone()) {
                ids.push(id);
            }
        }
    }

    for id in ids {
        // 安装目录：HKLM(32 位) → HKLM(64 位) → HKCU
        let mut install_dir: Option<String> = None;
        for k in UBI_INSTALL_KEYS {
            if let Some(v) = registry::read_value(&format!("{}\\{}", k, id), "InstallDir") {
                if !v.is_empty() {
                    let s = v
                        .replace('/', &std::path::MAIN_SEPARATOR.to_string())
                        .trim_end_matches(['\\', '/'])
                        .to_string();
                    if !s.is_empty() {
                        install_dir = Some(s);
                        break;
                    }
                }
            }
        }
        // 有 id 但没有安装目录：只是「安装状态」残留（游戏已卸载或不在本机），跳过
        let Some(install_dir) = install_dir else { continue };

        let on_disk = Path::new(&install_dir).exists();
        let executable = if on_disk {
            walk_for_exe(&install_dir, 0).into_iter().next()
        } else {
            None
        };
        // 显示名：注册表 Name（老版启动器会写）→ 安装目录名兜底
        let reg_name = registry::read_value(&format!("{}\\{}", UBI_INSTALL_KEYS[0], id), "Name")
            .filter(|s| !s.is_empty());
        let name = reg_name
            .or_else(|| {
                let p = pretty_ubisoft_name(&install_dir);
                if p.is_empty() { None } else { Some(p) }
            })
            .unwrap_or_else(|| format!("育碧游戏 {}", id));

        games.push(make_game(vec![
            ("id", json!(format!("ubisoft:{}", id))),
            ("name", json!(name)),
            ("platform", json!("ubisoft")),
            ("executable", opt_str(executable.clone())),
            // 始终给 uplay:// URI：育碧游戏依赖 Ubisoft Connect 会话，直接跑 exe 会因无有效会话立即退出
            ("launchCommand", json!(format!("uplay://launch/{}/0", id))),
            ("installPath", json!(install_dir)),
            ("icon", opt_str(executable)),
        ]));
    }

    // 2) 兜底：注册表没登记、但确实躺在育碧 games 目录里的（手动搬过安装位置等情况）
    let mut known: HashSet<String> = games
        .iter()
        .filter_map(|g| g.get("installPath").and_then(|v| v.as_str()))
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches(['\\', '/']).to_lowercase())
        .collect();
    for root in ubisoft_games_roots() {
        let Ok(rd) = fs::read_dir(&root) else { continue };
        let mut dirs: Vec<String> = rd
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().to_str().map(|s| s.to_string()))
            .collect();
        dirs.sort();
        for d in dirs {
            let full = root.join(&d);
            let full_s = full.to_string_lossy().to_string();
            if known.contains(&full_s.to_lowercase()) {
                continue; // 已由注册表收录
            }
            let exes = walk_for_exe(&full_s, 0);
            if exes.is_empty() {
                continue; // 没有 exe，跳过（避免误报）
            }
            known.insert(full_s.to_lowercase());
            let pretty = pretty_ubisoft_name(&full_s);
            games.push(make_game(vec![
                ("id", json!(format!("ubisoft:folder:{}", d))),
                ("name", json!(if pretty.is_empty() { d.clone() } else { pretty })),
                ("platform", json!("ubisoft")),
                ("executable", json!(exes[0])),
                ("launchCommand", Value::Null),
                ("installPath", json!(full_s)),
                ("icon", json!(exes[0])),
            ]));
        }
    }
    games
}

/* ----------------------------- Xbox / Microsoft Store ----------------------------- */

/// 枚举可用盘符（C:–Z:）
fn list_drives() -> Vec<String> {
    let mut out = Vec::new();
    for c in b'C'..=b'Z' {
        let d = format!("{}:\\", c as char);
        if Path::new(&d).exists() {
            out.push(d);
        }
    }
    out
}

struct AppxInfo {
    pfn: String,
    app_id: String,
    install_location: Option<String>,
}

/// 用 PowerShell 列出已安装的 Xbox/MSIX 游戏包：返回 包名 → {pfn, appId, installLocation}
/// 判据：包内含 MicrosoftGame.config —— Xbox 打包游戏的标志文件，可精准排除系统应用
fn list_appx_packages() -> Vec<(String, AppxInfo)> {
    let script = [
        "Get-AppxPackage | Where-Object { -not $_.IsFramework } | ForEach-Object {",
        "  $p = $_; try {",
        "    $loc = $p.InstallLocation; if (-not $loc) { return }",
        "    if (-not (Test-Path -LiteralPath (Join-Path $loc 'MicrosoftGame.config'))) { return }",
        "    $m = Get-AppxPackageManifest $p;",
        "    foreach ($a in $m.Package.Applications.Application) {",
        "      if ($a.Id) { \"$($p.Name)`t$($p.PackageFamilyName)`t$($a.Id)`t$loc\" }",
        "    }",
        "  } catch {}",
        "}",
    ]
    .join("\n");
    let mut map: Vec<(String, AppxInfo)> = Vec::new();
    let Some((ok, stdout)) = run_hidden_timeout(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", &script],
        30_000,
    ) else {
        return map;
    };
    if !ok || stdout.is_empty() {
        return map;
    }
    for line in stdout.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 3 {
            continue;
        }
        let name = parts[0].trim().to_string();
        if name.is_empty() {
            continue;
        }
        let loc = parts.get(3).map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| s.to_string());
        let info = AppxInfo {
            pfn: parts[1].trim().to_string(),
            app_id: parts[2].trim().to_string(),
            install_location: loc,
        };
        if let Some(entry) = map.iter_mut().find(|(k, _)| k == &name) {
            entry.1 = info;
        } else {
            map.push((name, info));
        }
    }
    map
}

#[derive(Debug, Clone, Default)]
struct MicrosoftGameConfig {
    identity_name: Option<String>,
    display_name: Option<String>,
    executable: Option<String>,
}

fn re_identity_name() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)<Identity\s[^>]*Name="([^"]+)""#).unwrap())
}
fn re_default_display_name() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)DefaultDisplayName="([^"]+)""#).unwrap())
}
fn re_executable_tag() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)<Executable\s[^>]*Name="([^"]+)""#).unwrap())
}
fn re_xbox_skip_dir_in_exe() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(audio|sound|music|video|movies|cinematics|localization|locale|lang|languages|textures|assets|paks|shaders|redist|_commonredist|support|symbols|pdb|installers)$").unwrap()
    })
}
fn re_xbox_games_skip() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(GameSave|GameDVR|Temp|Microsoft\.|WindowsApps|ModifiableWindowsApps)$").unwrap())
}
fn re_camel_split() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([a-z])([A-Z])").unwrap())
}

/// 读取 Xbox 游戏的 MicrosoftGame.config，取显示名 / 包名 / 主 exe
fn read_microsoft_game_config(game_dir: &Path) -> Option<MicrosoftGameConfig> {
    let candidates = [
        game_dir.join("MicrosoftGame.config"),
        game_dir.join("Content").join("MicrosoftGame.config"),
    ];
    for f in candidates {
        if !f.exists() {
            continue;
        }
        let Ok(xml) = fs::read_to_string(&f) else { continue };
        let cap = |re: &Regex| re.captures(&xml).and_then(|c| c.get(1)).map(|m| m.as_str().to_string());
        return Some(MicrosoftGameConfig {
            identity_name: cap(re_identity_name()),
            display_name: cap(re_default_display_name()),
            executable: cap(re_executable_tag()),
        });
    }
    None
}

struct ExeCandidate {
    path: String,
    name: String,
    size: u64,
}

fn collect_exe_candidates(dir: &Path, depth: usize, cands: &mut Vec<ExeCandidate>) {
    if depth > 4 || cands.len() > 500 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if cands.len() > 500 {
            break;
        }
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if !re_xbox_skip_dir_in_exe().is_match(&name) {
                collect_exe_candidates(&p, depth + 1, cands);
            }
        } else if p.is_file() && name.to_lowercase().ends_with(".exe") && !skip_exe_re().is_match(&name) {
            let size = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            cands.push(ExeCandidate {
                path: p.to_string_lossy().to_string(),
                name: strip_exe_suffix(&name),
                size,
            });
        }
    }
}

/// 在游戏目录里挑主 exe：优先 MicrosoftGame.config 指定名 → 名字贴近 → 体积最大
fn find_main_exe(root_dir: &Path, prefer_names: &[String]) -> Option<String> {
    let mut cands: Vec<ExeCandidate> = Vec::new();
    collect_exe_candidates(root_dir, 0, &mut cands);
    if cands.is_empty() {
        return None;
    }
    let wants: Vec<String> = prefer_names
        .iter()
        .filter(|s| !s.is_empty())
        .map(|s| strip_exe_suffix(s).to_lowercase())
        .collect();
    // 1) 精确匹配期望名（MicrosoftGame.config 里的 Executable）
    for w in &wants {
        if let Some(hit) = cands.iter().find(|c| c.name.to_lowercase() == *w) {
            return Some(hit.path.clone());
        }
    }
    // 2) 名字互为子串
    for w in &wants {
        if w.chars().count() < 4 {
            continue;
        }
        if let Some(hit) = cands.iter().find(|c| {
            let n = c.name.to_lowercase();
            n.contains(w.as_str()) || w.contains(&n)
        }) {
            return Some(hit.path.clone());
        }
    }
    // 3) 体积最大者（主程序通常最大）
    cands.sort_by(|a, b| b.size.cmp(&a.size));
    Some(cands[0].path.clone())
}

pub fn scan_xbox(settings: &Value) -> Vec<Value> {
    let mut games: Vec<Value> = Vec::new();
    let pkg_map = list_appx_packages();

    // 来源 1：XboxGames 目录（Xbox App 安装的 PC 游戏）
    for drive in list_drives() {
        let root = Path::new(&drive).join("XboxGames");
        if !root.exists() {
            continue;
        }
        let Ok(rd) = fs::read_dir(&root) else { continue };
        let mut dirs: Vec<String> = rd
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().to_str().map(|s| s.to_string()))
            .collect();
        dirs.sort();
        for d in dirs {
            if re_xbox_games_skip().is_match(&d) {
                continue;
            }
            let game_dir = root.join(&d);
            let cfg = read_microsoft_game_config(&game_dir);
            let title = cfg
                .as_ref()
                .and_then(|c| c.display_name.clone())
                .unwrap_or_else(|| d.clone());
            let prefer: Vec<String> = [
                cfg.as_ref().and_then(|c| c.executable.clone()),
                Some(d.clone()),
                Some(title.clone()),
            ]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect();
            let exe = find_main_exe(&game_dir, &prefer);

            // 若能匹配到已安装的 Appx 包，用官方 AUMID 启动最稳（部分 Game Pass 游戏需经 Xbox 服务）
            let mut launch_command: Option<String> = None;
            if let Some(identity) = cfg.as_ref().and_then(|c| c.identity_name.clone()) {
                if let Some((_, info)) = pkg_map.iter().find(|(k, _)| k == &identity) {
                    if !info.pfn.is_empty() && !info.app_id.is_empty() {
                        launch_command = Some(format!("shell:AppsFolder\\{}!{}", info.pfn, info.app_id));
                    }
                }
            }

            games.push(make_game(vec![
                ("id", json!(format!("xbox:{}", d))),
                ("name", json!(title)),
                ("platform", json!("xbox")),
                ("executable", opt_str(exe.clone())),
                ("launchCommand", opt_str(launch_command)),
                ("installPath", json!(game_dir.to_string_lossy())),
                ("icon", opt_str(exe)),
            ]));
        }
    }

    // 来源 2：直接列出 MSIX/Store 游戏包（已用 MicrosoftGame.config 精准过滤）
    if vbool(settings, "scanXboxApps", false) {
        let seen: HashSet<String> = games.iter().map(|g| jstr(g, "id")).collect();
        let dirs: Vec<String> = games
            .iter()
            .filter_map(|g| g.get("installPath").and_then(|v| v.as_str()))
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect();
        let mut name_keys: HashSet<String> = games
            .iter()
            .map(|g| normalize_name_key(&jstr(g, "name")))
            .filter(|s| !s.is_empty())
            .collect();
        for (pkg_name, info) in &pkg_map {
            if info.pfn.is_empty() || info.app_id.is_empty() {
                continue;
            }
            let id = format!("xbox:appx:{}", info.pfn);
            if seen.contains(&id) {
                continue;
            }
            let loc = info.install_location.clone().unwrap_or_default();
            if !loc.is_empty()
                && dirs
                    .iter()
                    .any(|d| !d.is_empty() && loc.to_lowercase().starts_with(&d.to_lowercase()))
            {
                continue;
            }
            let bare_name = if pkg_name.contains('.') {
                pkg_name.split('.').skip(1).collect::<Vec<_>>().join(".")
            } else {
                pkg_name.clone()
            };
            let pkg_key = normalize_name_key(&bare_name);
            if !pkg_key.is_empty() && name_keys.contains(&pkg_key) {
                continue;
            }
            let title = re_camel_split().replace_all(&bare_name, "$1 $2").to_string();
            games.push(make_game(vec![
                ("id", json!(id)),
                ("name", json!(title)),
                ("platform", json!("xbox")),
                ("executable", Value::Null),
                ("launchCommand", json!(format!("shell:AppsFolder\\{}!{}", info.pfn, info.app_id))),
                ("installPath", opt_str(info.install_location.clone())),
                ("icon", Value::Null),
            ]));
            let title_key = normalize_name_key(&title);
            if !title_key.is_empty() {
                name_keys.insert(title_key);
            }
        }
    }
    games
}

/* ----------------------------- 汇总 ----------------------------- */

/// 全平台扫描；每个平台独立容错，失败只影响自己
pub fn scan_all(settings: &Value) -> Vec<Value> {
    let started = Instant::now();
    let mut all: Vec<Value> = Vec::new();
    let mut counts: [(&str, usize); 5] = [("Steam", 0), ("Epic", 0), ("战网", 0), ("育碧", 0), ("Xbox", 0)];
    if vbool(settings, "scanSteam", false) {
        let g = scan_steam();
        counts[0].1 = g.len();
        all.extend(g);
    }
    if vbool(settings, "scanEpic", false) {
        let g = scan_epic();
        counts[1].1 = g.len();
        all.extend(g);
    }
    if vbool(settings, "scanBattleNet", false) {
        let g = scan_battle_net(settings);
        counts[2].1 = g.len();
        all.extend(g);
    }
    if vbool(settings, "scanUbisoft", false) {
        let g = scan_ubisoft();
        counts[3].1 = g.len();
        all.extend(g);
    }
    if vbool(settings, "scanXbox", false) {
        let g = scan_xbox(settings);
        counts[4].1 = g.len();
        all.extend(g);
    }

    // 兜底去重：任何来源重复产出同一 id 时只保留第一条
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<Value> = Vec::new();
    for g in all {
        let id = jstr(&g, "id");
        if id.is_empty() {
            continue;
        }
        if seen.insert(id.to_lowercase()) {
            out.push(g);
        }
    }
    let summary: Vec<String> = counts.iter().map(|(n, c)| format!("{} {}", n, c)).collect();
    crate::log::log(
        "scan",
        &format!(
            "平台扫描完成：{}（去重后共 {} 款，耗时 {}ms）",
            summary.join(" / "),
            out.len(),
            started.elapsed().as_millis()
        ),
    );
    out
}

/* ----------------------------- 文件夹扫描（手动添加用） ----------------------------- */

fn skip_exe_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(unins\d+|vc_redist|vc_redist\.\w+|dxwebsetup|directxsetup|dotnetfx|dotnet|\w*setup|install|repair|patch|crashsender|unitycrashhandler|unitycrashhandler64|steam|game_save|\w*helper|\w*launcher|redist|\w*redist|awesomium|webkit|wowhelper|blizzard|agent|updater|update|notification|browser|chrome|ffmpeg|getvalue|geteven|binkpkg|physx|eac|easyanticheat|beclient|x64|crashreport|sendreport)\.exe$").unwrap()
    })
}

fn skip_dir_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(redist|commonredist|_commonredist|support|directx|vcredist|dotnet|deps|\.|\.\.|__macosx|engine|bin|x64|plugins|data|sdk|sdk_.*|thirdparty|windows|win32|win64|native|localization|locale|lang|languages|soundtrack|tools|extras)$").unwrap()
    })
}

fn find_exes_rec(folder: &Path, depth: usize, max_depth: usize, out: &mut Vec<Value>) {
    if depth > max_depth || out.len() >= 500 {
        return;
    }
    let Ok(rd) = fs::read_dir(folder) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if out.len() >= 500 {
            break;
        }
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if skip_dir_re().is_match(&name) {
                continue;
            }
            find_exes_rec(&p, depth + 1, max_depth, out);
        } else if p.is_file() && name.to_lowercase().ends_with(".exe") {
            if skip_exe_re().is_match(&name) {
                continue;
            }
            let lower = p.to_string_lossy().to_lowercase();
            if lower.contains("redist") || lower.contains("_commonredist") {
                continue;
            }
            out.push(json!({
                "name": strip_exe_suffix(&name),
                "path": p.to_string_lossy().to_string()
            }));
        }
    }
}

/// 在文件夹内（默认 3 层深度）查找游戏 exe；返回 { name, path } 列表
pub fn find_exes(folder: &str) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    find_exes_rec(Path::new(folder), 0, 3, &mut out);
    out
}

/* ----------------------------- 单元测试 ----------------------------- */

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn now_nanos() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("pcm-test-{}-{}-{}", tag, std::process::id(), now_nanos()));
            fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_file(p: &Path, content: &str) {
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut f = fs::File::create(p).unwrap();
        f.write_all(content.as_bytes()).unwrap();
    }

    #[test]
    fn steam_library_dedup() {
        // 注册表 SteamPath 为正斜杠小写，VDF 里为转义反斜杠路径 → 同一个目录只算一次
        let tmp = TempDir::new("steam-lib");
        let steam = tmp.path().join("Steam");
        let other = tmp.path().join("Library2");
        fs::create_dir_all(steam.join("steamapps")).unwrap();
        fs::create_dir_all(&other).unwrap();
        let esc = |p: &Path| p.to_string_lossy().replace('\\', "\\\\");
        write_file(
            &steam.join("steamapps").join("libraryfolders.vdf"),
            &format!(
                "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}",
                esc(&steam),
                esc(&other)
            ),
        );
        let reg_form = steam.to_string_lossy().replace('\\', "/");
        let reg_form = {
            let mut chars: Vec<char> = reg_form.chars().collect();
            if chars.len() > 1 && chars[1] == ':' {
                chars[0] = chars[0].to_ascii_lowercase();
            }
            chars.into_iter().collect::<String>()
        };
        let libs = find_steam_libraries(&reg_form);
        let key = |p: &str| normalize_lib_path(p).unwrap_or_default().to_lowercase();
        let t_key = key(&steam.to_string_lossy());
        let same = libs.iter().filter(|l| key(l) == t_key).count();
        assert_eq!(libs.len(), 2, "libs={:?}", libs);
        assert_eq!(same, 1);

        assert_eq!(normalize_lib_path("D:\\\\SteamLibrary\\").as_deref(), Some("D:/SteamLibrary"));
        assert_eq!(normalize_lib_path("d:/steam/").as_deref(), Some("d:/steam"));
        assert_eq!(normalize_lib_path("  "), None);
    }

    #[test]
    fn epic_uri_and_degrade() {
        let m = json!({
            "CatalogNamespace": "fn",
            "CatalogItemId": "4fe75bbc5a674f4f9b356b5c90567da5",
            "AppName": "Fortnite"
        });
        assert_eq!(
            build_epic_uri(&m).as_deref(),
            Some("com.epicgames.launcher://apps/fn%3A4fe75bbc5a674f4f9b356b5c90567da5%3AFortnite?action=launch&silent=true")
        );
        assert_eq!(
            build_epic_uri(&json!({"CatalogItemId":"abc","AppName":"Fortnite"})).as_deref(),
            Some("com.epicgames.launcher://apps/abc%3AFortnite?action=launch&silent=true")
        );
        assert_eq!(build_epic_uri(&json!({"DisplayName":"x"})), None);

        assert_eq!(build_epic_uri_v2(&json!({})), None);
        assert_eq!(
            build_epic_uri_v2(&json!({"namespace":"a","itemId":"b","artifactId":"c"})).as_deref(),
            Some("com.epicgames.launcher://apps/a%3Ab%3Ac?action=launch&silent=true")
        );
    }

    #[test]
    fn epic_eglv2_parse() {
        let tmp = TempDir::new("eglv2");
        let root = tmp.path().join("com.epicgames.eglv2");
        let cache_prod = root.join("cache").join("prod");
        write_file(
            &cache_prod.join("catalog-cache.json"),
            &json!({"items": {"item-xyz": {"item": {"id": "item-xyz", "namespace": "ns-1", "title": "My Epic Game"}}}}).to_string(),
        );
        let installed = tmp.path().join("installed");
        write_file(&installed.join("game.exe"), "mz fake");
        let jsonl = [
            json!({"version": 1, "entries": 3}).to_string(),
            String::new(),
            json!({"installationId":"i1","dir": installed.to_string_lossy(),"namespace":"ns-1","itemId":"item-xyz","artifactId":"art-1","launchExecutable":"game.exe"}).to_string(),
            json!({"installationId":"i2","dir":"C:/games/Del","namespace":"ns-2","itemId":"item-del","artifactId":"art-2","launchExecutable":"del.exe","deleted":true}).to_string(),
            json!({"installationId":"i3","dir":"C:/games/AlreadyRemoved","namespace":"ns-3","itemId":"item-gone","artifactId":"art-3","launchExecutable":"gone.exe"}).to_string(),
        ]
        .join("\n");
        write_file(&root.join("installations.jsonl"), &jsonl);

        let title_map = build_epic_title_map(&[root.clone()]);
        assert_eq!(title_map.get("ns-1:item-xyz").map(|s| s.as_str()), Some("My Epic Game"));

        let games = parse_eglv2_installations(&root.join("installations.jsonl"), &title_map);
        assert_eq!(games.len(), 1, "games={:?}", games);
        let g = &games[0];
        assert_eq!(jstr(g, "id"), "epic:item-xyz");
        assert_eq!(jstr(g, "name"), "My Epic Game");
        assert_eq!(
            jstr(g, "launchCommand"),
            "com.epicgames.launcher://apps/ns-1%3Aitem-xyz%3Aart-1?action=launch&silent=true"
        );
        assert!(jstr(g, "executable").to_lowercase().ends_with("game.exe"));
        assert!(!games.iter().any(|g| jstr(g, "id") == "epic:item-gone"));
    }

    #[test]
    fn epic_legacy_preview_channel_and_filters() {
        let tmp = TempDir::new("epic-legacy");
        let pd = tmp.path().join("ProgramData");
        let stable = pd.join("Epic").join("EpicGamesLauncher").join("Data").join("Manifests");
        let preview = pd.join("Epic").join("EpicGamesLauncherPreview").join("Data").join("Manifests");
        let installed = tmp.path().join("installed");
        let shared_loc = installed.join("fortnite");
        let preview_loc = installed.join("previewonly");
        write_file(&shared_loc.join("Fortnite.exe"), "mz");
        write_file(&preview_loc.join("Preview.exe"), "mz");

        let shared = json!({
            "CatalogNamespace":"fn","CatalogItemId":"fortnite-001","AppName":"Fortnite",
            "DisplayName":"Fortnite","InstallLocation": shared_loc.to_string_lossy(),"LaunchExecutable":"Fortnite.exe"
        });
        let preview_only = json!({
            "CatalogNamespace":"ue","CatalogItemId":"previewonly-002","AppName":"PreviewOnly",
            "DisplayName":"PreviewOnly Game","InstallLocation": preview_loc.to_string_lossy(),"LaunchExecutable":"Preview.exe"
        });
        let removed = json!({
            "CatalogNamespace":"rm","CatalogItemId":"removed-003","AppName":"RemovedGame",
            "DisplayName":"Removed Game","InstallLocation":"C:/games/AlreadyRemoved","LaunchExecutable":"r.exe"
        });
        write_file(&stable.join("a.item"), &shared.to_string());
        write_file(&preview.join("a.item"), &shared.to_string());
        write_file(&preview.join("b.item"), &preview_only.to_string());
        write_file(&stable.join("c.item"), &removed.to_string());

        let games = scan_epic_from(None, Some(&pd));
        let ids: Vec<String> = games.iter().map(|g| jstr(g, "id")).collect();
        assert!(ids.contains(&"epic:previewonly-002".to_string()), "ids={:?}", ids);
        assert_eq!(ids.iter().filter(|id| *id == "epic:fortnite-001").count(), 1);
        assert!(!ids.contains(&"epic:removed-003".to_string()));
    }

    #[test]
    fn bnet_launch_command_and_names() {
        let tmp = TempDir::new("bnet");
        let fake = tmp.path().join("Battle.net.exe");
        write_file(&fake, "mz");
        let fake_s = fake.to_string_lossy().to_string();
        assert_eq!(
            build_bnet_launch_command("WTCG", Some(&fake_s)),
            format!("\"{}\" --exec=\"launch WTCG\"", fake_s)
        );
        assert_eq!(build_bnet_launch_command("WTCG", None), "battlenet://WTCG");
        assert_eq!(
            build_bnet_launch_command("WTCG", Some("C:\\nope\\Battle.net.exe")),
            "battlenet://WTCG"
        );
        assert_eq!(bnet_display_name("WTCG"), Some("炉石传说"));
        assert_eq!(bnet_display_name("wow"), Some("魔兽世界"));
        assert_eq!(bnet_display_name("unknown"), None);
        assert_eq!(resolve_bnet_code("hearthstone", "炉石传说").as_deref(), Some("WTCG"));
        assert_eq!(resolve_bnet_code("diablo iii", "Diablo III").as_deref(), Some("D3"));
        assert_eq!(resolve_bnet_code("some-key", "Hearthstone").as_deref(), Some("WTCG"));
        // 中文名命中 BNET_GAMES 时返回表内的小写代码（与原版 Object.entries(BNET_GAMES) 行为一致）
        assert_eq!(resolve_bnet_code("some-key", "炉石传说").as_deref(), Some("wtcg"));
        assert_eq!(resolve_bnet_code("some-key", "Other App"), None);
    }

    #[test]
    fn ubisoft_names_and_readme_keys() {
        assert_eq!(pretty_ubisoft_name("D:\\Ubisoft Game Launcher\\games\\Watch_Dogs\\"), "Watch Dogs");
        assert_eq!(pretty_ubisoft_name("D:/Games/Assassins__Creed"), "Assassins Creed");
        assert_eq!(pretty_ubisoft_name(""), "");
    }

    #[test]
    fn name_key_normalization() {
        assert_eq!(normalize_name_key("Wo Long- Fallen Dynasty"), "wolongfallendynasty");
        assert_eq!(normalize_name_key("WoLongFallenDynasty"), "wolongfallendynasty");
        assert_eq!(normalize_name_key("筑梦公馆"), "筑梦公馆");
        assert_eq!(normalize_name_key("Fictions.ProjectAibou"), "fictionsprojectaibou");
    }

    #[test]
    fn xbox_config_and_main_exe() {
        let tmp = TempDir::new("xbox");
        let game = tmp.path().join("Wo Long- Fallen Dynasty");
        write_file(
            &game.join("Content").join("MicrosoftGame.config"),
            r#"<?xml version="1.0"?>
<Game configVersion="1">
  <Identity Name="946B6A6E.WoLongFallenDynasty" Publisher="CN=Publisher" Version="1.0.0.0"/>
  <ExecutableList>
    <Executable Name="WoLong.exe" Id="Game"/>
  </ExecutableList>
  <ShellVisuals DefaultDisplayName="Wo Long: Fallen Dynasty"/>
</Game>"#,
        );
        write_file(&game.join("Content").join("WoLong.exe"), "main");
        write_file(&game.join("Content").join("UnityCrashHandler64.exe"), "crash");
        write_file(&game.join("Content").join("audio").join("sound.exe"), "snd");
        write_file(&game.join("Launcher.exe"), "l");

        let cfg = read_microsoft_game_config(&game).unwrap();
        assert_eq!(cfg.identity_name.as_deref(), Some("946B6A6E.WoLongFallenDynasty"));
        assert_eq!(cfg.display_name.as_deref(), Some("Wo Long: Fallen Dynasty"));
        assert_eq!(cfg.executable.as_deref(), Some("WoLong.exe"));

        let prefer = vec!["WoLong.exe".to_string(), "Wo Long- Fallen Dynasty".to_string()];
        let found = find_main_exe(&game, &prefer).unwrap();
        assert!(found.to_lowercase().ends_with("wolong.exe"), "found={}", found);

        // 无精确匹配时按名字子串；再不行取最大
        let found2 = find_main_exe(&game, &["WoLong".to_string()]).unwrap();
        assert!(found2.to_lowercase().ends_with("wolong.exe"));
        let found3 = find_main_exe(&game, &[]).unwrap();
        assert!(found3.to_lowercase().ends_with("wolong.exe"));
    }

    /// 真机诊断（手动运行）：cargo test real_machine_scan -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_machine_scan() {
        let settings = json!({
            "scanSteam": true, "scanEpic": true, "scanBattleNet": true,
            "scanUbisoft": true, "scanXbox": true, "scanXboxApps": true
        });
        let started = Instant::now();
        let games = scan_all(&settings);
        for g in &games {
            println!(
                "{} | {} | {} | exe={} | launch={}",
                jstr(g, "platform"),
                jstr(g, "id"),
                jstr(g, "name"),
                jstr(g, "executable"),
                jstr(g, "launchCommand")
            );
        }
        println!("total {} in {}ms", games.len(), started.elapsed().as_millis());
    }

    #[test]
    fn folder_scan_filters_junk() {
        let tmp = TempDir::new("folder");
        let root = tmp.path().join("MyGame");
        write_file(&root.join("MyGame.exe"), "game");
        write_file(&root.join("UnityCrashHandler64.exe"), "crash");
        write_file(&root.join("setup.exe"), "setup");
        write_file(&root.join("Levels").join("Extra.exe"), "exe in subdir");
        write_file(&root.join("Binaries").join("Win64").join("Skipped-Win64-Shipping.exe"), "win64 dir skipped");
        write_file(&root.join("Engine").join("Engine.exe"), "engine skipped dir");
        write_file(&root.join("redist").join("vc.exe"), "redist");

        let list = find_exes(&root.to_string_lossy());
        let names: Vec<String> = list.iter().map(|v| jstr(v, "name")).collect();
        assert!(names.contains(&"MyGame".to_string()), "names={:?}", names);
        assert!(names.contains(&"Extra".to_string()), "names={:?}", names);
        assert!(!names.iter().any(|n| n == "UnityCrashHandler64"), "names={:?}", names);
        assert!(!names.iter().any(|n| n == "setup"), "names={:?}", names);
        assert!(!names.iter().any(|n| n == "Engine"), "names={:?}", names);
        assert!(!names.iter().any(|n| n == "vc"), "names={:?}", names);
        // Win64 属于原版 SKIP_DIR（引擎目录），里面的 exe 不参与文件夹扫描
        assert!(!names.iter().any(|n| n == "Skipped-Win64-Shipping"), "names={:?}", names);
    }
}
