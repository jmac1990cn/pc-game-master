//! 平台启动器管理（移植自原 platform.js）：
//!   - 检测各平台客户端进程是否在运行（Steam / Epic / 战网 / 育碧 / Xbox）
//!   - 找到平台启动器路径（注册表优先，最后兜底常见安装位置）
//!   - ensure_running()：未运行则先把平台拉起来，等它就绪后再启动游戏
//!
//! 为什么需要它？
//!   很多平台游戏（Epic / 战网 / 育碧 / Xbox Game Pass）**必须**由平台客户端完成鉴权、
//!   挂载与 DRM 校验才能起来；客户端没开时直接跑 exe 往往黑屏、闪退或卡在初始界面。
//!   所以启动游戏前先确认平台在跑，没跑就先启动它。
//!
//! 与原版的差异：进程检测改为 Toolhelp 快照（不再起 `tasklist` 子进程），
//! 其余策略（就绪等待 5~120 秒、轮询间隔 1.5 秒、总超时 45 秒）逐项保持一致。

use crate::procs;
use crate::registry;
use crate::scanner;
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 平台进程出现后的额外就绪等待：默认 15 秒，让客户端完成登录态 / DRM 服务初始化
pub const DEFAULT_READY_WAIT_SEC: u64 = 15;
pub const READY_WAIT_MS: u64 = DEFAULT_READY_WAIT_SEC * 1000;

/// 各平台的客户端进程名（任一在跑即视为平台已启动）
const PROCS: &[(&str, &[&str])] = &[
    ("steam", &["steam.exe", "steamwebhelper.exe"]),
    ("epic", &["EpicGamesLauncher.exe", "EpicWebHelper.exe"]),
    ("battlenet", &["Battle.net.exe", "Battle.net Launcher.exe", "Agent.exe"]),
    ("ubisoft", &["UbisoftConnect.exe", "UbisoftGameLauncher.exe", "upc.exe"]),
    ("xbox", &["GamingServices.exe", "XboxPcApp.exe", "GameBar.exe"]),
];

pub fn label_of(pf: &str) -> &str {
    match pf {
        "steam" => "Steam",
        "epic" => "Epic Games",
        "battlenet" => "战网",
        "ubisoft" => "育碧 Connect",
        "xbox" => "Xbox",
        "manual" => "手动",
        other => other,
    }
}

fn proc_names(pf: &str) -> Option<&'static [&'static str]> {
    PROCS.iter().find(|(k, _)| *k == pf).map(|(_, v)| *v)
}

/// 该平台的游戏是否需要“先启动平台”
pub fn needs_platform(pf: &str) -> bool {
    pf != "manual" && proc_names(pf).is_some()
}

/* ----------------------------- 进程检测 ----------------------------- */

struct ProcCache {
    at: Instant,
    set: HashSet<String>,
}

static PROC_CACHE: OnceLock<Mutex<Option<ProcCache>>> = OnceLock::new();
const PROC_TTL_MS: u64 = 1200;

fn cache_cell() -> &'static Mutex<Option<ProcCache>> {
    PROC_CACHE.get_or_init(|| Mutex::new(None))
}

/// 清空进程缓存（平台刚启动 / 刚结束时调用，避免后续判断拿到旧结果）
pub fn invalidate_process_cache() {
    if let Ok(mut g) = cache_cell().lock() {
        *g = None;
    }
}

/// 抓取全部进程名（小写）并带 1.2 秒短缓存；一次快照比逐个查询快得多
fn list_process_names() -> HashSet<String> {
    let mut guard = cache_cell().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = guard.as_ref() {
        if c.at.elapsed().as_millis() < PROC_TTL_MS as u128 {
            return c.set.clone();
        }
    }
    let set: HashSet<String> = procs::list_processes(false)
        .into_iter()
        .map(|p| p.name.to_lowercase())
        .filter(|n| !n.is_empty())
        .collect();
    *guard = Some(ProcCache { at: Instant::now(), set: set.clone() });
    set
}

/// 平台客户端是否在运行
pub fn is_running(pf: &str) -> bool {
    let Some(names) = proc_names(pf) else {
        return false;
    };
    if names.is_empty() {
        return false;
    }
    let set = list_process_names();
    names.iter().any(|n| set.contains(&n.to_lowercase()))
}

/* ----------------------------- 启动器定位 ----------------------------- */

