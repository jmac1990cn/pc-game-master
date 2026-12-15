//! 启动器（移植自原 launcher.js）：根据平台启动游戏，并按配置联动启动修改器。
//!   - Epic / 育碧：走平台官方 URI（com.epicgames.launcher://、uplay://），由客户端完成登录 / DRM 校验后拉起游戏
//!   - 战网：走官方命令行 `"Battle.net.exe" --exec="launch <代码>"`（Playnite 同款），无客户端时才退回 battlenet:// 协议
//!   - 其余平台：有 executable 直接 spawn exe（工作目录设为 exe 所在目录），否则用 launchCommand 兜底
//!   - trainer：可先于游戏或晚于游戏启动，支持延迟毫秒
//!
//! 两件事必须守住（都是原版真机踩出来的）：
//!   1. **启动结果必须等真实结果**：直接 spawn 失败要如实返回，不能当成成功；
//!   2. **需要管理员权限的程序必须提权启动**：清单里写 requireAdministrator 的 exe
//!      （风灵月影等修改器基本都是）直接 CreateProcess 会得到 ERROR_ELEVATION_REQUIRED（EACCES），
//!      得走 ShellExecute（cmd `start`）让 Windows 弹 UAC。
//!
//! 与原版的差异：
//!   - URI 启动首选进程内 `ShellExecuteW("open")`（等价 Electron 的 shell.openExternal），
//!     失败才回退 `cmd /d /c start "" "uri"`，全程不依赖 Node/Electron；
//!   - 关闭修改器不再起 PowerShell + WMI + taskkill，改为 Toolhelp 快照 + 原生 UTF-16 路径匹配 +
//!     `TerminateProcess`，中文名/中文路径零失真且没有子进程。

use crate::games::vstr;
use crate::log::log;
use regex::Regex;
use serde_json::Value;
use std::path::Path;
use std::sync::OnceLock;

/* ----------------------------- 纯函数：参数与命令组装 ----------------------------- */

fn re_uri() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^[a-z][a-z0-9+.-]*://").unwrap())
}

pub fn is_uri(s: &str) -> bool {
    re_uri().is_match(s)
}

fn re_arg() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#""([^"]*)"|'([^']*)'|(\S+)"#).unwrap())
}

/// 解析启动参数串：按空白拆分，但保留双引号内的内容。
///   -novid -windowed "D:\My Dir\x"  →  ['-novid', '-windowed', 'D:\My Dir\x']
pub fn parse_args(s: &str) -> Vec<String> {
    if s.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    for c in re_arg().captures_iter(s) {
        let v = c
            .get(1)
            .or_else(|| c.get(2))
            .or_else(|| c.get(3))
            .map(|m| m.as_str())
            .unwrap_or("");
        if !v.is_empty() {
            out.push(v.to_string());
        }
    }
    out
}

/// 把参数拼成命令行片段（用于 shell 方式启动）
pub fn args_to_shell_string(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if a.chars().any(|c| c.is_whitespace() || c == '"') {
                format!("\"{}\"", a.replace('"', "\\\""))
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn re_quoted_flag() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)^(--[a-z][a-z0-9-]*)\s*=\s*"([^"]*)"\s*(.*)$"#).unwrap())
}

/// 平台启动命令的参数切分：优先识别 --flag="..." 形式（如战网 --exec="launch wtcg"），
/// 去掉内层引号后作为「一个」argv 传给 spawn；其余情况回退到 parse_args。
pub fn split_quoted_args(rest: &str) -> Vec<String> {
    let trimmed = rest.trim();
    if let Some(c) = re_quoted_flag().captures(trimmed) {
        let flag = c.get(1).map(|m| m.as_str()).unwrap_or("");
        let val = c.get(2).map(|m| m.as_str()).unwrap_or("");
        let tail = c.get(3).map(|m| m.as_str()).unwrap_or("");
        let mut out = vec![format!("{}={}", flag, val)];
        out.extend(parse_args(tail));
        return out;
    }
    parse_args(rest)
}

fn re_quoted_cmd() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"^"([^"]+)"\s+(.+)$"#).unwrap())
}

/// `"exe" rest` → (exe, rest)
fn split_quoted_command(cmd: &str) -> Option<(String, String)> {
    let c = re_quoted_cmd().captures(cmd)?;
    Some((c.get(1)?.as_str().to_string(), c.get(2)?.as_str().to_string()))
}

/// URI 启动的 spawn 参数（导出便于单测）：cmd.exe /d /c start "" "scheme://..."
///
/// 标题占位必须写成字面量 `""`，不能是空字符串；URI 用引号包住防止 & 被 cmd 截断。
pub fn build_uri_spawn_args(target: &str) -> Vec<String> {
    vec![
        "/d".to_string(),
        "/c".to_string(),
        "start".to_string(),
        "\"\"".to_string(),
        format!("\"{}\"", target),
    ]
}

/// 提权启动的 spawn 参数（导出便于单测）：cmd.exe /d /c start "" [/d "cwd"] "exe" [args]
///
/// 走 `start`（ShellExecute）Windows 才会按清单声明弹出 UAC；标题占位同样是字面量 `""`。
pub fn build_elevated_spawn_args(target: &str, cwd: Option<&str>, extra_args: &[String]) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "/d".to_string(),
        "/c".to_string(),
        "start".to_string(),
        "\"\"".to_string(),
    ];
    if let Some(c) = cwd {
        if !c.is_empty() {
            args.push("/d".to_string());
            args.push(format!("\"{}\"", c));
        }
    }
    args.push(format!("\"{}\"", target));
    let tail = args_to_shell_string(extra_args);
    if !tail.is_empty() {
        args.push(tail);
    }
    args
}

