//! 游戏窗口前台激活（Windows 专用，对应原 winfocus.js）。
//!
//! 原版启动独立 PowerShell 帮助进程调 user32；这里直接在后台线程里调 user32：
//!   1) 轮询游戏进程（进程名 / 安装目录两路信号，复用 playtime 的候选推断）
//!   2) 窗口出现后按「阶梯」逐级激活，并以「前台窗口真的属于目标进程」为判据
//!   3) 守卫期（默认 20 秒）内被抢走再拉回来，最多 6 次
//!
//! 新启动会顶掉旧的监视线程（代数令牌），不会出现多个线程互相抢焦点。

use crate::games::vstr;
use crate::log::log;
use crate::playtime;
use crate::procs;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const DEFAULT_WAIT_MS: u64 = 120 * 1000;
pub const PLATFORM_WAIT_MS: u64 = 240 * 1000;
pub const PLATFORM_WAIT_PLATFORMS: [&str; 5] = ["steam", "epic", "battlenet", "ubisoft", "xbox"];
pub const DEFAULT_GUARD_MS: u64 = 20 * 1000;
pub const DEFAULT_POLL_MS: u64 = 700;
pub const DEFAULT_MAX_ACT: u32 = 6;
pub const MAX_NAMES: usize = 40;

static FOCUS_GEN: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct FocusResult {
    pub ok: bool,
    pub skipped: bool,
    pub reason: String,
    pub names: Vec<String>,
    pub wait_ms: u64,
}

/// 某款游戏该等多久（平台客户端游戏等得更久）
pub fn resolve_wait_ms(platform: &str) -> u64 {
    if PLATFORM_WAIT_PLATFORMS.contains(&platform.to_ascii_lowercase().as_str()) {
        PLATFORM_WAIT_MS
    } else {
        DEFAULT_WAIT_MS
    }
}

/// 该游戏「跑起来会是什么进程」——复用 playtime 的推断
pub fn window_targets(game: &Value) -> (Vec<String>, Vec<String>) {
    let names: Vec<String> = playtime::candidate_names(game)
        .into_iter()
        .map(|n| n.to_lowercase())
        .take(MAX_NAMES)
        .collect();
    let dirs = playtime::game_dirs(game);
    (names, dirs)
}

fn clamp_num(v: Option<u64>, min: u64, max: u64, dflt: u64) -> u64 {
    v.map(|x| x.clamp(min, max)).unwrap_or(dflt)
}

/// 启动游戏窗口前台激活监视线程（立刻返回，不阻塞启动流程）
pub fn focus_game_window(game: &Value) -> FocusResult {
    focus_game_window_with(game, None, None, None, None)
}

pub fn focus_game_window_with(
    game: &Value,
    wait_ms: Option<u64>,
    guard_ms: Option<u64>,
    poll_ms: Option<u64>,
    max_act: Option<u32>,
) -> FocusResult {
    if !game.is_object() {
        return FocusResult {
            ok: false,
            skipped: true,
            reason: "no-game".into(),
            names: vec![],
            wait_ms: 0,
        };
    }
    let (names, dirs) = window_targets(game);
    if names.is_empty() && dirs.is_empty() {
        return FocusResult {
            ok: false,
            skipped: true,
            reason: "no-target".into(),
            names,
            wait_ms: 0,
        };
    }
    let platform = vstr(game, "platform");
    let wait_ms = clamp_num(wait_ms.or(Some(resolve_wait_ms(&platform))), 1000, 10 * 60 * 1000, DEFAULT_WAIT_MS);
    let guard_ms = clamp_num(guard_ms, 0, 5 * 60 * 1000, DEFAULT_GUARD_MS);
    let poll_ms = clamp_num(poll_ms, 200, 5000, DEFAULT_POLL_MS);
    let max_act = max_act.unwrap_or(DEFAULT_MAX_ACT).clamp(1, 20);

    let gen = FOCUS_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let game_id = vstr(game, "id");
    let game_id_for_thread = game_id.clone();
    let names_for_thread = names.clone();
    let dirs_for_thread = dirs.clone();

    let spawned = std::thread::Builder::new()
        .name("winfocus".into())
        .spawn(move || {
            watch_and_focus(gen, &game_id_for_thread, &names_for_thread, &dirs_for_thread, wait_ms, guard_ms, poll_ms, max_act);
        })
        .is_ok();

    if !spawned {
        return FocusResult {
            ok: false,
            skipped: true,
            reason: "spawn-failed".into(),
            names,
            wait_ms,
        };
    }
    log(
        "winfocus",
        &format!(
            "已启动前台激活监视 游戏={} 平台={} 等待上限={}s 候选进程名={} 目录信号={}",
            game_id,
            if platform.is_empty() { "-" } else { &platform },
            wait_ms / 1000,
            names.len(),
            dirs.len()
        ),
    );
    FocusResult { ok: true, skipped: false, reason: String::new(), names, wait_ms }
}