fn exists(p: &str) -> bool {
    !p.is_empty() && Path::new(p).exists()
}

/// 常见 Program Files 候选根（含非 C 盘），用于「注册表没查到启动器」时的兜底扫描。
/// 只生成路径字符串、由调用方判断是否存在；该兜底仅在注册表未命中时才会走到。
pub fn program_files_candidates() -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    let mut add = |p: String| {
        if !p.is_empty() && !roots.contains(&p) {
            roots.push(p);
        }
    };
    add(std::env::var("ProgramFiles(x86)").unwrap_or_default());
    add(std::env::var("ProgramFiles").unwrap_or_default());
    add("C:\\Program Files (x86)".to_string());
    add("C:\\Program Files".to_string());
    for c in b'D'..=b'Z' {
        let d = format!("{}:\\", c as char);
        add(format!("{}Program Files (x86)", d));
        add(format!("{}Program Files", d));
    }
    roots
}

pub fn find_steam() -> Option<String> {
    let keys = [
        ("HKCU\\Software\\Valve\\Steam", "SteamExe"),
        ("HKCU\\Software\\Valve\\Steam", "SteamPath"),
    ];
    for (key, val) in keys {
        let Some(v) = registry::read_value(key, val) else {
            continue;
        };
        if v.is_empty() {
            continue;
        }
        if v.to_lowercase().ends_with(".exe") && exists(&v) {
            return Some(v);
        }
        let exe = Path::new(&v).join("steam.exe");
        if exe.exists() {
            return Some(exe.to_string_lossy().to_string());
        }
    }
    for root in program_files_candidates() {
        let c = Path::new(&root).join("Steam").join("steam.exe");
        if c.exists() {
            return Some(c.to_string_lossy().to_string());
        }
    }
    None
}

pub fn find_epic() -> Option<String> {
    // 稳定版 + 预览版（Preview 通道）的卸载项
    let uninstall_keys = [
        "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\EpicGamesLauncher",
        "HKLM\\SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\EpicGamesLauncher",
        "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\EpicGamesLauncherPreview",
        "HKLM\\SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\EpicGamesLauncherPreview",
    ];
    for key in uninstall_keys {
        if let Some(loc) = registry::read_value(key, "InstallLocation") {
            if loc.is_empty() {
                continue;
            }
            let exe = Path::new(&loc)
                .join("Portal")
                .join("Binaries")
                .join("Win64")
                .join("EpicGamesLauncher.exe");
            if exe.exists() {
                return Some(exe.to_string_lossy().to_string());
            }
            let exe2 = Path::new(&loc).join("EpicGamesLauncher.exe");
            if exe2.exists() {
                return Some(exe2.to_string_lossy().to_string());
            }
        }
    }
    // 常见安装路径（稳定版）
    for c in [
        "C:\\Program Files (x86)\\Epic Games\\Launcher\\Portal\\Binaries\\Win64\\EpicGamesLauncher.exe",
        "C:\\Program Files\\Epic Games\\Launcher\\Portal\\Binaries\\Win64\\EpicGamesLauncher.exe",
    ] {
        if exists(c) {
            return Some(c.to_string());
        }
    }
    // 通用兜底：遍历各盘 Program Files\Epic Games 下所有子目录找 EpicGamesLauncher.exe，
    // 兼容预览版装在不同子目录、或装在非 C 盘且注册表未命中的情况
    for root in program_files_candidates() {
        let base = Path::new(&root).join("Epic Games");
        if !base.exists() {
            continue;
        }
        if let Ok(rd) = std::fs::read_dir(&base) {
            for ent in rd.flatten() {
                let sub = ent.path();
                let exe = sub
                    .join("Portal")
                    .join("Binaries")
                    .join("Win64")
                    .join("EpicGamesLauncher.exe");
                if exe.exists() {
                    return Some(exe.to_string_lossy().to_string());
                }
                let exe2 = sub.join("EpicGamesLauncher.exe");
                if exe2.exists() {
                    return Some(exe2.to_string_lossy().to_string());
                }
            }
        }
    }
    None
}

pub fn find_battle_net(settings: &Value) -> Option<String> {
    if let Some(p) = scanner::detect_battle_net_launcher(settings) {
        if exists(&p) {
            return Some(p);
        }
    }
    for root in program_files_candidates() {
        let c = Path::new(&root).join("Battle.net").join("Battle.net.exe");
        if c.exists() {
            return Some(c.to_string_lossy().to_string());
        }
    }
    None
}