/// 预检：这个 exe 的清单里是否写着 requireAdministrator（必须提权）。
///
/// 清单在 PE 的 .rsrc 段里，可能贴在文件开头，也可能贴在**结尾**
/// （实测风灵月影的 trainer：requireAdministrator 在文件的 99.8% 处），
/// 所以小文件（≤16MB）整个读，大文件只读头尾各 1MB。
pub fn requires_elevation(exe_path: &str) -> bool {
    const FULL_LIMIT: u64 = 16 * 1024 * 1024;
    const CHUNK: usize = 1024 * 1024;
    let needle: &[u8] = b"requireAdministrator";
    let contains = |buf: &[u8]| buf.windows(needle.len()).any(|w| w == needle);

    let meta = match std::fs::metadata(exe_path) {
        Ok(m) => m,
        Err(_) => return false,
    };
    if !meta.is_file() || meta.len() == 0 {
        return false;
    }
    if meta.len() <= FULL_LIMIT {
        return match std::fs::read(exe_path) {
            Ok(bytes) => contains(&bytes),
            Err(_) => false,
        };
    }
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(exe_path) else {
        return false;
    };
    let mut head = vec![0u8; CHUNK];
    if f.read_exact(&mut head).is_err() {
        return false;
    }
    if contains(&head) {
        return true;
    }
    if f.seek(SeekFrom::Start(meta.len() - CHUNK as u64)).is_err() {
        return false;
    }
    let mut tail = vec![0u8; CHUNK];
    if f.read_exact(&mut tail).is_err() {
        return false;
    }
    contains(&tail)
}

/* ----------------------------- 进程启动 ----------------------------- */

#[derive(Debug, Clone, Default)]
pub struct StartResult {
    pub ok: bool,
    pub elevated: bool,
    pub code: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct LaunchChoice {
    pub target: Option<String>,
    pub cwd: Option<String>,
    pub shell: bool,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct LaunchResult {
    pub ok: bool,
    pub message: String,
    pub elevated: bool,
}

fn error_code(e: &std::io::Error) -> String {
    if let Some(raw) = e.raw_os_error() {
        // 740 ERROR_ELEVATION_REQUIRED / 1314 ERROR_PRIVILEGE_NOT_HELD
        if raw == 740 || raw == 1314 {
            return "EACCES".to_string();
        }
    }
    match e.kind() {
        std::io::ErrorKind::NotFound => "ENOENT".to_string(),
        std::io::ErrorKind::PermissionDenied => "EACCES".to_string(),
        _ => "UNKNOWN".to_string(),
    }
}

#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 用系统 shell 打开 URI（进程内 ShellExecuteW("open")，等价 Electron shell.openExternal）
#[cfg(windows)]
fn shell_open_uri(target: &str) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let op: Vec<u16> = "open\0".encode_utf16().collect();
    let file: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    (r as isize) > 32
}

/// 以 windowsVerbatimArguments 语义启动 cmd.exe（参数原样拼接，不做引号转义）
#[cfg(windows)]
fn spawn_cmd_verbatim(args: &[String], cwd: Option<&str>) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut c = Command::new("cmd.exe");
    for a in args {
        c.raw_arg(a);
    }
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    c.spawn()
}

/// 启动一个进程（分离运行、不继承标准流）。返回 Ok(None) 表示已交由系统 shell 打开（URI）。
#[cfg(windows)]
fn spawn_direct(target: &str, args: &[String], cwd: Option<&str>, shell: bool) -> std::io::Result<Option<std::process::Child>> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    // UWP / Store 游戏：shell:AppsFolder\<包族名>!<AppId>，交给 explorer 打开
    if target.to_lowercase().starts_with("shell:") {
        let mut c = Command::new("explorer.exe");
        c.arg(target);
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        c.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
        return c.spawn().map(Some);
    }

    // URI：首选系统 ShellExecute，由系统按注册的协议处理器唤起客户端，完全不经过 cmd；
    // 兜底 cmd /d /c start "" "uri"
    if is_uri(target) {
        if shell_open_uri(target) {
            return Ok(None);
        }
        let u = build_uri_spawn_args(target);
        return spawn_cmd_verbatim(&u, None).map(Some);
    }

    // 普通命令行字符串：把参数拼在后面一起交给 cmd
    if shell {
        let line = if args.is_empty() {
            target.to_string()
        } else {
            format!("{} {}", target, args_to_shell_string(args))
        };
        let mut c = Command::new("cmd.exe");
        c.arg("/d").arg("/s").arg("/c");
        c.raw_arg(format!("\"{}\"", line));
        if let Some(d) = cwd {
            c.current_dir(d);
        }
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        c.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
        return c.spawn().map(Some);
    }

    let mut c = Command::new(target);
    c.args(args);
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    c.spawn().map(Some)
}

