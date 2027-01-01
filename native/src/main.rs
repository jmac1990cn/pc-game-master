//! PC Game Master —— 原生 Rust (egui/eframe) 界面版。
//!
//! 后端业务模块直接复用 `../src-tauri/src` 里的纯 Rust 实现（扫描/启动/时长/元数据/DLC/音频/前台激活等），
//! 不再启动 WebView2；界面全部由 egui 立即模式绘制，整程序常驻内存约几十 MB。

#![windows_subsystem = "windows"]

mod app;
mod backend;
mod images;
mod modals;
mod padwake;
mod shots;
mod theme;
mod toast;
mod update;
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

fn main() -> eframe::Result<()> {
    // 自动更新助手模式：由旧版本以 `--apply-update <原程序路径>` 启动，
    // 等待旧进程退出后把自身覆盖到原程序位置并重新启动，不打开界面
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|s| s == "--apply-update").unwrap_or(false) {
        let target = args.get(2).cloned().unwrap_or_default();
        update::run_apply_update(&target);
    }
    // 开发 / 诊断：设置环境变量 PCM_TOAST_DEMO=1 时只弹一次成就弹窗演示后退出，不启动主界面
    // 可用 PCM_TOAST_STYLE=xbox|playstation|steam|nintendo|wow 选择样式；PCM_TOAST_SHOT_DIR 指定截图目录
    if std::env::var_os("PCM_TOAST_DEMO").is_some() {
        crate::log::init(&backend::resolve_user_data_dir());
        let style = std::env::var("PCM_TOAST_STYLE")
            .map(|s| toast::Style::parse(&s))
            .unwrap_or(toast::Style::Wow);
        let shot = std::env::var_os("PCM_TOAST_SHOT_DIR").map(std::path::PathBuf::from);
        let opacity = std::env::var("PCM_TOAST_OPACITY")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .map(|v| (v / 100.0).clamp(0.0, 1.0))
            .unwrap_or(1.0);
        toast::preview("bottom-center", 1.0, style, shot, opacity);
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
        // 走 DXGI/DX12（wgpu），不用 OpenGL：OpenGL 无边框全屏在虚拟显示器上串流会白屏闪烁
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    eframe::run_native(
        "PC Game Master",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