pub fn find_ubisoft() -> Option<String> {
    let keys = [
        "HKLM\\SOFTWARE\\WOW6432Node\\Ubisoft\\Launcher",
        "HKLM\\SOFTWARE\\Ubisoft\\Launcher",
    ];
    for key in keys {
        let Some(dir) = registry::read_value(key, "InstallDir") else {
            continue;
        };
        if dir.is_empty() {
            continue;
        }
        for exe in ["UbisoftConnect.exe", "upc.exe", "UbisoftGameLauncher.exe"] {
            let p = Path::new(&dir).join(exe);
            if p.exists() {
                return Some(p.to_string_lossy().to_string());
            }
        }
    }
    for exe in ["UbisoftConnect.exe", "upc.exe"] {
        for root in program_files_candidates() {
            let c = Path::new(&root)
                .join("Ubisoft")
                .join("Ubisoft Game Launcher")
                .join(exe);
            if c.exists() {
                return Some(c.to_string_lossy().to_string());
            }
        }
    }
    None
}

/// 取平台启动器路径；xbox 返回 AUMID 伪路径（交给 explorer 打开）
pub fn find_launcher(pf: &str, settings: &Value) -> Option<String> {
    match pf {
        "steam" => find_steam(),
        "epic" => find_epic(),
        "battlenet" => find_battle_net(settings),
        "ubisoft" => find_ubisoft(),
        "xbox" => Some("shell:AppsFolder\\Microsoft.GamingApp_8wekyb3d8bbwe!Microsoft.Xbox.App".to_string()),
        _ => None,
    }
}

/* ----------------------------- 启动 ----------------------------- */