#[cfg(not(windows))]
fn spawn_direct(target: &str, args: &[String], cwd: Option<&str>, _shell: bool) -> std::io::Result<Option<std::process::Child>> {
    use std::process::{Command, Stdio};
    let mut c = Command::new(target);
    c.args(args);
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c.spawn().map(Some)
}

#[cfg(not(windows))]
fn spawn_cmd_verbatim(_args: &[String], _cwd: Option<&str>) -> std::io::Result<std::process::Child> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "only supported on Windows"))
}

/// 启动一个进程并拿到最终结果：永不 panic、错误全部转成 StartResult
fn try_spawn(target: &str, cwd: Option<&str>, shell: bool, args: &[String]) -> StartResult {
    match spawn_direct(target, args, cwd, shell) {
        Ok(None) => StartResult { ok: true, elevated: false, code: None, message: "已交由系统打开".to_string() },
        Ok(Some(_child)) => StartResult { ok: true, elevated: false, code: None, message: "已启动".to_string() },
        Err(e) => StartResult {
            ok: false,
            elevated: false,
            code: Some(error_code(&e)),
            message: e.to_string(),
        },
    }
}

/// 以「请求提权」的方式启动（会弹 UAC；用户在 UAC 上点「否」则不会启动）
fn spawn_elevated(target: &str, cwd: Option<&str>, extra_args: &[String]) -> StartResult {
    let args = build_elevated_spawn_args(target, cwd, extra_args);
    match spawn_cmd_verbatim(&args, None) {
        Ok(_) => StartResult { ok: true, elevated: true, code: None, message: String::new() },
        Err(e) => StartResult { ok: false, elevated: false, code: None, message: e.to_string() },
    }
}

/// 这些错误码意味着「系统不让普通权限启动它」→ 值得改用提权方式再试一次
const ELEVATION_CODES: [&str; 3] = ["EACCES", "EPERM", "UNKNOWN"];

/// 启动进程（带错误兜底与可选的提权回退）。
/// allow_elevate=true 时：目标清单要求管理员权限（或启动被系统拒绝）会自动改走提权启动（弹 UAC）。
pub fn start_process_safe(target: &str, cwd: Option<&str>, shell: bool, args: &[String], allow_elevate: bool) -> StartResult {
    // 预检命中：不去做那次注定失败的 spawn，直接提权（UAC 弹窗来得更快、提示更准）
    if allow_elevate && requires_elevation(target) {
        let e = spawn_elevated(target, cwd, args);
        return if e.ok {
            StartResult {
                ok: true,
                elevated: true,
                code: None,
                message: "该程序需要管理员权限，已改以管理员身份启动（若系统弹出 UAC 确认，请点「是」）".to_string(),
            }
        } else {
            StartResult { ok: false, elevated: false, code: None, message: format!("提权启动失败：{}", e.message) }
        };
    }

    let r = try_spawn(target, cwd, shell, args);
    if r.ok {
        return r;
    }

    // 运行时兜底：清单预检没覆盖到（大小写/加壳/杀软拦截）也能救回来
    let code = r.code.clone();
    if allow_elevate && code.as_deref().map(|c| ELEVATION_CODES.contains(&c)).unwrap_or(false) {
        let e = spawn_elevated(target, cwd, args);
        return if e.ok {
            StartResult {
                ok: true,
                elevated: true,
                code,
                message: "直接被系统拒绝（需要管理员权限），已改以管理员身份启动（若系统弹出 UAC 确认，请点「是」）".to_string(),
            }
        } else {
            StartResult {
                ok: false,
                elevated: false,
                code,
                message: format!("提权启动失败：{}", e.message),
            }
        };
    }

    r
}

/* ----------------------------- 启动决策 ----------------------------- */

/// 依赖平台客户端登录/DRM 的游戏平台（Playnite 同款启动方式）。
pub const PLATFORM_CLIENT_GAMES: [&str; 3] = ["epic", "battlenet", "ubisoft"];

