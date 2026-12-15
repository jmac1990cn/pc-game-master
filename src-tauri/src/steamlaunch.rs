//! Steam 启动项（LaunchOptions）双向同步（移植自原 src/steamlaunch.js）。
//!
//! Steam 的「启动选项」没有官方 API，只在本地存在这一处：
//!   `<SteamPath>\userdata\<账号>\config\localconfig.vdf`
//!     Software / Valve / Steam / apps / <appid> / LaunchOptions
//! （本机实测格式：appid 行 5 个 tab 缩进，块内键 6 个 tab，键与值之间 2 个 tab）
//!
//!   读 —— 刷新列表时把 Steam 侧的值带出来（games.rs 的 steamLaunchOptions / launchArgs 兜底）
//!   写 —— 保存时把管家填的参数写回；只动 LaunchOptions 这一行，其余字节原样保留，
//!        写入前先备份一份（.glbak），写坏了可手工恢复
//!
//! 语义注意：`%command%` 是 Steam 启动项里「游戏本体命令行」的占位符
//! （如 `gamemoderun %command% -dx11`）。管家是直接 spawn exe，`%command%` 无意义，
//! 所以读出来时只取它后面的参数、写回去时保留它前面的包装命令。
//!
//! 生效时机：Steam 运行中改这个文件，Steam 会用内存里的状态覆盖它，
//! 所以检测到 Steam 在跑时给出「重启 Steam 后生效」的明确提示。

#![allow(dead_code)]

use crate::log::log;
use crate::vdf::{block_at, escape_vdf, find_block, unescape_vdf, Block};
use regex::{Regex, RegexBuilder};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

const CMD: &str = "%command%";
const CACHE_TTL: Duration = Duration::from_secs(60);
const DEFAULT_INDENT: &str = "\t\t\t\t\t";

/* --------------------------------------------------- %command% 双向换算 */

/// Steam 启动项 → 管家用的启动参数。
/// 有 `%command%` 时只取它后面的部分（前面的 gamemoderun / mangohud 之类是 Steam 侧的包装命令）。
pub fn to_local_args(steam_value: &str) -> String {
    match steam_value.find(CMD) {
        Some(i) => steam_value[i + CMD.len()..].trim().to_string(),
        None => steam_value.trim().to_string(),
    }
}

/// 管家参数 → 写回 Steam 的值。
/// 原值带 `%command%` 时保留它前面的包装命令，只替换 `%command%` 后面的参数；
/// 不带 `%command%`（绝大多数情况）时直接就是参数本身——Steam 会把它拼到游戏命令行后面。
pub fn to_steam_value(current_steam_value: &str, args: &str) -> String {
    let val = args.trim();
    match current_steam_value.find(CMD) {
        None => val.to_string(),
        Some(i) => {
            let pre = &current_steam_value[..i];
            let mut out = String::with_capacity(pre.len() + CMD.len() + val.len() + 1);
            out.push_str(pre);
            out.push_str(CMD);
            if !val.is_empty() {
                out.push(' ');
                out.push_str(val);
            }
            out.trim().to_string()
        }
    }
}

/* ---------------------------------------------------------- 文本级读写 */

fn re_app_block() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // ⚠ appid 行与 `{` 之间是**换行**（5 个 tab + "appid" + \n + 5 个 tab + {），
    //    这里必须用 \s* 而不是 [ \t]* —— 用后者会一个都匹配不到
    RE.get_or_init(|| Regex::new(r#""(\d{2,8})"\s*\{"#).unwrap())
}

fn re_launch_option_value() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        RegexBuilder::new(r#""LaunchOptions"[ \t]*"((?:[^"\\]|\\.)*)""#)
            .case_insensitive(true)
            .build()
            .unwrap()
    })
}

fn re_launch_option_line() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        RegexBuilder::new(r#"(?im)^([ \t]*)"LaunchOptions"[ \t]*"(?:[^"\\]|\\.)*"[^\r\n]*"#)
            .build()
            .unwrap()
    })
}

fn re_leading_indent() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?m)^([ \t]+)""#).unwrap())
}

