//! PC Game Master —— 原生 Rust (egui/eframe) 界面版。
//!
//! 后端业务模块直接复用 `../src-tauri/src` 里的纯 Rust 实现（扫描/启动/时长/元数据/DLC/音频/前台激活等），
//! 不再启动 WebView2；界面全部由 egui 立即模式绘制，整程序常驻内存约几十 MB。

#![windows_subsystem = "windows"]

mod app;
mod backend;
mod bridge;
mod images;
mod modals;
mod padwake;
mod shots;
mod theme;
mod toast;
mod views;

// ---- 复用 Tauri 版后端纯 Rust 模块 ----
#[path = "../../src-tauri/src/achievements.rs"]
mod achievements;
#[path = "../../src-tauri/src/audio.rs"]
mod audio;
#[path = "../../src-tauri/src/autostart.rs"]
mod autostart;
#[path = "../../src-tauri/src/dlc.rs"]
mod dlc;
#[path = "../../src-tauri/src/games.rs"]
mod games;
#[path = "../../src-tauri/src/launcher.rs"]
mod launcher;
#[path = "../../src-tauri/src/log.rs"]
mod log;
#[path = "../../src-tauri/src/metadata.rs"]
mod metadata;
#[path = "../../src-tauri/src/netfetch.rs"]
mod netfetch;
#[path = "../../src-tauri/src/platform.rs"]
mod platform;
#[path = "../../src-tauri/src/playtime.rs"]
mod playtime;
#[path = "../../src-tauri/src/procs.rs"]
mod procs;
#[path = "../../src-tauri/src/registry.rs"]
mod registry;
#[path = "../../src-tauri/src/savesdir.rs"]
mod savesdir;
#[path = "../../src-tauri/src/scanner.rs"]
mod scanner;
#[path = "../../src-tauri/src/state.rs"]
mod state;
#[path = "../../src-tauri/src/steamlaunch.rs"]
mod steamlaunch;
#[path = "../../src-tauri/src/store.rs"]
mod store;
#[path = "../../src-tauri/src/vdf.rs"]
mod vdf;
#[path = "../../src-tauri/src/winfocus.rs"]
mod winfocus;

fn load_icon() -> Option<egui::IconData> {
    // 优先用 Tauri 版的图标 PNG；找不到就跳过（系统默认图标）
    let bytes = include_bytes!("../../src-tauri/icons/icon.png");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width: w,
        height: h,
    })
}

/// 单实例：已有实例在运行时把它的窗口提到前台并让本次启动直接退出
#[cfg(windows)]
fn acquire_single_instance() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE};
    let name: Vec<u16> = "Local\\PcGameMasterNativeSingleInstance\0".encode_utf16().collect();
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
        if h.is_null() {
            return true;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let title: Vec<u16> = "PC Game Master\0".encode_utf16().collect();
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
            }
            return false;
        }
    }
    true
}