/// 纯函数：决定「启动什么、用什么方式」。
///
/// 有 exe → 直接 spawn exe；平台客户端的拉起与会话就绪等待由 platform::ensure_running 负责。
/// Epic / 战网 / 育碧一律走平台官方 URI 或官方命令行，由客户端完成校验后拉起游戏。
pub fn choose_launch(game: &Value, override_args: Option<&str>) -> LaunchChoice {
    let raw_args = override_args
        .map(|s| s.to_string())
        .unwrap_or_else(|| vstr(game, "launchArgs"));
    let args = parse_args(&raw_args);
    let exe = vstr(game, "executable");
    let has_exe = !exe.is_empty() && Path::new(&exe).exists();
    let launch_cmd = vstr(game, "launchCommand");
    let is_platform_cmd = !launch_cmd.is_empty();
    let is_shell = launch_cmd.to_lowercase().starts_with("shell:");
    let platform = vstr(game, "platform").to_lowercase();

    // 1) Epic / 战网 / 育碧：一律走平台官方 URI / 官方命令行（Playnite 同款做法）
    if is_platform_cmd && PLATFORM_CLIENT_GAMES.contains(&platform.as_str()) {
        // 形如 "C:\Program Files (x86)\Battle.net\Battle.net.exe" --exec="launch WTCG"
        if let Some((qexe, rest)) = split_quoted_command(&launch_cmd) {
            if Path::new(&qexe).exists() {
                return LaunchChoice {
                    cwd: parent_dir(&qexe),
                    target: Some(qexe),
                    shell: false,
                    args: split_quoted_args(&rest),
                };
            }
        }
        return LaunchChoice {
            target: Some(launch_cmd),
            cwd: None,
            shell: true,
            args: Vec::new(),
        };
    }
    // 2) Xbox 等 UWP：无传统 exe，走 AUMID（shell:AppsFolder\...）交给 explorer
    if !has_exe && is_shell {
        return LaunchChoice {
            target: Some(launch_cmd),
            cwd: None,
            shell: true,
            args: Vec::new(),
        };
    }
    // 3) 其余平台（Steam / 手动 / 模拟器 / GOG…）：有 exe 直接 spawn exe，参数挂在顶层
    if has_exe {
        return LaunchChoice {
            cwd: parent_dir(&exe),
            target: Some(exe),
            shell: false,
            args,
        };
    }
    if is_platform_cmd {
        if let Some((qexe, rest)) = split_quoted_command(&launch_cmd) {
            if Path::new(&qexe).exists() {
                return LaunchChoice {
                    cwd: parent_dir(&qexe),
                    target: Some(qexe),
                    shell: false,
                    args: split_quoted_args(&rest),
                };
            }
        }
        return LaunchChoice {
            target: Some(launch_cmd),
            cwd: None,
            shell: true,
            args,
        };
    }
    LaunchChoice::default()
}

fn parent_dir(path: &str) -> Option<String> {
    let p = Path::new(path).parent()?;
    if p.as_os_str().is_empty() {
        None
    } else {
        Some(p.to_string_lossy().to_string())
    }
}

/* ----------------------------- 启动游戏（+ 修改器联动） ----------------------------- */

fn launch_main(game: &Value, override_args: Option<&str>, name: &str) -> LaunchResult {
    let choice = choose_launch(game, override_args);
    let Some(target) = choice.target.clone() else {
        return LaunchResult {
            ok: false,
            message: format!("无法启动《{}》：未找到可执行文件且无可用的平台启动命令。", name),
            elevated: false,
        };
    };
    let r = start_process_safe(&target, choice.cwd.as_deref(), choice.shell, &choice.args, true);
    if !r.ok {
        return LaunchResult {
            ok: false,
            message: format!("启动《{}》失败：{}", name, r.message),
            elevated: false,
        };
    }
    let tip = if choice.args.is_empty() {
        String::new()
    } else {
        format!("（参数：{}）", choice.args.join(" "))
    };
    LaunchResult { ok: true, message: format!("已启动《{}》{}", name, tip), elevated: r.elevated }
}

fn launch_trainer(trainer: Option<&str>) -> LaunchResult {
    let Some(trainer) = trainer else {
        return LaunchResult { ok: true, message: "（无修改器）".to_string(), elevated: false };
    };
    if !Path::new(trainer).exists() {
        return LaunchResult { ok: false, message: format!("修改器不存在：{}", trainer), elevated: false };
    }
    let r = start_process_safe(trainer, parent_dir(trainer).as_deref(), false, &[], true);
    if r.ok {
        LaunchResult {
            ok: true,
            message: if r.elevated { "已以管理员身份启动修改器".to_string() } else { "已启动修改器".to_string() },
            elevated: r.elevated,
        }
    } else {
        LaunchResult { ok: false, message: r.message, elevated: false }
    }
}

fn trainer_of(game: &Value) -> Option<String> {
    let t = vstr(game, "trainer");
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

fn trainer_delay_ms(game: &Value) -> u64 {
    let n = match game.get("trainerDelay") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    };
    if n.is_finite() && n > 0.0 {
        n.round() as u64
    } else {
        0
    }
}