/// 取某个缩进（第一个带引号的行的前导空白），用于插入新行 / 新块
fn infer_indent(text: &str, fallback: Option<&str>) -> String {
    re_leading_indent()
        .captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .unwrap_or_else(|| fallback.unwrap_or(DEFAULT_INDENT).to_string())
}

/// 定位 Software/Valve/Steam/apps 块（返回相对原文的绝对区间）
pub fn locate_apps(text: &str) -> Option<Block> {
    let sw = find_block(text, "Software", 0)?;
    let va = find_block(&sw.text, "Valve", 0)?;
    let st = find_block(&va.text, "Steam", 0)?;
    let ap = find_block(&st.text, "apps", 0)?;
    let base = sw.start + va.start + st.start + ap.start;
    Some(Block {
        start: base,
        end: base + ap.text.len(),
        text: ap.text,
    })
}

/// 从 localconfig.vdf 全文解析出所有启动项（appid → LaunchOptions 原文，已去转义并 trim）。
/// 空值不进入结果；同一 appid 多次出现只取第一次。
pub fn read_from_text(text: &str) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    let Some(apps) = locate_apps(text) else {
        return map;
    };
    for m in re_app_block().captures_iter(&apps.text) {
        let (Some(whole), Some(appid)) = (m.get(0), m.get(1)) else {
            continue;
        };
        // 正则以 "\s*\{" 结尾，最后一个字节就是配对起点 '{'
        let Some(blk) = block_at(&apps.text, whole.end() - 1) else {
            continue;
        };
        let Some(v) = re_launch_option_value().captures(&blk.text) else {
            continue;
        };
        let Some(raw) = v.get(1) else { continue };
        let val = unescape_vdf(raw.as_str()).trim().to_string();
        if val.is_empty() {
            continue;
        }
        map.entry(appid.as_str().to_string()).or_insert(val);
    }
    map
}

/// 在 host 文本的 `pos`（对应 `raw = host[pos..]`）处插入一段内容，
/// 自动处理前后换行，避免插入后多出空行或把两行并到一行。
fn insert_with_newline(host: &str, pos: usize, raw: &str, body: &str) -> String {
    let lead = if raw.starts_with("\r\n") {
        2
    } else if raw.starts_with('\n') {
        1
    } else {
        0
    };
    let at = pos + lead;
    let mut out = String::with_capacity(host.len() + body.len() + 3);
    out.push_str(&host[..at]);
    if lead == 0 {
        out.push('\n');
    }
    out.push_str(body);
    out.push('\n');
    out.push_str(&host[at..]);
    out
}

/// 纯函数：在 apps 块文本里设置 / 清除某个 appid 的 LaunchOptions。
/// 只增删 / 替换这一行，块内其余内容逐字节保留。
/// `value` 为空 = 清除（删掉该行，与 Steam 清空启动项的行为一致）。
pub fn set_launch_option_in_text(apps_text: &str, appid: &str, value: &str) -> String {
    let key = appid.to_string();
    let val = value.trim();
    let line = if val.is_empty() {
        String::new()
    } else {
        format!("\"LaunchOptions\"\t\t\"{}\"", escape_vdf(val))
    };

    // 同 read_from_text：appid 与 '{' 之间隔着换行，只能 \s*
    let pattern = format!("\"{}\"\\s*\\{{", regex::escape(&key));
    let blk: Option<Block> = Regex::new(&pattern)
        .ok()
        .and_then(|re| re.find(apps_text))
        .and_then(|m| block_at(apps_text, m.end() - 1));

    if let Some(blk) = blk {
        if let Some(lm) = re_launch_option_line().captures(&blk.text) {
            let whole = lm.get(0).unwrap();
            let abs = blk.start + whole.start();
            if val.is_empty() {
                // 清空：整行删掉（含行尾换行）
                let mut end = abs + whole.len();
                let bytes = apps_text.as_bytes();
                if bytes.get(end) == Some(&b'\r') {
                    end += 1;
                }
                if bytes.get(end) == Some(&b'\n') {
                    end += 1;
                }
                let mut out = String::with_capacity(apps_text.len());
                out.push_str(&apps_text[..abs]);
                out.push_str(&apps_text[end..]);
                return out;
            }
            let indent = lm.get(1).map(|m| m.as_str()).unwrap_or("");
            let mut out = String::with_capacity(apps_text.len() + line.len());
            out.push_str(&apps_text[..abs]);
            out.push_str(indent);
            out.push_str(&line);
            out.push_str(&apps_text[abs + whole.len()..]);
            return out;
        }
        if val.is_empty() {
            return apps_text.to_string(); // 本来就没有 → 无需改动
        }
        // 插到块首（缩进沿用块内第一行）
        let parent = infer_indent(apps_text, None);
        let indent = infer_indent(&blk.text, Some(&format!("{}\t", parent)));
        return insert_with_newline(apps_text, blk.start, &blk.text, &format!("{}{}", indent, line));
    }

    if val.is_empty() {
        return apps_text.to_string(); // Steam 里没这个 appid 的记录，也没什么可清的
    }
    // 该 appid 在 Steam 本地没有任何配置（从未启动过）→ 在 apps 块首补一个 appid 块
    let indent = infer_indent(apps_text, None);
    let chunk = format!(
        "{indent}\"{key}\"\n{indent}{{\n{indent}\t{line}\n{indent}}}",
        indent = indent,
        key = key,
        line = line
    );
    insert_with_newline(apps_text, 0, apps_text, &chunk)
}