/* ----------------------------- Windows 实现 ----------------------------- */

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{keybd_event, KEYEVENTF_KEYUP, VK_MENU};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GetForegroundWindow, GetWindow, GetWindowRect,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow, SetWindowPos,
        ShowWindow, SwitchToThisWindow, GW_OWNER, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE,
        SWP_SHOWWINDOW, SW_RESTORE,
    };

    const HWND_NOTOPMOST: HWND = -2isize as HWND;

    fn pid_of(h: HWND) -> u32 {
        if h.is_null() {
            return 0;
        }
        let mut pid: u32 = 0;
        unsafe {
            GetWindowThreadProcessId(h, &mut pid);
        }
        pid
    }

    fn fg_pid() -> u32 {
        unsafe { pid_of(GetForegroundWindow()) }
    }

    fn attach() -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            let mut p: u32 = 0;
            let t = GetWindowThreadProcessId(fg, &mut p);
            let me = GetCurrentThreadId();
            if t != 0 && t != me {
                AttachThreadInput(me, t, 1) != 0
            } else {
                false
            }
        }
    }

    fn detach() {
        unsafe {
            let fg = GetForegroundWindow();
            let mut p: u32 = 0;
            let t = GetWindowThreadProcessId(fg, &mut p);
            let me = GetCurrentThreadId();
            if t != 0 && t != me {
                AttachThreadInput(me, t, 0);
            }
        }
    }

    struct EnumCtx {
        pids: HashSet<u32>,
        windows: Vec<HWND>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        let ctx = &mut *(lparam as *mut EnumCtx);
        let pid = pid_of(hwnd);
        if ctx.pids.contains(&pid) {
            let iconic = IsIconic(hwnd) != 0;
            if IsWindowVisible(hwnd) == 0 && !iconic {
                return 1;
            }
            if !GetWindow(hwnd, GW_OWNER).is_null() {
                return 1;
            }
            if !iconic {
                let mut r: RECT = std::mem::zeroed();
                if GetWindowRect(hwnd, &mut r) == 0 {
                    return 1;
                }
                if (r.right - r.left) < 200 || (r.bottom - r.top) < 150 {
                    return 1;
                }
            }
            ctx.windows.push(hwnd);
        }
        1
    }

    fn windows_of(pids: &HashSet<u32>) -> Vec<HWND> {
        let mut ctx = EnumCtx { pids: pids.clone(), windows: Vec::new() };
        unsafe {
            EnumWindows(Some(enum_proc), &mut ctx as *mut EnumCtx as LPARAM);
        }
        ctx.windows
    }

    fn biggest(windows: &[HWND]) -> HWND {
        let mut shown: HWND = std::ptr::null_mut();
        let mut shown_area: i64 = -1;
        let mut iconic: HWND = std::ptr::null_mut();
        for &h in windows {
            unsafe {
                if IsIconic(h) != 0 {
                    if iconic.is_null() {
                        iconic = h;
                    }
                    continue;
                }
                let mut r: RECT = std::mem::zeroed();
                if GetWindowRect(h, &mut r) == 0 {
                    continue;
                }
                let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
                if area > shown_area {
                    shown_area = area;
                    shown = h;
                }
            }
        }
        if shown.is_null() {
            iconic
        } else {
            shown
        }
    }

    /// 阶梯式激活，返回 (是否成功, 第几级)
    fn activate(hwnd: HWND) -> (bool, i32) {
        if hwnd.is_null() {
            return (false, 0);
        }
        let target = pid_of(hwnd);
        unsafe {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
        }
        if fg_pid() == target {
            return (true, 0);
        }

        unsafe {
            let mut at = attach();
            SetForegroundWindow(hwnd);
            BringWindowToTop(hwnd);
            if at {
                detach();
            }
            if fg_pid() == target {
                return (true, 1);
            }

            keybd_event(VK_MENU as u8, 0, 0, 0);
            keybd_event(VK_MENU as u8, 0, KEYEVENTF_KEYUP, 0);
            std::thread::sleep(Duration::from_millis(60));
            at = attach();
            SetForegroundWindow(hwnd);
            BringWindowToTop(hwnd);
            if at {
                detach();
            }
            if fg_pid() == target {
                return (true, 2);
            }

            SwitchToThisWindow(hwnd, 1);
            std::thread::sleep(Duration::from_millis(60));
            if fg_pid() == target {
                return (true, 3);
            }

            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_SHOWWINDOW);
            SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_SHOWWINDOW);
            at = attach();
            SetForegroundWindow(hwnd);
            if at {
                detach();
            }
            (fg_pid() == target, 4)
        }
    }

    fn game_pids(names: &[String], dirs: &[String], cycle: u64) -> HashSet<u32> {
        let mut set: HashSet<u32> = HashSet::new();
        let by_path = !dirs.is_empty() && (names.is_empty() || cycle % 10 == 1);
        let need_path = by_path;
        for p in procs::list_processes(need_path) {
            let mut hit = false;
            if !names.is_empty() {
                let lower = p.name.to_lowercase();
                let lower_exe = if lower.ends_with(".exe") { lower.clone() } else { format!("{}.exe", lower) };
                if names.iter().any(|n| n == &lower_exe) {
                    hit = true;
                }
            }
            if !hit && need_path {
                if let Some(path) = &p.exe_path {
                    let lp = path.replace('/', "\\").to_lowercase();
                    for d in dirs {
                        if lp.starts_with(&d.replace('/', "\\").to_lowercase()) {
                            hit = true;
                            break;
                        }
                    }
                }
            }
            if hit {
                set.insert(p.pid);
            }
        }
        set
    }

    pub fn watch_and_focus(
        gen: u64,
        game_id: &str,
        names: &[String],
        dirs: &[String],
        wait_ms: u64,
        guard_ms: u64,
        poll_ms: u64,
        max_act: u32,
    ) {
        let start = Instant::now();
        let deadline = Duration::from_millis(wait_ms);
        let mut guard_end: Option<Instant> = None;
        let mut phase = "wait";
        let mut acts: u32 = 0;
        let mut acts_ok: u32 = 0;
        let mut cycle: u64 = 0;
        #[allow(unused_assignments)]
        let mut note = "no-window";

        loop {
            if FOCUS_GEN.load(Ordering::SeqCst) != gen {
                note = "superseded";
                break;
            }
            let now = Instant::now();
            if phase == "wait" && now.duration_since(start) > deadline {
                note = "no-window";
                break;
            }
            if phase == "guard" {
                if let Some(end) = guard_end {
                    if now > end {
                        note = "guard-done";
                        break;
                    }
                }
            }
            cycle += 1;
            let pids = game_pids(names, dirs, cycle);
            if pids.is_empty() {
                if phase == "guard" {
                    note = "process-gone";
                    break;
                }
                std::thread::sleep(Duration::from_millis(poll_ms));
                continue;
            }
            let h = biggest(&windows_of(&pids));
            if h.is_null() {
                std::thread::sleep(Duration::from_millis(poll_ms));
                continue;
            }
            let fg = fg_pid();
            if pids.contains(&fg) {
                if phase == "wait" {
                    phase = "guard";
                    guard_end = Some(Instant::now() + Duration::from_millis(guard_ms));
                    log("winfocus", &format!("already-front pid={} act={} 游戏={}", fg, acts, game_id));
                }
                std::thread::sleep(Duration::from_millis(poll_ms));
                continue;
            }
            if acts >= max_act {
                note = "max-activations";
                break;
            }
            let (ok, step) = activate(h);
            acts += 1;
            if ok {
                acts_ok += 1;
            }
            log(
                "winfocus",
                &format!(
                    "activate#{} pid={} step={} ok={} phase={} 游戏={}",
                    acts,
                    pid_of(h),
                    step,
                    ok,
                    phase,
                    game_id
                ),
            );
            if phase == "wait" {
                phase = "guard";
                guard_end = Some(Instant::now() + Duration::from_millis(guard_ms));
            }
            std::thread::sleep(Duration::from_millis(poll_ms));
        }
        log(
            "winfocus",
            &format!("{} acts={} ok={} phase={} 游戏={}", note, acts, acts_ok, phase, game_id),
        );
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn watch_and_focus(
        _gen: u64,
        _game_id: &str,
        _names: &[String],
        _dirs: &[String],
        _wait_ms: u64,
        _guard_ms: u64,
        _poll_ms: u64,
        _max_act: u32,
    ) {
    }
}