/// 启动游戏（+ 按配置联动修改器）。
/// launchOrder = "game-first"（默认）或 "trainer-first"；trainerDelay 为毫秒。
pub fn launch_game(game: &Value, override_args: Option<&str>) -> LaunchResult {
    let name = vstr(game, "name");
    let trainer = trainer_of(game);
    let order = {
        let o = vstr(game, "launchOrder");
        if o.is_empty() { "game-first".to_string() } else { o }
    };
    let delay = trainer_delay_ms(game);

    if trainer.is_none() {
        return launch_main(game, override_args, &name);
    }

    if order == "trainer-first" {
        let t = launch_trainer(trainer.as_deref());
        if !t.ok {
            return t;
        }
        let game_owned = game.clone();
        let override_owned = override_args.map(|s| s.to_string());
        let name_owned = name.clone();
        let wait = if delay > 0 { delay } else { 500 };
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(wait));
            let r = launch_main(&game_owned, override_owned.as_deref(), &name_owned);
            log(
                "launch",
                &format!("延迟启动游戏《{}》 结果={} {}", name_owned, if r.ok { "ok" } else { "fail" }, r.message),
            );
        });
        let tip = if t.elevated { "（以管理员身份，若弹出 UAC 请点「是」）" } else { "" };
        return LaunchResult {
            ok: true,
            elevated: t.elevated,
            message: format!("已先启动修改器{}，稍后启动《{}》", tip, name),
        };
    }

    let g = launch_main(game, override_args, &name);
    if !g.ok {
        return g;
    }
    if delay > 0 {
        let trainer_owned = trainer.clone();
        let name_owned = name.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(delay));
            let r = launch_trainer(trainer_owned.as_deref());
            log(
                "launch",
                &format!("延迟启动修改器《{}》 结果={} {}", name_owned, if r.ok { "ok" } else { "fail" }, r.message),
            );
        });
        return LaunchResult {
            ok: true,
            elevated: g.elevated,
            message: format!("已启动《{}》，{} 秒后联动启动修改器", name, (delay as f64 / 1000.0).round() as i64),
        };
    }
    let t = launch_trainer(trainer.as_deref());
    if !t.ok {
        // 游戏已经在跑了，修改器失败只提示、不当作启动失败
        return LaunchResult {
            ok: true,
            elevated: false,
            message: format!("{}；{}", g.message, t.message),
        };
    }
    let tip = if t.elevated {
        "，修改器已以管理员身份启动（若弹出 UAC 请点「是」）"
    } else {
        "，并联动启动修改器"
    };
    LaunchResult { ok: true, elevated: t.elevated, message: format!("{}{}", g.message, tip) }
}

/* ----------------------------- 修改器随游戏一起关闭 ----------------------------- */

/// 进程清单条目（字段名与原版 WMI JSON 对齐，便于测试对照）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    pub name: String,
    pub executable_path: String,
}

fn win_basename(p: &str) -> String {
    p.rsplit(['\\', '/']).next().unwrap_or(p).to_string()
}

fn win_dirname(p: &str) -> String {
    match p.rfind(['\\', '/']) {
        Some(0) => p[..1].to_string(),
        Some(i) => p[..i].to_string(),
        None => String::new(),
    }
}

/// 在进程清单里挑出「属于该修改器」的进程（纯函数，便于单测）。
/// 匹配规则（全部大小写不敏感）：
///   - ExecutablePath 完全等于 trainerPath；或
///   - Name 等于 trainerPath 的 basename 且 所在目录 等于 trainerPath 的目录
/// 第二条避免误杀别的游戏里同名但不同目录的修改器。
pub fn match_trainer_processes(procs: &[ProcInfo], trainer_path: &str) -> Vec<ProcInfo> {
    let name = win_basename(trainer_path).to_lowercase();
    let target = trainer_path.to_lowercase();
    let dir = win_dirname(trainer_path).to_lowercase();
    procs
        .iter()
        .filter(|p| {
            if p.pid == 0 {
                return false;
            }
            let pe = p.executable_path.to_lowercase();
            let pn = p.name.to_lowercase();
            let pdir = if pe.is_empty() { String::new() } else { win_dirname(&pe).to_lowercase() };
            pe == target || (pn == name && pdir == dir)
        })
        .cloned()
        .collect()
}

fn snapshot_procs() -> Vec<ProcInfo> {
    crate::procs::list_processes(true)
        .into_iter()
        .map(|e| ProcInfo { pid: e.pid, name: e.name, executable_path: e.exe_path.unwrap_or_default() })
        .collect()
}

#[cfg(windows)]
fn kill_pid(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if h.is_null() {
            return false;
        }
        let ok = TerminateProcess(h, 1) != 0;
        CloseHandle(h);
        ok
    }
}

#[cfg(not(windows))]
fn kill_pid(_pid: u32) -> bool {
    false
}

/// 请求关闭某个修改器（游戏结束时调用）。
/// fire-and-forget：路径无效返回 false；否则扫描进程、按规则精确匹配并终止，返回 true。
/// 注：下一个模块 playtime（游玩会话）会在游戏退出时调用它。
#[allow(dead_code)]
pub fn terminate_trainer(trainer_path: &str) -> bool {
    if trainer_path.is_empty() {
        return false;
    }
    if !Path::new(trainer_path).exists() {
        log("trainer", &format!("联动修改器路径不存在，跳过关闭：{}", trainer_path));
        return false;
    }
    log("trainer", &format!("游戏结束，关闭联动修改器：{}", trainer_path));
    let procs = snapshot_procs();
    let matched = match_trainer_processes(&procs, trainer_path);
    if matched.is_empty() {
        log("trainer", &format!("未找到匹配的修改器进程（{}）", trainer_path));
        return true;
    }
    let mut killed = 0usize;
    for p in &matched {
        if kill_pid(p.pid) {
            killed += 1;
        }
    }
    log(
        "trainer",
        &format!("已请求关闭 {} 个修改器进程（{}；成功 {} 个）", matched.len(), trainer_path, killed),
    );
    true
}