/* ------------------------------------------------------------ 文件系统 */

/// Steam 账号目录下的 localconfig.vdf 信息
#[derive(Debug, Clone)]
pub struct ConfigFile {
    pub account: String,
    pub file: PathBuf,
    pub mtime: SystemTime,
}

fn steam_path_now() -> Option<String> {
    let p = crate::registry::read_value("HKCU\\Software\\Valve\\Steam", "SteamPath")?;
    if Path::new(&p).exists() {
        Some(p)
    } else {
        None
    }
}

/// `None` = 走注册表；`Some(p)` = 测试注入（路径不存在时直接当作没装 Steam，**不**回退注册表）
fn resolve_steam_path(override_path: Option<&str>) -> Option<String> {
    match override_path {
        Some(p) => {
            if Path::new(p).exists() {
                Some(p.to_string())
            } else {
                None
            }
        }
        None => steam_path_now(),
    }
}

/// 当前登录的 Steam 账号（userdata 下的目录名就是它）
fn active_account() -> Option<String> {
    crate::registry::read_value("HKCU\\Software\\Valve\\Steam", "ActiveUser")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 指定 Steam 目录下的全部账号 localconfig.vdf：
/// 当前登录账号排最前，其余按修改时间从新到旧
pub fn config_files_at(steam_path: &Path, active_account: Option<&str>) -> Vec<ConfigFile> {
    let mut out: Vec<ConfigFile> = Vec::new();
    let Ok(entries) = std::fs::read_dir(steam_path.join("userdata")) else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let file = entry.path().join("config").join("localconfig.vdf");
        let Ok(meta) = std::fs::metadata(&file) else {
            continue;
        };
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        out.push(ConfigFile {
            account: name,
            file,
            mtime,
        });
    }
    let act = active_account.unwrap_or("");
    out.sort_by(|a, b| {
        let a_active = !act.is_empty() && a.account == act;
        let b_active = !act.is_empty() && b.account == act;
        b_active.cmp(&a_active).then_with(|| b.mtime.cmp(&a.mtime))
    });
    out
}

/// 全部账号的 localconfig.vdf（当前登录账号排最前，其余按修改时间从新到旧）
pub fn config_files() -> Vec<ConfigFile> {
    let Some(sp) = steam_path_now() else {
        return Vec::new();
    };
    config_files_at(Path::new(&sp), active_account().as_deref())
}

/// 从一组配置文件中读取全部启动项（多账号同名 appid 以排在前面的文件为准）
pub fn read_all_from_files(files: &[ConfigFile]) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    for f in files {
        let Ok(bytes) = std::fs::read(&f.file) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        if !text.contains("\"LaunchOptions\"") {
            continue; // 快速预检：整个文件都没有启动项
        }
        for (k, v) in read_from_text(&text) {
            map.entry(k).or_insert(v);
        }
    }
    map
}

fn read_all_uncached(steam_path_override: Option<&str>) -> HashMap<String, String> {
    let Some(sp) = resolve_steam_path(steam_path_override) else {
        return HashMap::new();
    };
    let files = config_files_at(Path::new(&sp), active_account().as_deref());
    read_all_from_files(&files)
}

