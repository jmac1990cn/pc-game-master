//! PC Game Master —— Tauri 2 重写版（复用原 Electron 版渲染层）。
//!
//! 入口职责：
//!   1. 解析用户数据目录（%APPDATA%\PC Game Master，兼容旧版「游戏管家」目录自动迁移）
//!   2. 注册自定义协议 `pcm`，把 userData 下的本地图片提供给 WebView（替代 file://）
//!   3. 初始化配置存储 + 运行时状态，注册全部 Tauri 命令

mod audio;
mod autostart;
mod commands;
mod dlc;
mod games;
mod launcher;
mod log;
mod metadata;
mod netfetch;
mod platform;
mod playtime;
mod procs;
mod registry;
mod savesdir;
mod scanner;
mod state;
mod steamlaunch;
mod store;
mod vdf;
mod winfocus;

use state::AppState;
use std::path::{Path, PathBuf};
use tauri::Manager;

use crate::log::log as write_log;

/// 用户数据目录：%APPDATA%\PC Game Master（与 Electron 版 productName 同名目录，老配置直接复用）
fn resolve_user_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let new_dir = base.join("PC Game Master");
    let old_dir = base.join("游戏管家");
    // 改名迁移：老版本「游戏管家」→「PC Game Master」
    if old_dir.exists() && !new_dir.exists() && std::fs::rename(&old_dir, &new_dir).is_ok() {
        // 迁移成功
    }
    let _ = std::fs::create_dir_all(&new_dir);
    new_dir
}

fn mime_for(path: &str) -> Option<&'static str> {
    let ext = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        _ => return None,
    })
}

/// 自定义协议 pcm 的处理函数：从 `http://pcm.localhost/<编码后的绝对路径>` 读取本地图片。
/// 仅放行图片扩展名，防止渲染层借协议读取任意文件。
fn serve_asset(request: &tauri::http::Request<Vec<u8>>) -> tauri::http::Response<Vec<u8>> {
    let not_found = || {
        tauri::http::Response::builder()
            .status(404)
            .header("Access-Control-Allow-Origin", "*")
            .body(Vec::new())
            .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
    };
    let raw = request.uri().path().trim_start_matches('/');
    let decoded = games::percent_decode(raw);
    if decoded.is_empty() || decoded.contains("..") {
        return not_found();
    }
    let Some(mime) = mime_for(&decoded) else {
        return not_found();
    };
    match std::fs::read(&decoded) {
        Ok(bytes) => tauri::http::Response::builder()
            .status(200)
            .header("Content-Type", mime)
            .header("Cache-Control", "no-cache")
            .header("Access-Control-Allow-Origin", "*")
            .body(bytes)
            .unwrap_or_else(|_| not_found()),
        Err(_) => not_found(),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // 重复启动：把已有主窗口带回前台（与原版 second-instance 一致）
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.unminimize();
                let _ = win.show();
                let _ = win.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .register_uri_scheme_protocol(games::ASSET_SCHEME, |_ctx, request| serve_asset(&request))
        .setup(|app| {
            let user_data = resolve_user_data_dir();
            log::init(&user_data);
            write_log(
                "app",
                &format!(
                    "启动 PC Game Master v{} userData={}",
                    env!("CARGO_PKG_VERSION"),
                    user_data.display()
                ),
            );
            let store = store::Store::init(user_data);
            let state = AppState::new(store);
            let count = state.refresh_cache(true).len();
            write_log("scan", &format!("启动扫描完成，共 {} 款游戏", count));
            // 开机自启跟随已保存设置
            let open_at_login = state
                .store
                .get_settings()
                .get("openAtLogin")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            autostart::apply_login_item(open_at_login);
            app.manage(state);
            // 启动即后台把英文名换成中文，并补全缺失图片
            commands::warm_metadata(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { .. } = event {
                // 与 Electron 版 before-quit 一致：退出前还原音频并结束未完成的时长会话（manual 结算、关修改器）
                let _ = window;
                commands::before_exit();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::games_scan,
            commands::games_get,
            commands::game_launch,
            commands::game_save_dirs,
            commands::game_open_save_dir,
            commands::game_search_save_online,
            commands::game_set_config,
            commands::game_add_manual,
            commands::game_remove,
            commands::dialog_select_image,
            commands::dialog_select_exe,
            commands::dialog_select_folder,
            commands::settings_get,
            commands::settings_set,
            commands::window_toggle_fullscreen,
            commands::window_set_fullscreen,
            commands::shell_open_folder,
            commands::shell_open_external,
            commands::metadata_query,
            commands::metadata_library,
            commands::metadata_localize_now,
            commands::metadata_stats,
            commands::metadata_search_backgrounds,
            commands::folder_scan,
            commands::game_add_games,
            commands::game_hide,
            commands::game_unhide,
            commands::game_hidden_list,
            commands::game_dlc,
            commands::game_set_dlc_manual,
            commands::app_memory_info,
            commands::app_trim_memory,
            commands::power_restart,
            commands::power_quit,
            commands::power_shutdown,
            commands::power_cancel_shutdown,
            commands::audio_list,
            commands::audio_apply,
        ])
        .run(tauri::generate_context!())
        .expect("error while running PC Game Master");
}