/* ----------------------------- 单元测试（移植原版冒烟测试断言） ----------------------------- */

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let p = std::env::temp_dir().join(format!("pcm-{}-{}-{}", tag, std::process::id(), nanos));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn self_exe() -> String {
        std::env::current_exe().unwrap().to_string_lossy().to_string()
    }

    #[test]
    fn uri_detection() {
        assert!(is_uri("com.epicgames.launcher://apps/a%3Ab%3Ac?action=launch&silent=true"));
        assert!(is_uri("uplay://launch/274/0"));
        assert!(is_uri("battlenet://WTCG"));
        assert!(!is_uri("C:\\Games\\a.exe"));
        assert!(!is_uri("shell:AppsFolder\\XboxApp!Game"));
        assert!(!is_uri("steam.exe"));
    }

    #[test]
    fn parse_args_keeps_quoted_content() {
        assert_eq!(
            parse_args("-novid -windowed \"D:\\My Dir\\x\""),
            vec!["-novid", "-windowed", "D:\\My Dir\\x"]
        );
        assert_eq!(
            parse_args("--no-gui \"%RPCS3_GAMEID%:BCAS20097\""),
            vec!["--no-gui", "%RPCS3_GAMEID%:BCAS20097"]
        );
        assert_eq!(parse_args(""), Vec::<String>::new());
        assert_eq!(parse_args("-a '' -b"), vec!["-a", "-b"]);
    }

    #[test]
    fn shell_string_and_quoted_args() {
        assert_eq!(
            args_to_shell_string(&["--no-gui".into(), "BLUS30443".into()]),
            "--no-gui BLUS30443"
        );
        assert_eq!(
            args_to_shell_string(&["D:\\a b\\x".into(), "q\"x".into()]),
            "\"D:\\a b\\x\" \"q\\\"x\""
        );
        assert_eq!(
            split_quoted_args("--exec=\"launch WTCG\""),
            vec!["--exec=launch WTCG"]
        );
        assert_eq!(
            split_quoted_args("--exec=\"launch WTCG\" --foo \"bar baz\""),
            vec!["--exec=launch WTCG", "--foo", "bar baz"]
        );
        assert_eq!(split_quoted_args("-x 1"), vec!["-x", "1"]);
    }

    #[test]
    fn choose_launch_for_each_platform() {
        let exe = self_exe();
        let cwd = Path::new(&exe).parent().map(|p| p.to_string_lossy().to_string());

        // 战网：官方命令行拆成 exe + 单个 argv 直接 spawn
        let bnet_game = json!({
            "name": "战网游戏", "platform": "battlenet",
            "executable": exe,
            "launchCommand": format!("\"{}\" --exec=\"launch WTCG\"", exe),
        });
        let bnet = choose_launch(&bnet_game, None);
        assert_eq!(bnet.target.as_deref(), Some(exe.as_str()));
        assert_eq!(bnet.args, vec!["--exec=launch WTCG"]);
        assert_eq!(bnet.cwd, cwd);
        assert!(!bnet.shell);

        // Epic / 育碧：走官方 URI（即使扫描到了 exe）
        let epic_cmd = "com.epicgames.launcher://apps/a%3Ab%3Ac?action=launch&silent=true";
        let epic_game = json!({
            "name": "Epic 游戏", "platform": "epic",
            "executable": exe, "launchCommand": epic_cmd,
        });
        let epic = choose_launch(&epic_game, None);
        assert_eq!(epic.target.as_deref(), Some(epic_cmd));
        assert!(epic.shell);

        let ubi_game = json!({
            "name": "育碧游戏", "platform": "ubisoft",
            "executable": exe, "launchCommand": "uplay://launch/274/0",
        });
        let ubi = choose_launch(&ubi_game, None);
        assert_eq!(ubi.target.as_deref(), Some("uplay://launch/274/0"));

        // Steam：仍走直接 exe
        let steam_game = json!({
            "name": "Steam 游戏", "platform": "steam",
            "executable": exe, "launchCommand": exe,
        });
        let steam = choose_launch(&steam_game, None);
        assert_eq!(steam.target.as_deref(), Some(exe.as_str()));
        assert_eq!(steam.cwd, cwd);
        assert!(!steam.shell);

        // Xbox：无传统 exe 走 AUMID
        let xbox_cmd = "shell:AppsFolder\\XboxApp!Game";
        let xbox_game = json!({
            "name": "Xbox 游戏", "platform": "xbox",
            "executable": Value::Null, "launchCommand": xbox_cmd,
        });
        let xbox = choose_launch(&xbox_game, None);
        assert_eq!(xbox.target.as_deref(), Some(xbox_cmd));
        assert!(xbox.shell);

        // 仅 exe
        let only_exe = json!({
            "name": "只有 exe", "platform": "manual",
            "executable": exe, "launchCommand": Value::Null,
        });
        let only = choose_launch(&only_exe, None);
        assert_eq!(only.target.as_deref(), Some(exe.as_str()));

        // appid 解耦：非 Steam 游戏填 appid 后启动目标完全不变，绝不退化成 steam://
        let with_appid = |g: &Value, appid: &str| {
            let mut c = g.clone();
            c["appid"] = json!(appid);
            c
        };
        for (g, base) in [
            (&bnet_game, &bnet),
            (&epic_game, &epic),
            (&ubi_game, &ubi),
            (&xbox_game, &xbox),
            (&only_exe, &only),
        ] {
            let c = choose_launch(&with_appid(g, "730"), None);
            assert_eq!(c.target, base.target);
            assert_eq!(c.args, base.args);
            assert_eq!(c.shell, base.shell);
            assert!(!c.target.as_deref().unwrap_or("").to_lowercase().starts_with("steam:"));
        }

        // 非平台游戏但 launchCommand 是 "exe" args：无 exe 时拆成 exe + 参数
        let fallback = json!({
            "name": "fallback", "platform": "manual",
            "executable": Value::Null,
            "launchCommand": format!("\"{}\" --exec=\"launch wtcg\"", exe),
        });
        let fb = choose_launch(&fallback, None);
        assert_eq!(fb.target.as_deref(), Some(exe.as_str()));
        assert_eq!(fb.args, vec!["--exec=launch wtcg"]);
        assert!(!fb.shell);

        // 什么都没有 → 无目标
        let empty = json!({ "name": "空", "platform": "manual", "executable": Value::Null, "launchCommand": Value::Null });
        assert!(choose_launch(&empty, None).target.is_none());
    }

    #[test]
    fn choose_launch_emulator_args_and_override() {
        let exe = self_exe();
        let emulator = json!({
            "name": "PS3 · BCAS20097", "platform": "manual",
            "executable": exe, "launchCommand": Value::Null,
            "launchArgs": "--no-gui \"%RPCS3_GAMEID%:BCAS20097\"",
        });
        let emu = choose_launch(&emulator, None);
        assert_eq!(emu.target.as_deref(), Some(exe.as_str()));
        assert_eq!(emu.args, vec!["--no-gui", "%RPCS3_GAMEID%:BCAS20097"]);
        assert!(!emu.shell, "模拟器必须直接 spawn，不能经 shell 展开 %VAR%");

        let mut emulator2 = emulator.clone();
        emulator2["launchArgs"] = json!("--no-gui \"%RPCS3_GAMEID%:BLUS30443\"");
        let emu2 = choose_launch(&emulator2, None);
        assert_eq!(emu2.args, vec!["--no-gui", "%RPCS3_GAMEID%:BLUS30443"]);

        let mut emulator3 = emulator.clone();
        emulator3["launchArgs"] = json!("");
        assert!(choose_launch(&emulator3, None).args.is_empty());

        // 临时覆盖参数（「启动时询问」模式）
        let emu_override = choose_launch(&emulator, Some("--fullscreen"));
        assert_eq!(emu_override.args, vec!["--fullscreen"]);
    }

    #[test]
    fn uri_spawn_args_have_literal_empty_title() {
        let target = "com.epicgames.launcher://apps/a%3Ab%3Ac?action=launch&silent=true";
        let u = build_uri_spawn_args(target);
        let expected = vec!["/d".to_string(), "/c".into(), "start".into(), "\"\"".into(), format!("\"{}\"", target)];
        assert_eq!(u, expected);
        assert!(!u.iter().any(|a| a.is_empty()), "标题占位不得为空字符串");
    }

    #[test]
    fn elevated_spawn_args_match_legacy_layout() {
        let el = build_elevated_spawn_args("D:\\a b\\[x]\\t.exe", Some("D:\\a b\\[x]"), &[]);
        assert_eq!(
            el,
            vec!["/d", "/c", "start", "\"\"", "/d", "\"D:\\a b\\[x]\"", "\"D:\\a b\\[x]\\t.exe\""]
        );
        assert!(el.iter().any(|a| a == "\"\""));
        assert!(!el.iter().any(|a| a.is_empty()));

        let el_args = build_elevated_spawn_args(
            "D:\\a b\\t.exe",
            Some("D:\\a b"),
            &["--no-gui".into(), "BLUS30443".into()],
        );
        assert_eq!(
            el_args,
            vec![
                "/d",
                "/c",
                "start",
                "\"\"",
                "/d",
                "\"D:\\a b\"",
                "\"D:\\a b\\t.exe\"",
                "--no-gui BLUS30443"
            ]
        );

        let no_cwd = build_elevated_spawn_args("D:\\a b\\t.exe", None, &[]);
        assert_eq!(no_cwd, vec!["/d", "/c", "start", "\"\"", "\"D:\\a b\\t.exe\""]);
    }

    #[test]
    fn elevation_precheck_detects_manifest_at_tail() {
        let dir = tmp_dir("elev");
        let mk = |name: &str, marker: &[u8]| -> String {
            let p = dir.join(name);
            let mut data = vec![0x41u8; 64 * 1024];
            data.extend_from_slice(marker);
            data.extend(std::iter::repeat(0x42u8).take(64 * 1024));
            std::fs::write(&p, data).unwrap();
            p.to_string_lossy().to_string()
        };
        let admin = mk("admin.exe", b"<requestedExecutionLevel level=\"requireAdministrator\"/>");
        let normal = mk("normal.exe", b"<requestedExecutionLevel level=\"asInvoker\"/>");
        assert!(requires_elevation(&admin));
        assert!(!requires_elevation(&normal));
        assert!(!requires_elevation(dir.join("ghost.exe").to_string_lossy().as_ref()));

        // 大文件（>16MB）只读头尾：清单在尾部也能识别
        let big = dir.join("big.exe");
        let mut data = vec![0x41u8; 17 * 1024 * 1024];
        let tail = b"<requestedExecutionLevel level=\"requireAdministrator\"/>";
        let start = data.len() - 100;
        data[start..start + tail.len()].copy_from_slice(tail);
        std::fs::write(&big, data).unwrap();
        assert!(requires_elevation(big.to_string_lossy().as_ref()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_process_safe_reports_errors_without_panicking() {
        let dir = tmp_dir("start");
        let ghost = dir.join("ghost.exe").to_string_lossy().to_string();
        let r = start_process_safe(&ghost, None, false, &[], true);
        assert!(!r.ok);
        assert_eq!(r.code.as_deref(), Some("ENOENT"));
        assert!(!r.elevated);

        // 普通程序照常启动，不因提权逻辑改变常规路径
        if cfg!(windows) {
            let args = vec!["/c".to_string(), "exit".to_string(), "0".to_string()];
            let ok = start_process_safe("cmd.exe", None, false, &args, false);
            assert!(ok.ok && !ok.elevated, "{} {:?}", ok.message, ok.code);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trainer_process_matching_is_precise_and_case_insensitive() {
        let base = "D:\\游戏\\修改器\\风灵月影修改器.exe";
        let procs = vec![
            ProcInfo { pid: 1001, name: "风灵月影修改器.exe".into(), executable_path: "D:\\游戏\\修改器\\风灵月影修改器.exe".into() },
            ProcInfo { pid: 1002, name: "game.exe".into(), executable_path: "D:\\游戏\\修改器\\game.exe".into() },
            ProcInfo { pid: 1003, name: "风灵月影修改器.exe".into(), executable_path: "E:\\其它游戏\\风灵月影修改器.exe".into() },
            ProcInfo { pid: 1004, name: "风灵月影修改器.EXE".into(), executable_path: "D:\\游戏\\修改器\\风灵月影修改器.exe".into() },
        ];
        let mut m: Vec<u32> = match_trainer_processes(&procs, base).iter().map(|p| p.pid).collect();
        m.sort();
        assert_eq!(m, vec![1001, 1004]);

        let m2: Vec<u32> = match_trainer_processes(&procs, "D:\\游戏\\修改器\\game.exe")
            .iter()
            .map(|p| p.pid)
            .collect();
        assert_eq!(m2, vec![1002]);

        // 同名不同目录：路径拿不到但 Name 相同 → 不误杀
        let only_name = vec![
            ProcInfo { pid: 1, name: "trainer.exe".into(), executable_path: String::new() },
            ProcInfo { pid: 2, name: "trainer.exe".into(), executable_path: "E:\\other\\trainer.exe".into() },
        ];
        assert_eq!(match_trainer_processes(&only_name, "D:\\games\\trainer.exe").len(), 0);
    }

    #[test]
    fn terminate_trainer_never_throws_for_missing_or_idle() {
        let dir = tmp_dir("term");
        assert!(!terminate_trainer(&dir.join("ghost.exe").to_string_lossy()));
        let fake = dir.join("trainer.exe");
        std::fs::write(&fake, vec![0x41u8; 1024]).unwrap();
        // 仅让 exists 通过、不真正启动进程：应返回 true 且不杀任何无关进程
        assert!(terminate_trainer(fake.to_string_lossy().as_ref()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "真机诊断：用临时副本（中文名）实际拉起修改器并验证 terminate_trainer 真正关闭它"]
    fn real_machine_trainer_launch_and_terminate() {
        // notepad 的副本会自检文件名后立即退出，改用 mspaint 作为可驻留的 GUI 探针
        let src = r"C://Windows//System32//mspaint.exe";
        if !Path::new(src).exists() {
            println!("mspaint.exe 不存在，跳过");
            return;
        }
        let dir = tmp_dir("realtrainer");
        let trainer = dir.join("风灵月影修改器-诊断.exe");
        std::fs::copy(src, &trainer).unwrap();
        let trainer_s = trainer.to_string_lossy().to_string();

        let r = launch_trainer(Some(&trainer_s));
        println!("trainer launch: ok={} elevated={} msg={}", r.ok, r.elevated, r.message);
        assert!(r.ok, "修改器副本应能启动：{}", r.message);
        std::thread::sleep(std::time::Duration::from_millis(1500));

        let procs = snapshot_procs();
        let running = match_trainer_processes(&procs, &trainer_s);
        println!("matched running trainer procs: {}", running.len());
        assert!(!running.is_empty(), "修改器副本应已在运行");

        let t = terminate_trainer(&trainer_s);
        assert!(t);
        std::thread::sleep(std::time::Duration::from_millis(800));
        let after = snapshot_procs();
        let left = match_trainer_processes(&after, &trainer_s);
        println!("after terminate left: {}", left.len());
        assert!(left.is_empty(), "修改器应已被关闭");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