type LaunchCache = Mutex<Option<(Instant, HashMap<String, String>)>>;

fn cache() -> &'static LaunchCache {
    static CACHE: OnceLock<LaunchCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// 读取所有游戏在 Steam 里设置的启动项（60 秒缓存；写回后自动失效）。
/// 返回 appid → LaunchOptions 原文（未设置的不会出现在结果里）。
pub fn read_all(force: bool) -> HashMap<String, String> {
    {
        let guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, data)) = guard.as_ref() {
            if !force && at.elapsed() < CACHE_TTL {
                return data.clone();
            }
        }
    }
    let map = read_all_uncached(None);
    *cache().lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), map.clone()));
    map
}

pub fn invalidate() {
    *cache().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Steam 客户端是否在运行（运行中写盘会被它内存里的状态覆盖 → 需要重启才生效）
fn is_steam_running_with(override_running: Option<bool>) -> bool {
    if let Some(b) = override_running {
        return b;
    }
    crate::platform::is_running("steam")
}

pub fn is_steam_running() -> bool {
    is_steam_running_with(None)
}

/* ------------------------------------------------------------ 写回 */

/// 写回结果（序列化后字段名与原版对象一致：ok / changed / steamRunning / file / backup / message）
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteResult {
    pub ok: bool,
    pub changed: bool,
    pub steam_running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
    pub message: String,
}

impl WriteResult {
    fn fail(steam_running: bool, message: impl Into<String>) -> Self {
        WriteResult {
            ok: false,
            changed: false,
            steam_running,
            file: None,
            backup: None,
            message: message.into(),
        }
    }
}

fn write_impl(
    appid: &str,
    value: &str,
    steam_path_override: Option<&str>,
    running_override: Option<bool>,
) -> WriteResult {
    let steam_running = is_steam_running_with(running_override);
    let val = value.trim();
    let Some(sp) = resolve_steam_path(steam_path_override) else {
        return WriteResult::fail(
            steam_running,
            "没找到 Steam 的 localconfig.vdf（未安装 Steam 或账号目录不可读），未同步到 Steam",
        );
    };
    let files = config_files_at(Path::new(&sp), active_account().as_deref());
    if files.is_empty() {
        return WriteResult::fail(
            steam_running,
            "没找到 Steam 的 localconfig.vdf（未安装 Steam 或账号目录不可读），未同步到 Steam",
        );
    }
    let target = &files[0];
    let file_str = target.file.to_string_lossy().to_string();
    let bytes = match std::fs::read(&target.file) {
        Ok(b) => b,
        Err(e) => return WriteResult::fail(steam_running, format!("读取 Steam 配置失败：{}", e)),
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let Some(apps) = locate_apps(&text) else {
        return WriteResult::fail(
            steam_running,
            "Steam 配置结构无法识别（未找到 apps 节点），未同步到 Steam",
        );
    };

    let cur = read_from_text(&text).get(appid).cloned().unwrap_or_default();
    let next = to_steam_value(&cur, val);
    let same_msg = if steam_running {
        "Steam 启动项已是该值（Steam 正在运行，重启后才读到新值）"
    } else {
        "Steam 启动项已是该值，无需改动"
    };
    let unchanged = || WriteResult {
        ok: true,
        changed: false,
        steam_running,
        file: Some(file_str.clone()),
        backup: None,
        message: same_msg.to_string(),
    };
    if next == cur {
        return unchanged();
    }

    let new_apps = set_launch_option_in_text(&apps.text, appid, &next);
    if new_apps == apps.text {
        return unchanged();
    }
    let mut new_text = String::with_capacity(text.len() + new_apps.len());
    new_text.push_str(&text[..apps.start]);
    new_text.push_str(&new_apps);
    new_text.push_str(&text[apps.end..]);

    let backup = format!("{}.glbak", file_str);
    // 先备份，再写
    if let Err(e) = std::fs::copy(&target.file, &backup).and_then(|_| std::fs::write(&target.file, new_text.as_bytes())) {
        return WriteResult {
            ok: false,
            changed: false,
            steam_running,
            file: Some(file_str),
            backup: None,
            message: format!("写入 Steam 配置失败：{}", e),
        };
    }
    invalidate();
    log(
        "steamlaunch",
        &format!(
            "启动项写入 appid={} 账号={} Steam运行中={} 值=\"{}\"{}",
            appid,
            target.account,
            steam_running,
            next,
            if cur.is_empty() {
                " 原值=(空)".to_string()
            } else {
                format!(" 原值=\"{}\"", cur)
            }
        ),
    );
    WriteResult {
        ok: true,
        changed: true,
        steam_running,
        file: Some(file_str),
        backup: Some(backup),
        message: if steam_running {
            "已写入 Steam 启动项，但 Steam 正在运行——重启 Steam 后生效".to_string()
        } else {
            "已同步到 Steam 启动项".to_string()
        },
    }
}

/// 把某个游戏的启动项写回 Steam（空字符串 = 清除 Steam 侧的启动项）。
pub fn write(appid: &str, value: &str) -> WriteResult {
    write_impl(appid, value, None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let p = std::env::temp_dir().join(format!("pcm-{}-{}-{}", tag, std::process::id(), nanos));
            std::fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
        fn path(&self) -> &Path {
            &self.0
        }
        fn str(&self) -> String {
            self.0.to_string_lossy().to_string()
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 真机格式夹具：appid 行 5 个 tab 缩进，块内键 6 个 tab，键与值之间 2 个 tab
    fn fixture_vdf() -> String {
        [
            r#""UserLocalConfigStore""#,
            "{",
            "\t\"Software\"",
            "\t{",
            "\t\t\"Valve\"",
            "\t\t{",
            "\t\t\t\"Steam\"",
            "\t\t\t{",
            "\t\t\t\t\"apps\"",
            "\t\t\t\t{",
            "\t\t\t\t\t\"570\"",
            "\t\t\t\t\t{",
            "\t\t\t\t\t\t\"LastPlayed\"\t\t\"1790815137\"",
            "\t\t\t\t\t\t\"Playtime\"\t\t\"875140\"",
            "\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-perfectworld\"",
            "\t\t\t\t\t}",
            "\t\t\t\t\t\"246420\"",
            "\t\t\t\t\t{",
            "\t\t\t\t\t\t\"Playtime\"\t\t\"528\"",
            "\t\t\t\t\t}",
            "\t\t\t\t}",
            "\t\t\t}",
            "\t\t}",
            "\t}",
            "}",
            "",
        ]
        .join("\n")
    }

    #[test]
    fn command_placeholder_conversion() {
        assert_eq!(to_local_args("gamemoderun %command% -dx11"), "-dx11");
        assert_eq!(to_local_args("-dx11"), "-dx11");
        assert_eq!(to_local_args("  -dx11  "), "-dx11");
        assert_eq!(to_local_args(""), "");
        assert_eq!(to_local_args("gamemoderun %command%"), "");

        assert_eq!(to_steam_value("gamemoderun %command% -dx11", "-dx12"), "gamemoderun %command% -dx12");
        assert_eq!(to_steam_value("", "-dx12"), "-dx12");
        // 清空参数时 %command% 包装命令不被误删
        assert_eq!(to_steam_value("mangohud %command% -old", ""), "mangohud %command%");
        assert_eq!(to_steam_value("", "  "), "");
    }

    #[test]
    fn read_from_text_handles_newline_blocks_escapes_and_case() {
        let text = [
            r#""root""#,
            "{",
            "\t\"software\"",
            "\t{",
            "\t\t\"VALVE\"",
            "\t\t{",
            "\t\t\t\"Steam\"",
            "\t\t\t{",
            "\t\t\t\t\"Apps\"",
            "\t\t\t\t{",
            "\t\t\t\t\t\"570\"",
            "\t\t\t\t\t{",
            "\t\t\t\t\t\t\"launchoptions\"\t\t\"-foo \\\"bar\\\" c:\\\\dir\"",
            "\t\t\t\t\t}",
            "\t\t\t\t\t\"730\"",
            "\t\t\t\t\t{",
            "\t\t\t\t\t\t\"LaunchOptions\"\t\t\"gamemoderun %command% -dx11\"",
            "\t\t\t\t\t}",
            "\t\t\t\t\t\"440\"",
            "\t\t\t\t\t{",
            "\t\t\t\t\t\t\"LaunchOptions\"\t\t\"\"",
            "\t\t\t\t\t}",
            "\t\t\t\t}",
            "\t\t\t}",
            "\t\t}",
            "\t}",
            "}",
        ]
        .join("\n");
        let got = read_from_text(&text);
        assert_eq!(got.get("570").map(String::as_str), Some("-foo \"bar\" c:\\dir"));
        assert_eq!(got.get("730").map(String::as_str), Some("gamemoderun %command% -dx11"));
        // 空值不进入结果
        assert!(!got.contains_key("440"));
        assert_eq!(to_local_args(got.get("730").unwrap()), "-dx11");
    }

    /// 把 apps 块内部文本包进完整的 Software/Valve/Steam/apps 层级，便于用 read_from_text 回读
    fn wrap_apps(apps_text: &str) -> String {
        format!(
            "\"root\"\n{{\n\t\"Software\"\n\t{{\n\t\t\"Valve\"\n\t\t{{\n\t\t\t\"Steam\"\n\t\t\t{{\n\t\t\t\t\"apps\"\n\t\t\t\t{{{}}}\n\t\t\t}}\n\t\t}}\n\t}}\n}}",
            apps_text
        )
    }

    #[test]
    fn set_launch_option_pure_cases() {
        // 1) 块内没有 LaunchOptions → 插到块首，缩进沿用块内第一行
        let apps = [
            "\n\t\t\t\t\t\"570\"",
            "\t\t\t\t\t{",
            "\t\t\t\t\t\t\"Playtime\"\t\t\"10\"",
            "\t\t\t\t\t}",
            "\t\t\t\t",
        ]
        .join("\n");
        let out = set_launch_option_in_text(&apps, "570", "-dx11");
        assert_eq!(
            out,
            [
                "\n\t\t\t\t\t\"570\"",
                "\t\t\t\t\t{",
                "\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-dx11\"",
                "\t\t\t\t\t\t\"Playtime\"\t\t\"10\"",
                "\t\t\t\t\t}",
                "\t\t\t\t",
            ]
            .join("\n")
        );
        // 其余内容逐字节保留，只多一行
        assert_eq!(out.split('\n').count(), apps.split('\n').count() + 1);

        // 2) 替换已有行（保留该行缩进，只换整行）
        let apps2 = [
            "\n\t\t\t\t\t\"570\"",
            "\t\t\t\t\t{",
            "\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-old\"",
            "\t\t\t\t\t\t\"Playtime\"\t\t\"10\"",
            "\t\t\t\t\t}",
            "\t\t\t\t",
        ]
        .join("\n");
        let out2 = set_launch_option_in_text(&apps2, "570", "-new -x");
        assert!(out2.contains("\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-new -x\"\n"));
        assert!(!out2.contains("-old"));
        assert!(out2.contains("\"Playtime\"\t\t\"10\""));
        assert_eq!(out2.matches("\"LaunchOptions\"").count(), 1);

        // 3) 清除 = 删掉整行（含行尾换行），同块其它键保留
        let out3 = set_launch_option_in_text(&apps2, "570", "");
        assert!(!out3.contains("LaunchOptions"));
        assert!(out3.contains("\t\t\t\t\t\t\"Playtime\"\t\t\"10\""));
        assert_eq!(out3.split('\n').count(), apps2.split('\n').count() - 1);

        // 4) 清除不存在的键 / 不存在的 appid → 原样返回
        assert_eq!(set_launch_option_in_text(&apps, "570", ""), apps);
        assert_eq!(set_launch_option_in_text(&apps, "999", ""), apps);

        // 5) apps 里没有该 appid → 在 apps 块首补一个块
        let out5 = set_launch_option_in_text(&apps, "246420", "-x");
        let expected_chunk = "\t\t\t\t\t\"246420\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-x\"\n\t\t\t\t\t}\n";
        assert!(out5.starts_with(&format!("\n{}", expected_chunk)), "out5={:?}", out5);
        assert!(out5.contains("\"570\""));
        // 补块后能再读出来
        let got = read_from_text(&wrap_apps(&out5));
        assert_eq!(got.get("246420").map(String::as_str), Some("-x"));

        // 6) 值里的反斜杠 / 引号被转义，读回后还原
        let out6 = set_launch_option_in_text(&apps, "570", "-a \"b\" c:\\d");
        assert!(out6.contains("\"LaunchOptions\"\t\t\"-a \\\"b\\\" c:\\\\d\""));
        assert_eq!(
            read_from_text(&wrap_apps(&out6)).get("570").map(String::as_str),
            Some("-a \"b\" c:\\d")
        );
    }

    #[test]
    fn launch_options_read_write_backup_chain() {
        let vdf = fixture_vdf();
        let root = TempDir::new("steam");
        let cfg_dir = root.path().join("userdata").join("86783296").join("config");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let cfg_file = cfg_dir.join("localconfig.vdf");
        std::fs::write(&cfg_file, &vdf).unwrap();
        let root_s = root.str();
        let cfg_s = cfg_file.to_string_lossy().to_string();
        let read = || std::fs::read_to_string(&cfg_file).unwrap();

        // 读：Steam 里已设置的启动项必须读得出来（appid 与 '{' 之间是换行）
        let got = read_all_uncached(Some(&root_s));
        assert_eq!(got.get("570").map(String::as_str), Some("-perfectworld"));
        assert!(!got.contains_key("246420"));
        assert_eq!(config_files_at(root.path(), Some("86783296")).len(), 1);

        // 写：给「本地没有该键」的 appid 块补一行
        let w1 = write_impl("246420", "-custom_script kr_trainer_bridge", Some(&root_s), Some(false));
        let after1 = read();
        assert!(w1.ok && w1.changed, "{}", w1.message);
        let idx = after1.find("\"246420\"").unwrap();
        let win = &after1[idx..(idx + 200).min(after1.len())];
        assert!(win.contains("\"LaunchOptions\"\t\t\"-custom_script kr_trainer_bridge\""));
        // 写回只新增一行，其余内容逐字节不变
        assert_eq!(after1.split('\n').count(), vdf.split('\n').count() + 1);
        assert!(after1.contains("\"LastPlayed\"\t\t\"1790815137\""));
        assert!(after1.contains("\"LaunchOptions\"\t\t\"-perfectworld\""));
        // 写回后立刻能读出新值
        assert_eq!(
            read_all_uncached(Some(&root_s)).get("246420").map(String::as_str),
            Some("-custom_script kr_trainer_bridge")
        );
        // 写入前先备份（.glbak 恰是写入前的原文）
        let bak = format!("{}.glbak", cfg_s);
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), vdf);

        // 幂等：同值再保存一次不该动文件
        let w2 = write_impl("246420", "-custom_script kr_trainer_bridge", Some(&root_s), Some(false));
        assert!(w2.ok && !w2.changed, "{}", w2.message);
        assert_eq!(read(), after1);
        assert_eq!(w2.message, "Steam 启动项已是该值，无需改动");

        // 改已有键 = 替换那一行，不新增键
        let w3 = write_impl("570", "-perfectworld -dx11", Some(&root_s), Some(false));
        let after3 = read();
        assert!(w3.changed);
        assert_eq!(after3.matches("\"LaunchOptions\"").count(), 2);
        assert!(after3.contains("\"LaunchOptions\"\t\t\"-perfectworld -dx11\""));

        // 清空 = 删掉该行，同块其它键保留
        let w4 = write_impl("570", "", Some(&root_s), Some(false));
        let after4 = read();
        assert!(w4.changed);
        assert!(!after4.contains("-perfectworld"));
        let idx4 = after4.find("\"570\"").unwrap();
        assert!(after4[idx4..(idx4 + 120).min(after4.len())].contains("\"Playtime\"\t\t\"875140\""));

        // %command% 语义：本地已有带包装命令的启动项，写回时保留包装
        std::fs::write(&cfg_file, &vdf).unwrap();
        let wc = write_impl("570", "-dx12", Some(&root_s), Some(false));
        assert!(wc.changed);
        assert!(read().contains("\"LaunchOptions\"\t\t\"-dx12\""), "无 %command% 时直接替换");

        // Steam 运行中：必须提示重启才生效
        let w5 = write_impl("246420", "-novid", Some(&root_s), Some(true));
        assert!(w5.ok && w5.changed && w5.steam_running, "{}", w5.message);
        assert!(w5.message.contains("重启 Steam"), "{}", w5.message);
        assert!(read().contains("\"LaunchOptions\"\t\t\"-novid\""));
        // 同值再写，运行中也有明确提示
        let w5b = write_impl("246420", "-novid", Some(&root_s), Some(true));
        assert!(w5b.ok && !w5b.changed && w5b.steam_running);
        assert!(w5b.message.contains("重启后才读到新值"), "{}", w5b.message);

        // 找不到 Steam 配置目录：返回可读原因，不抛错
        let missing = root.path().join("gl-steam-none");
        let w6 = write_impl("246420", "-dx11", Some(&missing.to_string_lossy()), Some(false));
        assert!(!w6.ok);
        assert!(w6.message.contains("localconfig.vdf"), "{}", w6.message);
        assert!(read_all_uncached(Some(&missing.to_string_lossy())).is_empty());

        // 序列化字段名与前端契约一致
        let j = serde_json::to_value(&w1).unwrap();
        assert_eq!(j["ok"], true);
        assert_eq!(j["changed"], true);
        assert_eq!(j["steamRunning"], false);
        assert!(j["file"].is_string());
        assert!(j["backup"].is_string());
        assert!(j["message"].is_string());
    }

    #[test]
    fn multi_account_prefers_active_user_then_newest() {
        let root = TempDir::new("steam-multi");
        let vdf = fixture_vdf();
        for (acc, id, val) in [("111", "12345", "-acc111"), ("222", "67890", "-acc222")] {
            let d = root.path().join("userdata").join(acc).join("config");
            std::fs::create_dir_all(&d).unwrap();
            let text = vdf.replacen("\"570\"", &format!("\"{}\"", id), 1).replacen("-perfectworld", val, 1);
            std::fs::write(d.join("localconfig.vdf"), text).unwrap();
        }
        // 当前登录账号 111 排最前
        let files = config_files_at(root.path(), Some("111"));
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].account, "111");
        // 多账号读出来的是当前登录账号的值（同名 appid 首个文件优先）
        let map = read_all_from_files(&files);
        assert_eq!(map.get("12345").map(String::as_str), Some("-acc111"));
        assert_eq!(map.get("67890").map(String::as_str), Some("-acc222"));

        // 同名 appid 在多个账号里值不同：以当前登录账号为准
        let root2 = TempDir::new("steam-multi-same");
        for (acc, val) in [("111", "-acc111"), ("333", "-acc333")] {
            let d = root2.path().join("userdata").join(acc).join("config");
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("localconfig.vdf"), vdf.replacen("-perfectworld", val, 1)).unwrap();
        }
        let files2 = config_files_at(root2.path(), Some("333"));
        assert_eq!(files2[0].account, "333");
        assert_eq!(
            read_all_from_files(&files2).get("570").map(String::as_str),
            Some("-acc333")
        );
        let files3 = config_files_at(root2.path(), Some("111"));
        assert_eq!(files3[0].account, "111");
        assert_eq!(
            read_all_from_files(&files3).get("570").map(String::as_str),
            Some("-acc111")
        );

        // 没有 ActiveUser 时回退按修改时间从新到旧
        let files_newest = config_files_at(root.path(), None);
        assert_eq!(files_newest.len(), 2);
        assert!(files_newest[0].mtime >= files_newest[1].mtime);
    }

    #[test]
    #[ignore = "真机诊断：读取本机 Steam localconfig.vdf 的 LaunchOptions（只读不写）"]
    fn real_machine_steam_launch() {
        let files = config_files();
        println!("Steam localconfig 文件数: {}", files.len());
        for f in &files {
            println!("  account={} file={}", f.account, f.file.display());
        }
        let map = read_all_uncached(None);
        println!("LaunchOptions 记录数: {}", map.len());
        let mut items: Vec<(&String, &String)> = map.iter().collect();
        items.sort_by_key(|(k, _)| k.parse::<u64>().unwrap_or(0));
        for (k, v) in items.iter().take(15) {
            println!("  appid={} LaunchOptions={:?} -> toLocalArgs={:?}", k, v, to_local_args(v));
        }
    }
}