/// 命令行推送成就（`pc-game-master.exe --ach-toast --platform epic --title "…"`）：
/// 优先发给正在运行的管家；管家没开时独立弹出一次后退出。返回 Some(()) 表示本次是命令行模式。
fn run_ach_toast_cli() -> Option<()> {
    use serde_json::{json, Map, Value};
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.iter().any(|a| a == "--ach-toast") {
        return None;
    }
    let get = |k: &str| -> Option<String> {
        args.iter()
            .position(|a| a == k)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let title = get("--title").unwrap_or_else(|| "测试成就".to_string());
    let platform = get("--platform").unwrap_or_default();
    let desc = get("--desc").unwrap_or_default();
    let game = get("--game").unwrap_or_default();
    let percent = get("--percent").and_then(|s| {
        s.trim()
            .trim_end_matches('%')
            .parse::<f64>()
            .ok()
            .map(|v| v as f32)
    });
    let style_arg = get("--style");
    let label = get("--label").unwrap_or_else(|| {
        if platform.is_empty() || platform.eq_ignore_ascii_case("steam") {
            "获得成就".into()
        } else {
            format!("{} 成就解锁", backend::platform_display(&platform))
        }
    });

    crate::log::init(&backend::resolve_user_data_dir());
    // 1) 优先交给正在运行的管家（由它套用设置里的位置 / 缩放 / 样式 / 截图开关）
    let mut payload = Map::new();
    payload.insert("title".into(), json!(title));
    for (k, v) in [
        ("platform", &platform),
        ("desc", &desc),
        ("game", &game),
        ("label", &label),
    ] {
        if !v.is_empty() {
            payload.insert(k.into(), json!(v));
        }
    }
    if let Some(p) = percent {
        payload.insert("percent".into(), json!(p));
    }
    if let Some(s) = &style_arg {
        payload.insert("style".into(), json!(s));
    }
    if let Some(ic) = get("--icon") {
        payload.insert("icon".into(), json!(ic));
    }
    if let Some(pos) = get("--position") {
        payload.insert("position".into(), json!(pos));
    }
    if let Some(sc) = get("--scale") {
        if let Ok(n) = sc.parse::<f64>() {
            payload.insert("scale".into(), json!(n));
        }
    }
    if let Some(shot) = get("--screenshot") {
        payload.insert("screenshot".into(), json!(shot != "0" && !shot.eq_ignore_ascii_case("false")));
    }
    let request = Value::Object(payload);
    if let Some(resp) = crate::bridge::send_local(&request.to_string()) {
        if resp.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
            return Some(());
        }
    }

    // 2) 管家没在运行：本进程独立弹一次（约 9 秒后退出）
    let style = match style_arg.as_deref() {
        Some(s) if !s.eq_ignore_ascii_case("auto") => toast::Style::parse(s),
        Some(_) => toast::Style::for_platform(&platform),
        None => toast::Style::Wow,
    };
    let icon = get("--icon").and_then(|p| std::fs::read(p).ok());
    let shot_dir = Some(shots::game_dir(if game.trim().is_empty() {
        if platform.is_empty() {
            shots::FALLBACK_GAME
        } else {
            &platform
        }
    } else {
        &game
    }));
    let position = get("--position").unwrap_or_else(|| "bottom-right".to_string());
    let scale = get("--scale").and_then(|s| s.parse::<f32>().ok()).unwrap_or(1.0);
    toast::show(toast::ToastRequest {
        title,
        desc,
        label,
        percent,
        icon,
        position,
        scale,
        style,
        shot_dir,
    });
    // 首次弹出需要加载贴图 / 字体（约 1 秒），再加上 5.75 秒动画，留足余量
    std::thread::sleep(std::time::Duration::from_millis(9000));
    Some(())
}

fn main() -> eframe::Result<()> {
    // 命令行推送成就（不启动主界面）
    if run_ach_toast_cli().is_some() {
        return Ok(());
    }
    // 开发 / 诊断：设置环境变量 PCM_TOAST_DEMO=1 时只弹一次成就弹窗演示后退出，不启动主界面
    // 可用 PCM_TOAST_STYLE=xbox|playstation|steam|nintendo|wow 选择样式；PCM_TOAST_SHOT_DIR 指定截图目录
    if std::env::var_os("PCM_TOAST_DEMO").is_some() {
        crate::log::init(&backend::resolve_user_data_dir());
        let style = std::env::var("PCM_TOAST_STYLE")
            .map(|s| toast::Style::parse(&s))
            .unwrap_or(toast::Style::Wow);
        let shot = std::env::var_os("PCM_TOAST_SHOT_DIR").map(std::path::PathBuf::from);
        toast::preview("bottom-center", 1.0, style, shot);
        let wait_ms = std::env::var("PCM_TOAST_DEMO_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(9000);
        std::thread::sleep(std::time::Duration::from_millis(wait_ms));
        return Ok(());
    }
    #[cfg(windows)]
    if !acquire_single_instance() {
        return Ok(());
    }
    // 屏保/录制类工具（如 sandbox 环境）可通过环境变量追加 WebView 参数；原生版不需要任何浏览器参数
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("PC Game Master")
        .with_inner_size([1280.0, 720.0])
        .with_min_inner_size([960.0, 540.0])
        .with_app_id("com.wangzong.pcgamemaster");
    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "PC Game Master",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