#[cfg(windows)]
fn start_launcher_process(target: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut cmd;
    if target.to_lowercase().starts_with("shell:") {
        cmd = Command::new("explorer.exe");
        cmd.arg(target);
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    } else {
        cmd = Command::new(target);
        if let Some(dir) = Path::new(target).parent() {
            if !dir.as_os_str().is_empty() {
                cmd.current_dir(dir);
            }
        }
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(not(windows))]
fn start_launcher_process(target: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(target);
    if let Some(dir) = Path::new(target).parent() {
        if !dir.as_os_str().is_empty() {
            cmd.current_dir(dir);
        }
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// 纯函数：把设置里的「平台就绪等待秒数」归一化到 5~120 秒（导出便于单测）。
/// 策略是「宁可多等，一次成功」：等客户端把登录态/DRM 初始化完再启动游戏，
/// 而不是启动失败后再重试（重试会带来双开、音频抖动、界面闪回等副作用）。
pub fn resolve_ready_wait(sec: Option<f64>) -> u64 {
    match sec {
        Some(n) if n.is_finite() && n > 0.0 => {
            let clamped = n.round().clamp(5.0, 120.0);
            (clamped as u64) * 1000
        }
        _ => READY_WAIT_MS,
    }
}

/// 从设置里读取 platformReadyWaitSec 并归一化
pub fn settings_ready_wait(settings: &Value) -> u64 {
    let n = match settings.get("platformReadyWaitSec") {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    resolve_ready_wait(n)
}

pub struct EnsureResult {
    pub ok: bool,
    pub already_running: bool,
    pub started: bool,
    pub message: String,
}

/// 确保平台客户端已在运行。
/// 已运行 → 直接返回；未运行 → 启动启动器并轮询等待（默认最多 45 秒），
/// 进程出现后再按设置额外等待就绪（默认 15 秒）。
pub fn ensure_running(pf: &str, settings: &Value, mut on_progress: impl FnMut(&str)) -> EnsureResult {
    let label = label_of(pf);
    if pf.is_empty() || pf == "manual" || proc_names(pf).is_none() {
        return EnsureResult { ok: true, already_running: false, started: false, message: String::new() };
    }

    if is_running(pf) {
        return EnsureResult {
            ok: true,
            already_running: true,
            started: false,
            message: format!("{} 已在运行", label),
        };
    }

    let Some(launcher) = find_launcher(pf, settings) else {
        return EnsureResult {
            ok: false,
            already_running: false,
            started: false,
            message: format!("未找到 {} 客户端路径，将直接尝试启动游戏", label),
        };
    };

    on_progress(&format!("正在启动 {}…", label));
    // 刚启动前也清一次缓存，避免 1.2 秒缓存里残留「没在跑」的旧结果
    invalidate_process_cache();
    if let Err(e) = start_launcher_process(&launcher) {
        return EnsureResult {
            ok: false,
            already_running: false,
            started: false,
            message: format!("启动 {} 失败：{}", label, e),
        };
    }

    // 轮询等待平台就绪（首次启动可能要 10~30 秒）
    let timeout_ms: u64 = 45_000;
    let step_ms: u64 = 1500;
    let mut waited: u64 = 0;
    while waited < timeout_ms {
        std::thread::sleep(Duration::from_millis(step_ms));
        waited += step_ms;
        if is_running(pf) {
            invalidate_process_cache();
            // 进程出现 ≠ 会话就绪：客户端还要完成登录态 / DRM 服务初始化。
            let wait_ms = settings_ready_wait(settings);
            on_progress(&format!(
                "{} 已启动，等待客户端就绪（约 {} 秒）…",
                label,
                (wait_ms as f64 / 1000.0).round() as i64
            ));
            std::thread::sleep(Duration::from_millis(wait_ms));
            on_progress("正在启动游戏…");
            return EnsureResult {
                ok: true,
                already_running: false,
                started: true,
                message: format!("{} 已启动", label),
            };
        }
    }
    invalidate_process_cache();
    EnsureResult {
        ok: false,
        already_running: false,
        started: false,
        message: format!("等待 {} 启动超时，仍将尝试直接启动游戏", label),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ready_wait_defaults_and_clamps() {
        assert_eq!(READY_WAIT_MS, 15000);
        assert_eq!(DEFAULT_READY_WAIT_SEC, 15);
        assert_eq!(resolve_ready_wait(Some(30.0)), 30000);
        assert_eq!(resolve_ready_wait(Some(0.0)), 15000);
        assert_eq!(resolve_ready_wait(Some(f64::NAN)), 15000);
        assert_eq!(resolve_ready_wait(None), 15000);
        assert_eq!(resolve_ready_wait(Some(1.0)), 5000);
        assert_eq!(resolve_ready_wait(Some(999.0)), 120000);
    }

    #[test]
    fn ready_wait_from_settings_value() {
        assert_eq!(settings_ready_wait(&json!({"platformReadyWaitSec": 30})), 30000);
        assert_eq!(settings_ready_wait(&json!({"platformReadyWaitSec": "45"})), 45000);
        assert_eq!(settings_ready_wait(&json!({"platformReadyWaitSec": "abc"})), 15000);
        assert_eq!(settings_ready_wait(&json!({})), 15000);
    }

    #[test]
    fn labels_and_needs_platform() {
        assert_eq!(label_of("steam"), "Steam");
        assert_eq!(label_of("battlenet"), "战网");
        assert_eq!(label_of("unknown"), "unknown");
        assert!(needs_platform("steam"));
        assert!(needs_platform("epic"));
        assert!(needs_platform("battlenet"));
        assert!(needs_platform("ubisoft"));
        assert!(needs_platform("xbox"));
        assert!(!needs_platform("manual"));
        assert!(!needs_platform("gog"));
        assert!(!is_running("manual"));
        assert!(!is_running("unknown"));
    }

    #[test]
    fn program_files_candidates_unique() {
        let roots = program_files_candidates();
        assert!(roots.len() >= 4);
        let uniq: HashSet<&String> = roots.iter().collect();
        assert_eq!(uniq.len(), roots.len(), "候选根不应重复：{:?}", roots);
        assert!(roots.iter().any(|r| r.eq_ignore_ascii_case("C:\\Program Files (x86)")));
        assert!(roots.iter().any(|r| r.eq_ignore_ascii_case("D:\\Program Files")));
    }

    #[test]
    #[ignore = "真机诊断：打印本机各平台客户端运行状态与启动器路径"]
    fn real_machine_platform() {
        let settings = json!({});
        for pf in ["steam", "epic", "battlenet", "ubisoft", "xbox"] {
            println!(
                "{:<10} running={:<5} needs_platform={:<5} launcher={:?}",
                pf,
                is_running(pf),
                needs_platform(pf),
                find_launcher(pf, &settings)
            );
        }
    }
}