use imp::watch_and_focus;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wait_ms_by_platform() {
        assert_eq!(resolve_wait_ms("steam"), PLATFORM_WAIT_MS);
        assert_eq!(resolve_wait_ms("Epic"), PLATFORM_WAIT_MS);
        assert_eq!(resolve_wait_ms("battlenet"), PLATFORM_WAIT_MS);
        assert_eq!(resolve_wait_ms("ubisoft"), PLATFORM_WAIT_MS);
        assert_eq!(resolve_wait_ms("xbox"), PLATFORM_WAIT_MS);
        assert_eq!(resolve_wait_ms("manual"), DEFAULT_WAIT_MS);
        assert_eq!(resolve_wait_ms(""), DEFAULT_WAIT_MS);
    }

    #[test]
    fn clamp_numbers() {
        assert_eq!(clamp_num(None, 1000, 600000, DEFAULT_WAIT_MS), DEFAULT_WAIT_MS);
        assert_eq!(clamp_num(Some(10), 1000, 600000, DEFAULT_WAIT_MS), 1000);
        assert_eq!(clamp_num(Some(9_999_999), 1000, 600000, DEFAULT_WAIT_MS), 600000);
        assert_eq!(clamp_num(Some(0), 200, 5000, DEFAULT_POLL_MS), 200);
    }

    #[test]
    fn missing_game_is_skipped() {
        let r = focus_game_window(&json!(null));
        assert!(r.skipped && !r.ok);
        assert_eq!(r.reason, "no-game");
        let r2 = focus_game_window(&json!({"id": "manual:1", "platform": "manual"}));
        assert!(r2.skipped);
        assert_eq!(r2.reason, "no-target");
    }

    #[test]
    #[ignore = "真机诊断：打印当前前台窗口 pid"]
    fn real_machine_foreground_pid() {
        // 仅验证 user32 调用在本机可用
        println!("foreground pid = {}", {
            #[cfg(windows)]
            {
                use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
                let h = unsafe { GetForegroundWindow() };
                let mut pid = 0u32;
                if h.is_null() {
                    0
                } else {
                    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(h, &mut pid) };
                    pid
                }
            }
            #[cfg(not(windows))]
            {
                1000u32
            }
        });
    }
}
