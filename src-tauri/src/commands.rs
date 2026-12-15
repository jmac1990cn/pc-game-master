//! Tauri 命令：与 renderer/api.js 一一对应（即原 Electron preload.js 暴露的 window.api 全部方法）。
//!
//! 已实现全部阶段 1/2 模块：设置 / 单游戏配置（Steam 启动项双向同步 + 远程背景下载）/ 手动添加删除批量添加 /
//! 隐藏恢复 / 文件对话框 / 全屏 / 打开目录与链接 / 电源菜单 / 存档目录探测与一键打开 / 存档位置在线查询 /
//! 多平台扫描 / 游戏启动（平台客户端就绪等待 + 修改器联动 + 提权 + 音频通道切换与守护 + 前台激活）/
//! 游玩会话（Steam localconfig 时长 + 本地计时 + 退出累计时长 + 关闭修改器 + 恢复窗口大屏 + 音频还原）/
//! 元数据抓取与中文名后台本地化（Steam 商店 API + Steam CDN 图片缓存）/ DLC 查询（Steam manifest + 商店清单 +
//! Epic manifests + 本地缓存）/ 音频设备枚举与切换 / 内存统计与释放 / 开机自启。

use crate::audio;
use crate::autostart;
use crate::dlc;
use crate::games::{self, vstr};
use crate::launcher;
use crate::log::log;
use crate::metadata;
use crate::netfetch;
use crate::platform;
use crate::playtime;
use crate::savesdir;
use crate::state::AppState;
use crate::winfocus;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

/* ----------------------------- 小工具 ----------------------------- */

#[cfg(windows)]
fn hidden_cmd(program: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut c = std::process::Command::new(program);
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

#[cfg(not(windows))]
fn hidden_cmd(program: &str) -> std::process::Command {
    std::process::Command::new(program)
}

fn now_ms() -> i64 {
    chrono::Local::now().timestamp_millis()
}

fn memory_info_json() -> Value {
    let (main_mb, renderer_mb, gpu_mb, total_mb) = crate::procs::memory_info(std::process::id());
    json!({ "mainMB": main_mb, "rendererMB": renderer_mb, "gpuMB": gpu_mb, "totalMB": total_mb })
}

fn local_url_or_null(v: Option<&str>) -> Value {
    match v.filter(|s| !s.is_empty()) {
        Some(s) => json!(games::to_local_url(s)),
        None => Value::Null,
    }
}

/* ----------------------------- 游戏库 ----------------------------- */

/// 全量重新扫描（界面「⟳ 刷新」按钮）
#[tauri::command]
pub fn games_scan(app: AppHandle, state: State<'_, AppState>) -> Value {
    let list = state.refresh_cache(true);
    log("scan", &format!("全量扫描完成，共 {} 款游戏", list.len()));
    // 后台中文化 + 补图完成后推送 games:updated
    warm_metadata(app);
    json!(list)
}

#[tauri::command]
pub fn games_get(state: State<'_, AppState>) -> Value {
    let last = state.last_games.lock().unwrap();
    if last.is_empty() {
        drop(last);
        let list = state.build_games();
        *state.last_games.lock().unwrap() = list.clone();
        return json!(list);
    }
    json!(last.clone())
}

/// 启动游戏：音频通道 → 平台客户端就绪 → 启动（含修改器联动）→ 清理内存/最小化 → 会话计时 → 前台激活。
/// 耗时部分放在 spawn_blocking 里执行，避免平台就绪等待（可能几十秒）卡住界面线程。
#[tauri::command]
pub async fn game_launch(app: AppHandle, state: State<'_, AppState>, id: String, args: Option<String>) -> Result<Value, String> {
    let Some(game) = state.find_game(&id) else {
        return Ok(json!({ "ok": false, "message": "未找到该游戏" }));
    };
    let settings = state.store.get_settings();
    let platform_id = vstr(&game, "platform");
    let start_platform_first = settings
        .get("startPlatformFirst")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let focus_on_launch = settings
        .get("focusGameOnLaunch")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let trainer_flag = if vstr(&game, "trainer").is_empty() { "无" } else { "有" };

    // 0) 音频通道：按该游戏的配置切换系统默认输出（结束后自动还原）
    apply_game_audio(&app, &game);

    let app_for_task = app.clone();
    let platform_for_task = platform_id.clone();
    let settings_for_task = settings.clone();
    let game_for_task = game.clone();
    let args_for_task = args.clone();

    let joined = tauri::async_runtime::spawn_blocking(move || {
        // 平台客户端没在运行 → 先把平台拉起来再启动游戏
        // （Epic / 战网 / 育碧 / Xbox 的游戏强依赖客户端鉴权与 DRM，客户端没开会黑屏或自退）
        if start_platform_first && platform::needs_platform(&platform_for_task) {
            let label = platform::label_of(&platform_for_task);
            let _ = app_for_task.emit("launch:status", format!("正在检查 {} 客户端…", label));
            let p = platform::ensure_running(&platform_for_task, &settings_for_task, |msg| {
                let _ = app_for_task.emit("launch:status", msg.to_string());
            });
            if p.started {
                log("launch", &format!("{} 客户端已拉起", label));
            }
            if !p.ok {
                log("launch", &format!("{} 客户端准备未成功：{}", label, p.message));
            }
            if !p.message.is_empty() && !p.already_running {
                let _ = app_for_task.emit("launch:status", p.message.clone());
            }
        }
        launcher::launch_game(&game_for_task, args_for_task.as_deref())
    })
    .await;

    let r = match joined {
        Ok(r) => r,
        Err(e) => launcher::LaunchResult {
            ok: false,
            message: format!("启动任务执行失败：{}", e),
            elevated: false,
        },
    };
    log(
        "launch",
        &format!(
            "游戏={} 修改器={} 结果={} {}",
            id,
            trainer_flag,
            if r.ok { "ok" } else { "fail" },
            r.message
        ),
    );
    if !r.ok {
        // 没启动成功就把音频还回去
        restore_audio(Some(&app), "已切回默认音频通道");
        return Ok(json!({ "ok": r.ok, "message": r.message, "elevated": r.elevated }));
    }

    state.store.touch_last_played(&id, now_ms());
    let _ = state.refresh_cache(false);
    let _ = app.emit("games:updated", ());

    // 游玩会话：退出时累计时长 + 联动关闭修改器 + 恢复窗口与音频
    let app_end = app.clone();
    let game_end = game.clone();
    playtime::begin_session(&game, move |rec| {
        on_session_end(&app_end, &game_end, &rec);
    });

    // 游戏窗口出现后自动激活到最前
    if focus_on_launch {
        let f = winfocus::focus_game_window(&game);
        if f.ok {
            log(
                "launch",
                &format!(
                    "游戏窗口前台激活已排入 游戏={} 等待上限={}s 候选进程名={}",
                    id,
                    f.wait_ms / 1000,
                    f.names.len()
                ),
            );
        } else if f.skipped {
            log("launch", &format!("前台激活跳过（{}）游戏={}", f.reason, id));
        }
    }

    // 启动成功后按设置释放内存 / 最小化窗口，把资源让给游戏
    trim_memory(&app, false, None);
    // 游戏运行期间守护「指定音频通道」：切桌面 / 系统改默认都不该把它带走
    start_audio_guard(app.clone());

    Ok(json!({ "ok": r.ok, "message": r.message, "elevated": r.elevated }))
}

/* ----------------------------- 音频通道联动（原 main.js applyGameAudio / 守护 / 还原） ----------------------------- */

#[derive(Clone)]
struct AudioSessionInfo {
    game_id: String,
    want: String,
    restore_to: Option<String>,
    corrections: u32,
}

static AUDIO_SESSION: Mutex<Option<AudioSessionInfo>> = Mutex::new(None);
static AUDIO_GUARD_GEN: AtomicU64 = AtomicU64::new(0);
const AUDIO_GUARD_MS: u64 = 60 * 1000;
const AUDIO_GUARD_MAX_FIX: u32 = 3;

fn audio_label(list: &audio::AudioList, id: &str) -> String {
    list.devices.iter().find(|d| d.id == id).map(|d| d.name.clone()).unwrap_or_else(|| id.to_string())
}

/// 启动前把系统默认输出切到该游戏指定的通道。
/// 目标设备已不可用 / 本来就是当前设备时不做切换（后者仍登记还原目标）。
fn apply_game_audio(app: &AppHandle, game: &Value) {
    let Some(state) = app.try_state::<AppState>() else { return };
    let settings = state.store.get_settings();
    if settings.get("switchAudioOnLaunch").and_then(|v| v.as_bool()) == Some(false) {
        return;
    }
    let want = vstr(game, "audioDevice");
    if want.is_empty() {
        return;
    }
    let list = audio::list_devices(false);
    if !list.ok {
        return;
    }
    let game_id = vstr(game, "id");
    if !list.devices.iter().any(|d| d.id == want) {
        let _ = app.emit("launch:status", "该游戏指定的音频通道当前不可用，保持系统设置");
        log("audio", &format!("指定通道不可用，跳过切换 游戏={}", game_id));
        return;
    }
    let settings_default = vstr(&settings, "defaultAudioDevice");
    let settings_default_valid = !settings_default.is_empty()
        && list.devices.iter().any(|d| d.id == settings_default);

    if list.default_device.as_deref() == Some(want.as_str()) {
        let to = if settings_default_valid && settings_default != want {
            Some(settings_default.clone())
        } else {
            None
        };
        log(
            "audio",
            &format!(
                "系统默认已是游戏通道「{}」，仅登记还原目标={}",
                audio_label(&list, &want),
                to.as_deref().map(|x| audio_label(&list, x)).unwrap_or_else(|| "-".into())
            ),
        );
        *AUDIO_SESSION.lock().unwrap() = Some(AudioSessionInfo {
            game_id,
            want,
            restore_to: to,
            corrections: 0,
        });
        return;
    }

    let fallback = if settings_default_valid {
        Some(settings_default)
    } else {
        list.default_device.clone()
    };

    let _ = app.emit("launch:status", format!("正在切换音频到「{}」…", audio_label(&list, &want)));
    let r = audio::set_default(&want);
    if !r.ok {
        let _ = app.emit("launch:status", "音频通道切换失败，继续启动游戏");
        log("audio", &format!("切换失败，放弃 游戏={}", game_id));
        return;
    }
    *AUDIO_SESSION.lock().unwrap() = Some(AudioSessionInfo {
        game_id: game_id.clone(),
        want: want.clone(),
        restore_to: fallback.clone(),
        corrections: 0,
    });
    log(
        "audio",
        &format!(
            "切到「{}」（游戏 {}），结束后还原到「{}」",
            audio_label(&list, &want),
            game_id,
            fallback.as_deref().map(|x| audio_label(&list, x)).unwrap_or_else(|| "-".into())
        ),
    );
}

fn stop_audio_guard() {
    AUDIO_GUARD_GEN.fetch_add(1, Ordering::SeqCst);
}

/// 游戏运行期间的音频守护：每 60 秒检查系统默认输出是否仍在游戏指定通道上，
/// 漂走了就切回来（最多纠正 3 次，尊重用户手动改动）。
fn start_audio_guard(app: AppHandle) {
    let sess = AUDIO_SESSION.lock().unwrap().clone();
    let Some(sess) = sess else { return };
    if sess.want.is_empty() {
        return;
    }
    stop_audio_guard();
    let gen = AUDIO_GUARD_GEN.load(Ordering::SeqCst);
    let _ = std::thread::Builder::new().name("audio-guard".into()).spawn(move || loop {
        let ticks = AUDIO_GUARD_MS / 1000;
        for _ in 0..ticks {
            if AUDIO_GUARD_GEN.load(Ordering::SeqCst) != gen {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        if AUDIO_GUARD_GEN.load(Ordering::SeqCst) != gen {
            return;
        }
        let same_session = |s: &Option<AudioSessionInfo>| {
            s.as_ref().map(|x| x.game_id == sess.game_id && x.want == sess.want).unwrap_or(false)
        };
        if !same_session(&AUDIO_SESSION.lock().unwrap()) {
            return;
        }
        let Some(active) = playtime::get_active_session() else { return };
        if active.game_id != sess.game_id {
            return;
        }
        if !active.seen {
            continue;
        }
        let list = audio::list_devices(true);
        if !list.ok {
            continue;
        }
        if !same_session(&AUDIO_SESSION.lock().unwrap()) {
            return;
        }
        if !list.devices.iter().any(|d| d.id == sess.want) {
            log("audio", "守护：指定通道已不可用，停止守护");
            return;
        }
        if list.default_device.as_deref() == Some(sess.want.as_str()) {
            continue;
        }
        // 次数判断与自增放在同一把锁里
        let corrections = {
            let mut guard = AUDIO_SESSION.lock().unwrap();
            match guard.as_mut() {
                Some(s) if s.game_id == sess.game_id && s.want == sess.want => {
                    if s.corrections >= AUDIO_GUARD_MAX_FIX {
                        None
                    } else {
                        s.corrections += 1;
                        Some(s.corrections)
                    }
                }
                _ => return,
            }
        };
        let Some(n) = corrections else {
            log(
                "audio",
                &format!("守护：已纠正 {} 次，停止守护（尊重手动改动）", AUDIO_GUARD_MAX_FIX),
            );
            return;
        };
        let _ = audio::set_default(&sess.want);
        let want_label = list
            .devices
            .iter()
            .find(|d| d.id == sess.want)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| sess.want.clone());
        let old_label = list
            .default_device
            .as_deref()
            .map(|id| audio_label(&list, id))
            .unwrap_or_else(|| "-".into());
        log(
            "audio",
            &format!(
                "守护：默认输出漂到「{}」，已切回「{}」（第 {} 次）",
                old_label, want_label, n
            ),
        );
        let _ = app.emit("launch:status", format!("默认音频被改走，已切回「{}」", want_label));
    });
}

/// 本次会话结束，把系统默认输出还原到启动前记下的设备
fn restore_audio(app: Option<&AppHandle>, msg: &str) {
    stop_audio_guard();
    let sess = match AUDIO_SESSION.lock().unwrap().take() {
        Some(s) => s,
        None => return,
    };
    let Some(to) = sess.restore_to else { return };
    let r = audio::set_default(&to);
    if r.ok {
        if let Some(a) = app {
            let _ = a.emit("launch:status", msg);
        }
    }
    log(
        "audio",
        &format!("还原默认输出 游戏={} {}", sess.game_id, if r.ok { "ok" } else { "fail" }),
    );
}

/// 应用退出前收尾：停音频守护、还原音频通道、结束游玩会话（会关闭修改器）
pub fn before_exit() {
    stop_audio_guard();
    let to = AUDIO_SESSION.lock().unwrap().take().and_then(|s| s.restore_to);
    if let Some(to) = to {
        let _ = audio::set_default(&to);
        log("audio", "管家退出，已还原默认输出");
    }
    playtime::end_session();
}

/* ----------------------------- 内存清理（原 main.js trimMemory） ----------------------------- */

fn trim_memory(app: &AppHandle, force: bool, minimize: Option<bool>) {
    let Some(state) = app.try_state::<AppState>() else { return };
    let settings = state.store.get_settings();
    let do_trim = force || settings.get("trimMemory").and_then(|v| v.as_bool()) != Some(false);
    let minimize = minimize.unwrap_or_else(|| {
        settings.get("minimizeOnLaunch").and_then(|v| v.as_bool()) != Some(false)
    });
    if do_trim && minimize {
        let _ = app.emit("memory:trim", ());
    }
    if minimize {
        // 稍等一下让游戏窗口先抢到前台焦点，再把本窗口收起来
        let app2 = app.clone();
        let _ = std::thread::Builder::new().name("trim-minimize".into()).spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            if let Some(win) = app2.get_webview_window("main") {
                let _ = win.minimize();
            }
        });
    }
}

/* ----------------------------- 后台元数据预热（原 main.js localizeInBackground / enrichInBackground） ----------------------------- */

const NAME_MISS_TTL_MS: i64 = 2 * 60 * 1000;

static LOCALIZING: AtomicBool = AtomicBool::new(false);
static ENRICHING: AtomicBool = AtomicBool::new(false);

fn name_miss() -> &'static Mutex<HashMap<String, i64>> {
    static MAP: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn last_localize_slot() -> &'static Mutex<Value> {
    static SLOT: OnceLock<Mutex<Value>> = OnceLock::new();
    SLOT.get_or_init(|| {
        Mutex::new(json!({
            "at": 0, "updated": 0, "total": 0, "missing": 0, "networkOk": true
        }))
    })
}

fn get_last_localize() -> Value {
    last_localize_slot().lock().unwrap().clone()
}

fn set_last_localize(v: Value) {
    *last_localize_slot().lock().unwrap() = v;
}

fn miss_recently(appid: &str) -> bool {
    let now = now_ms();
    let mut map = name_miss().lock().unwrap();
    if let Some(&t) = map.get(appid) {
        if now - t > NAME_MISS_TTL_MS {
            map.remove(appid);
            return false;
        }
        return true;
    }
    false
}

/// 后台把英文名换成中文；网络失败不做长期缓存（2 分钟后自动重试）
fn localize_in_background(app: &AppHandle, force: bool) -> Value {
    if LOCALIZING.swap(true, Ordering::SeqCst) {
        return get_last_localize();
    }
    let result = (|| -> Value {
        if force {
            name_miss().lock().unwrap().clear();
        }
        let Some(state) = app.try_state::<AppState>() else {
            return get_last_localize();
        };
        let games_list = state.last_games.lock().unwrap().clone();
        let targets: Vec<(String, String)> = games_list
            .iter()
            .filter_map(|g| {
                let appid = vstr(g, "appid");
                if appid.is_empty() {
                    return None;
                }
                if !force && miss_recently(&appid) {
                    return None;
                }
                Some((appid, vstr(g, "name")))
            })
            .collect();
        if targets.is_empty() {
            return get_last_localize();
        }
        let r = metadata::localize_names(&state.store, &targets, force);
        let now = now_ms();
        {
            let mut map = name_miss().lock().unwrap();
            for a in &r.missing {
                map.insert(a.clone(), now);
            }
        }
        let last = json!({
            "at": now,
            "updated": r.updated,
            "total": if r.total > 0 { r.total } else { targets.len() },
            "missing": r.missing.len(),
            "networkOk": r.network_ok
        });
        set_last_localize(last.clone());
        if r.updated > 0 {
            let _ = state.refresh_cache(false);
            let _ = app.emit("games:updated", ());
        }
        last
    })();
    LOCALIZING.store(false, Ordering::SeqCst);
    result
}

/// 后台把封面/背景/徽标抓到本地缓存目录（串行 + 150ms 间隔）
fn enrich_in_background(app: &AppHandle) {
    if ENRICHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let result = (|| {
        let Some(state) = app.try_state::<AppState>() else { return };
        let settings = state.store.get_settings();
        if settings.get("cacheImages").and_then(|v| v.as_bool()) == Some(false) {
            return;
        }
        let games_list = state.last_games.lock().unwrap().clone();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut todo: Vec<(String, String, String)> = Vec::new();
        for g in &games_list {
            let appid = vstr(g, "appid");
            if appid.is_empty() || !seen.insert(appid.clone()) {
                continue;
            }
            if metadata::needs_local_image(&state.store, &appid) {
                todo.push((appid, vstr(g, "id"), vstr(g, "name")));
            }
        }
        if todo.is_empty() {
            return;
        }
        for (appid, id, _name) in &todo {
            let asset_dir = state.store.resolve_assets_dir(id);
            let _ = metadata::fetch_and_store(&state.store, appid, false, Some(asset_dir));
            std::thread::sleep(Duration::from_millis(150));
        }
        let _ = state.refresh_cache(false);
        let _ = app.emit("games:updated", ());
    })();
    let _ = result;
    ENRICHING.store(false, Ordering::SeqCst);
}

/// 启动/刷新后后台预热：先中文化名字，再补全缺失的封面/背景/徽标
pub fn warm_metadata(app: AppHandle) {
    let _ = std::thread::Builder::new().name("metadata-warm".into()).spawn(move || {
        let r = localize_in_background(&app, false);
        log(
            "metadata",
            &format!(
                "后台中文化：更新 {} / 共 {}，缺失 {}，networkOk={}",
                r.get("updated").and_then(|v| v.as_i64()).unwrap_or(0),
                r.get("total").and_then(|v| v.as_i64()).unwrap_or(0),
                r.get("missing").and_then(|v| v.as_i64()).unwrap_or(0),
                r.get("networkOk").and_then(|v| v.as_bool()).unwrap_or(false)
            ),
        );
        enrich_in_background(&app);
    });
}

/* ----------------------------- 游玩会话收尾（原 main.js onSessionEnd） ----------------------------- */

fn refresh_cache_no_emit(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        let _ = state.refresh_cache(false);
    }
}

/// 游戏进程结束后：把窗口从最小化恢复、让渲染层重建图片/网格，并切回大屏模式。
/// 在 playtime 会话结束（onEnd）时调用——此时游戏进程已退出，恢复不会抢占前台。
fn restore_after_game(app: &AppHandle) {
    // 1) 渲染层重建（还原此前卸掉的封面/背景；未卸过则为空操作）
    let _ = app.emit("memory:restore", ());

    // 2) 把窗口从最小化恢复并置前（游戏已结束，不会抢游戏焦点）
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }

    // 3) 切回大屏模式（用户要求：游戏结束后恢复大屏）
    let restore_big = app
        .try_state::<AppState>()
        .map(|st| {
            st.store
                .get_settings()
                .get("restoreBigScreenOnExit")
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
        })
        .unwrap_or(true);
    if restore_big {
        if let Some(st) = app.try_state::<AppState>() {
            st.store.set_settings(&json!({ "mode": "fullscreen" }));
        }
        let _ = app.emit("window:toBigScreen", ());
    }
}

/// 游玩会话结束（进程退出 / 被新会话顶替 / 管家退出）时的收尾：
/// 累计游玩时长、联动关闭修改器、还原音频、刷新界面、恢复窗口与大屏。
///   exited / manual / timeout —— 游戏确实不在跑了：还原音频 + 恢复窗口与大屏；
///   superseded —— 又启动了别的游戏：音频与窗口交给新会话，什么都不动；
///   never-started / undetectable —— 从没确认到游戏进程：只还原音频，不动窗口，避免把全屏游戏顶到桌面。
fn on_session_end(app: &AppHandle, game: &Value, rec: &playtime::SessionRecord) {
    if rec.counted {
        if let Some(state) = app.try_state::<AppState>() {
            state.store.add_playtime(&vstr(game, "id"), rec.ms, rec.start_at);
        }
    }

    // 游戏结束（含被新游戏顶替）→ 关闭本场联动的修改器，不留残留进程。
    // 放在最前：superseded 时旧游戏会话已结束、其修改器也要随之关掉，不能 early-return 漏掉。
    let trainer = vstr(game, "trainer");
    if !trainer.is_empty() {
        let _ = launcher::terminate_trainer(&trainer);
    }

    if rec.reason == "superseded" {
        return; // 新会话已接管，别把它的窗口 / 通道切回去
    }

    restore_audio(Some(app), "已切回默认音频通道");

    let started = matches!(rec.reason.as_str(), "exited" | "manual" | "timeout");
    if !started {
        let _ = app.emit("launch:status", "没有检测到游戏进程，音频已还回默认通道");
        refresh_cache_no_emit(app);
        let _ = app.emit("games:updated", ());
        return;
    }

    refresh_cache_no_emit(app);
    restore_after_game(app);
    if !trainer.is_empty() {
        let _ = app.emit("launch:status", "已联动关闭修改器");
    }
    let _ = app.emit("games:updated", ());
}

/* ----------------------------- 存档目录 ----------------------------- */

#[tauri::command]
pub fn game_save_dirs(state: State<'_, AppState>, id: String) -> Value {
    let Some(game) = state.find_game(&id) else {
        return json!({ "ok": false, "message": "未找到该游戏", "dirs": [] });
    };
    let dirs = savesdir::find_save_dirs(&game);
    let custom = game
        .get("saveDir")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| json!(s))
        .unwrap_or(Value::Null);
    json!({ "ok": true, "dirs": dirs, "custom": custom })
}

#[tauri::command]
pub fn game_open_save_dir(app: AppHandle, state: State<'_, AppState>, id: String, target: Option<String>) -> Value {
    let Some(game) = state.find_game(&id) else {
        return json!({ "ok": false, "message": "未找到该游戏" });
    };
    let mut dir = target.unwrap_or_default();
    if dir.is_empty() {
        // 不传 path 时打开该游戏探测到的第一个存在的存档目录
        let dirs = savesdir::find_save_dirs(&game);
        match dirs.into_iter().find(|d| d.exists) {
            Some(hit) => dir = hit.path,
            None => return json!({ "ok": false, "message": "未找到存档目录，可在「管理」里手动指定" }),
        }
    }
    if !Path::new(&dir).exists() {
        return json!({ "ok": false, "message": format!("目录不存在：{}", dir) });
    }
    match app.opener().open_path(&dir, None::<&str>) {
        Ok(_) => json!({ "ok": true, "path": dir }),
        Err(e) => json!({ "ok": false, "message": format!("打开失败：{}", e) }),
    }
}

/// 存档位置在线查询：SteamDB（有 appid 直接开详情页，否则站内搜索）或 Bing 兜底
#[tauri::command]
pub fn game_search_save_online(app: AppHandle, state: State<'_, AppState>, id: String, engine: Option<String>) -> Value {
    let game = state
        .find_game(&id)
        .or_else(|| state.store.get_manual_games().into_iter().find(|g| vstr(g, "id") == id));
    let Some(game) = game else {
        return json!({ "ok": false, "message": "未找到该游戏" });
    };
    let mut term = vstr(&game, "nameEn").trim().to_string();
    if term.is_empty() {
        term = vstr(&game, "name").trim().to_string();
    }
    if term.is_empty() {
        return json!({ "ok": false, "message": "该游戏没有可用名称，无法查询" });
    }
    let appid = vstr(&game, "appid").trim().to_string();
    let q = games::percent_encode_path(&term.replace(' ', "%20")).replace("%25", "%");
    let (url, used_engine) = if engine.as_deref() == Some("search") {
        (format!("https://www.bing.com/search?q={}+save+game+file+location", q), "search")
    } else if !appid.is_empty() && appid.chars().all(|c| c.is_ascii_digit()) {
        (format!("https://steamdb.info/app/{}/", appid), "steamdb")
    } else {
        (format!("https://steamdb.info/search/?a=app&q={}", q), "steamdb")
    };
    match app.opener().open_url(&url, None::<&str>) {
        Ok(_) => json!({ "ok": true, "term": term, "url": url, "engine": used_engine }),
        Err(e) => json!({ "ok": false, "message": format!("打开浏览器失败：{}", e) }),
    }
}

/* ----------------------------- 单游戏配置 ----------------------------- */

#[tauri::command]
pub async fn game_set_config(state: State<'_, AppState>, id: String, patch: Value) -> Result<Value, String> {
    Ok(game_set_config_inner(state, id, patch).await)
}

async fn game_set_config_inner(state: State<'_, AppState>, id: String, patch: Value) -> Value {
    let mut next = patch.as_object().cloned().unwrap_or_default();
    // 界面上的控制字段（是否顺带写回 Steam），不落进配置文件
    let want_sync_steam = next.remove("syncSteam").and_then(|v| v.as_bool()).unwrap_or(false);
    // Steam 启动项同步要用 patch 里本次提交的值（没有则回退到已保存的配置）
    let patch_launch_args = next.get("launchArgs").cloned();
    // Steam 平台游戏 id 即 appid（steam:<appid>）：补全 appid 只对其它平台生效，避免误填把 Steam 游戏资料换成另一款
    if let Some(rest) = id.strip_prefix("steam:") {
        if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) && next.contains_key("appid") {
            next.insert("appid".to_string(), json!(rest));
        }
    }
    let patch_appid = next.get("appid").cloned();

    let assets_dir = state.store.resolve_assets_dir(&id);

    // 远程背景图（来自 SteamGridDB 等）：下载到该游戏的资源目录
    if let Some(Value::String(url)) = next.remove("customBackgroundUrl") {
        if !url.is_empty() {
            let low = url.to_ascii_lowercase();
            let ext = if low.contains(".png?") || low.ends_with(".png") {
                ".png"
            } else if low.contains(".webp?") || low.ends_with(".webp") {
                ".webp"
            } else {
                ".jpg"
            };
            let dest = assets_dir.join(format!("background{}", ext));
            let url_clone = url.clone();
            let dest_clone = dest.clone();
            let ok = tauri::async_runtime::spawn_blocking(move || {
                netfetch::download_to(&url_clone, &dest_clone, 30_000)
            })
            .await
            .unwrap_or(false);
            if ok {
                next.insert("customBackground".to_string(), json!(dest.to_string_lossy().to_string()));
            }
        }
    }

    // 本地背景图 / 封面：复制到该游戏的资源目录（userData/assets/<id>/），原图移动后不失效
    for (field, prefix) in [("customBackground", "background"), ("customCover", "cover")] {
        if let Some(Value::String(src)) = next.get(field).cloned() {
            let src_path = Path::new(&src);
            if src_path.is_file() {
                let ext = src_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| format!(".{}", e))
                    .unwrap_or_else(|| ".jpg".to_string());
                let dest = assets_dir.join(format!("{}{}", prefix, ext));
                if src_path != dest.as_path() && fs::copy(src_path, &dest).is_ok() {
                    next.insert(field.to_string(), json!(dest.to_string_lossy().to_string()));
                }
            }
        }
    }

    state.store.set_game_config(&id, &Value::Object(next));

    // Steam 启动项双向同步：把管理弹窗里的「启动选项」写回 Steam 自带的启动项
    // （localconfig.vdf 的 apps/<appid>/LaunchOptions）。
    // 只对 Steam 平台的游戏做 —— appid 对其它平台只补资料、不影响启动。
    let mut steam_sync = Value::Null;
    if want_sync_steam {
        let game = state
            .find_game(&id)
            .or_else(|| {
                state
                    .store
                    .get_manual_games()
                    .into_iter()
                    .find(|g| vstr(g, "id") == id)
            })
            .unwrap_or_else(|| json!({}));
        let mut appid_sync = vstr(&game, "appid");
        if appid_sync.is_empty() {
            appid_sync = match &patch_appid {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Number(n)) => n.to_string(),
                _ => String::new(),
            };
        }
        if appid_sync.is_empty() {
            if let Some(rest) = id.strip_prefix("steam:") {
                appid_sync = rest.to_string();
            }
        }
        if !appid_sync.is_empty() && vstr(&game, "platform") == "steam" {
            let args = match &patch_launch_args {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Number(n)) => n.to_string(),
                Some(_) => String::new(),
                None => vstr(&state.store.get_game_config(&id), "launchArgs"),
            };
            steam_sync = match serde_json::to_value(crate::steamlaunch::write(&appid_sync, &args)) {
                Ok(v) => v,
                Err(_) => Value::Null,
            };
        }
    }

    let _ = state.refresh_cache(false);
    json!({ "ok": true, "steamSync": steam_sync })
}

#[tauri::command]
pub fn game_add_manual(state: State<'_, AppState>, game: Value) -> Value {
    let mut rec = json!({
        "platform": "manual",
        "cover": Value::Null,
        "background": Value::Null,
        "executable": Value::Null,
        "launchCommand": Value::Null,
        "launchArgs": Value::Null,
        "installPath": Value::Null
    });
    if let (Some(obj), Some(g)) = (rec.as_object_mut(), game.as_object()) {
        for (k, v) in g {
            obj.insert(k.clone(), v.clone());
        }
    }
    let mut id = vstr(&rec, "id");
    if id.is_empty() {
        id = format!("manual:{}", now_ms());
    }
    rec["id"] = json!(id);
    state.store.add_manual_game(rec);
    let _ = state.refresh_cache(false);
    json!({ "ok": true, "id": id })
}

#[tauri::command]
pub fn game_remove(state: State<'_, AppState>, id: String) -> Value {
    state.store.remove_game(&id);
    let _ = state.refresh_cache(false);
    json!({ "ok": true })
}

/* ----------------------------- 文件对话框 ----------------------------- */

async fn pick_file(app: AppHandle, title: &'static str, filter_name: &'static str, exts: &'static [&'static str]) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        let picked = app.dialog().file().set_title(title).add_filter(filter_name, exts).blocking_pick_file();
        match picked {
            Some(fp) => fp.into_path().ok().map(|p| p.to_string_lossy().to_string()),
            None => None,
        }
    })
    .await
    .ok()
    .flatten()
}

#[tauri::command]
pub async fn dialog_select_image(app: AppHandle) -> Option<String> {
    pick_file(app, "选择背景图", "图片", &["png", "jpg", "jpeg", "webp", "bmp"]).await
}

#[tauri::command]
pub async fn dialog_select_exe(app: AppHandle) -> Option<String> {
    pick_file(app, "选择可执行文件 / 修改器", "可执行文件", &["exe", "lnk", "bat"]).await
}

#[tauri::command]
pub async fn dialog_select_folder(app: AppHandle) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        let picked = app.dialog().file().set_title("选择游戏文件夹").blocking_pick_folder();
        match picked {
            Some(fp) => fp.into_path().ok().map(|p| p.to_string_lossy().to_string()),
            None => None,
        }
    })
    .await
    .ok()
    .flatten()
}

/* ----------------------------- 设置 ----------------------------- */

#[tauri::command]
pub fn settings_get(state: State<'_, AppState>) -> Value {
    state.store.get_settings()
}

#[tauri::command]
pub fn settings_set(app: AppHandle, state: State<'_, AppState>, patch: Value) -> Value {
    let s = state.store.set_settings(&patch);
    if patch.get("openAtLogin").is_some() {
        let open = s.get("openAtLogin").and_then(|v| v.as_bool()).unwrap_or(false);
        // 写 HKCU\Software\Microsoft\Windows\CurrentVersion\Run 实现开机自启（并清旧任务计划残留）
        autostart::apply_login_item(open);
        log("settings", &format!("openAtLogin={} 已应用开机自启设置", open));
    }
    let _ = state.refresh_cache(false);
    let _ = app;
    s
}

/* ----------------------------- 窗口 / 系统 ----------------------------- */

#[tauri::command]
pub fn window_toggle_fullscreen(window: WebviewWindow) -> bool {
    let cur = window.is_fullscreen().unwrap_or(false);
    let _ = window.set_fullscreen(!cur);
    window.is_fullscreen().unwrap_or(!cur)
}

#[tauri::command]
pub fn window_set_fullscreen(window: WebviewWindow, on: bool) -> bool {
    let _ = window.set_fullscreen(on);
    window.is_fullscreen().unwrap_or(on)
}

#[tauri::command]
pub fn shell_open_folder(app: AppHandle, path: String) -> bool {
    if !path.is_empty() && Path::new(&path).exists() {
        if let Err(e) = app.opener().open_path(&path, None::<&str>) {
            log("shell", &format!("打开目录失败 {}: {}", path, e));
        }
    }
    true
}

#[tauri::command]
pub fn shell_open_external(app: AppHandle, url: String) -> bool {
    if !url.is_empty() {
        if let Err(e) = app.opener().open_url(&url, None::<&str>) {
            log("shell", &format!("打开链接失败 {}: {}", url, e));
        }
    }
    true
}

/* ----------------------------- 元数据 / 信息库 ----------------------------- */

fn appid_of_game(g: &Value, appid: &str) -> bool {
    let a = vstr(g, "appid");
    if !a.is_empty() && a == appid {
        return true;
    }
    if vstr(g, "platform") == "steam" {
        if let Some(rest) = vstr(g, "id").strip_prefix("steam:") {
            return rest == appid;
        }
    }
    false
}

#[tauri::command]
pub async fn metadata_query(app: AppHandle, state: State<'_, AppState>, appid: String, force: bool) -> Result<Value, String> {
    Ok(metadata_query_inner(app, state, appid, force).await)
}

async fn metadata_query_inner(app: AppHandle, state: State<'_, AppState>, appid: String, force: bool) -> Value {
    // 资源目录：尽量复用该游戏自己的 assets/<id>；找不到对应游戏时用 appid-<appid>
    let dir_id = {
        let last = state.last_games.lock().unwrap();
        last.iter()
            .find(|g| appid_of_game(g, &appid))
            .map(|g| vstr(g, "id"))
            .unwrap_or_else(|| format!("appid-{}", appid))
    };
    let asset_dir = state.store.resolve_assets_dir(&dir_id);

    let app2 = app.clone();
    let appid2 = appid.clone();
    let fetched = tauri::async_runtime::spawn_blocking(move || {
        let st = app2.state::<AppState>();
        metadata::fetch_and_store(&st.store, &appid2, force, Some(asset_dir))
    })
    .await;

    let meta = match fetched {
        Ok(Ok(m)) => m,
        Ok(Err(e)) => return json!({ "ok": false, "message": format!("查询失败：{}", e) }),
        Err(e) => return json!({ "ok": false, "message": format!("查询失败：{}", e) }),
    };

    let mut missing: Vec<&str> = Vec::new();
    let name = meta.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let cover = meta.get("cover").and_then(|v| v.as_str()).unwrap_or("");
    let background = meta.get("background").and_then(|v| v.as_str()).unwrap_or("");
    let logo = meta.get("logo").and_then(|v| v.as_str()).unwrap_or("");
    if name.is_empty() {
        missing.push("名称");
    }
    if cover.is_empty() {
        missing.push("封面");
    }
    if background.is_empty() {
        missing.push("背景");
    }
    if logo.is_empty() {
        missing.push("徽标");
    }
    if name.is_empty() && cover.is_empty() {
        log(
            "metadata",
            &format!("appid={} 查不到任何资料（名称/封面均无），可能 appid 不存在或网络不通", appid),
        );
        return json!({
            "ok": false,
            "missing": missing,
            "message": "没查到该 appid 的资料：请确认 appid 是否正确，或检查网络/代理后重试"
        });
    }
    log(
        "metadata",
        &format!(
            "appid={} 名称=「{}」缺失={}",
            appid,
            name,
            if missing.is_empty() { "无".to_string() } else { missing.join("、") }
        ),
    );
    json!({
        "ok": true,
        "missing": missing,
        "meta": {
            "appid": meta.get("appid").cloned().unwrap_or(json!(appid)),
            "name": name,
            "nameEn": meta.get("nameEn").and_then(|v| v.as_str()).unwrap_or(""),
            "cover": local_url_or_null(Some(cover)),
            "background": local_url_or_null(Some(background)),
            "logo": local_url_or_null(Some(logo)),
            "controllerSupport": meta.get("controllerSupport").cloned().unwrap_or(Value::Null),
            "source": meta.get("source").and_then(|v| v.as_str()).unwrap_or("unknown")
        }
    })
}

#[tauri::command]
pub fn metadata_library(state: State<'_, AppState>) -> Value {
    let map = state.store.metadata_map();
    json!({ "count": map.len(), "items": Value::Object(map) })
}

#[tauri::command]
pub async fn metadata_localize_now(app: AppHandle) -> Value {
    let app2 = app.clone();
    let last = tauri::async_runtime::spawn_blocking(move || localize_in_background(&app2, true))
        .await
        .unwrap_or_else(|_| get_last_localize());
    let mut obj = last.as_object().cloned().unwrap_or_default();
    obj.insert("ok".into(), json!(true));
    obj.insert("network".into(), json!(netfetch::network_label()));
    Value::Object(obj)
}

#[tauri::command]
pub fn metadata_stats(state: State<'_, AppState>) -> Value {
    let all = state.store.metadata_map();
    let ids: Vec<&String> = all.keys().collect();
    let named = ids.iter().filter(|id| all.get(**id).map(|r| !vstr(r, "name").is_empty()).unwrap_or(false)).count();
    let zh = ids
        .iter()
        .filter(|id| all.get(**id).map(|r| vstr(r, "name").chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))).unwrap_or(false))
        .count();
    json!({
        "records": ids.len(),
        "named": named,
        "zhName": zh,
        "unnamed": ids.len() - named,
        "last": get_last_localize(),
        "network": netfetch::network_label()
    })
}

#[tauri::command]
pub fn metadata_search_backgrounds(_term: String) -> Value {
    // SteamGridDB API Key 功能已取消（与 Electron 1.0.5 一致：无 key 返回 no-key）
    json!({ "ok": false, "message": "no-key" })
}

/* ----------------------------- 文件夹扫描 / 批量添加 ----------------------------- */

#[tauri::command]
pub fn folder_scan(_state: State<'_, AppState>, folder: String) -> Value {
    if folder.is_empty() || !Path::new(&folder).exists() {
        return json!([]);
    }
    json!(crate::scanner::find_exes(&folder))
}

#[tauri::command]
pub fn game_add_games(state: State<'_, AppState>, list: Value) -> Value {
    let Some(arr) = list.as_array() else {
        return json!({ "ok": false, "message": "没有可添加的项" });
    };
    let mut added = 0;
    let mut seq = 0;
    for item in arr {
        let path = vstr(item, "path");
        if path.is_empty() {
            continue;
        }
        let p = Path::new(&path);
        let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let mut name = vstr(item, "name");
        if name.is_empty() {
            name = stem;
        }
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        seq += 1;
        let id = format!("manual:{}-{:x}{:x}", now_ms(), nanos, seq);
        let appid = item.get("appid").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null);
        let rec = json!({
            "id": id,
            "platform": "manual",
            "appid": appid,
            "name": name,
            "cover": Value::Null,
            "background": Value::Null,
            "logo": Value::Null,
            "executable": path,
            "launchCommand": Value::Null,
            "installPath": p.parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default()
        });
        state.store.add_manual_game(rec);
        added += 1;
    }
    let _ = state.refresh_cache(false);
    json!({ "ok": true, "count": added })
}

/* ----------------------------- 隐藏 / 恢复 ----------------------------- */

#[tauri::command]
pub fn game_hide(state: State<'_, AppState>, id: String) -> Value {
    state.store.hide_game(&id);
    let _ = state.refresh_cache(false);
    json!({ "ok": true })
}

#[tauri::command]
pub fn game_unhide(state: State<'_, AppState>, id: String) -> Value {
    state.store.unhide_game(&id);
    let _ = state.refresh_cache(false);
    json!({ "ok": true })
}

#[tauri::command]
pub fn game_hidden_list(state: State<'_, AppState>) -> Value {
    let hidden: std::collections::HashSet<String> = state.store.get_hidden_games().into_iter().collect();
    let list: Vec<Value> = state
        .build_all()
        .into_iter()
        .filter(|g| hidden.contains(&vstr(g, "id")))
        .map(|g| json!({ "id": vstr(&g, "id"), "name": vstr(&g, "name"), "platform": vstr(&g, "platform") }))
        .collect();
    json!(list)
}

/* ----------------------------- DLC ----------------------------- */

#[tauri::command]
pub async fn game_dlc(app: AppHandle, state: State<'_, AppState>, id: String, opts: Option<Value>) -> Result<Value, String> {
    Ok(game_dlc_inner(app, state, id, opts).await)
}

async fn game_dlc_inner(app: AppHandle, state: State<'_, AppState>, id: String, opts: Option<Value>) -> Value {
    let game = state
        .find_game(&id)
        .or_else(|| state.store.get_manual_games().into_iter().find(|g| vstr(g, "id") == id));
    let Some(game) = game else {
        return json!({ "ok": false, "message": "未找到该游戏" });
    };
    let force = opts
        .as_ref()
        .and_then(|o| o.get("force"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let app2 = app.clone();
    let id2 = id.clone();
    let joined = tauri::async_runtime::spawn_blocking(move || -> Result<Value, String> {
        let st = app2.state::<AppState>();
        let raw = dlc::get_dlc(st.store.user_data(), &game, force);
        if raw.get("supported").and_then(|v| v.as_bool()) != Some(true) {
            return Ok(json!({
                "ok": true,
                "platform": raw.get("platform").cloned().unwrap_or(Value::Null),
                "supported": false,
                "source": raw.get("source").cloned().unwrap_or_else(|| json!("none")),
                "items": [],
                "note": raw.get("note").cloned().unwrap_or_else(|| json!(""))
            }));
        }
        let cfg = st.store.get_game_config(&id2);
        let manual = cfg
            .get("dlcManual")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let raw_items: Vec<Value> = raw.get("items").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let merged = dlc::merge_manual(&raw_items, &manual);
        if force {
            let appid = raw.get("appid").and_then(|v| v.as_str()).unwrap_or("-");
            let src = raw
                .get("source")
                .and_then(|v| v.as_str())
                .or_else(|| raw.get("platform").and_then(|v| v.as_str()))
                .unwrap_or("-");
            log("dlc", &format!("缓存更新：appid={} 共 {} 项（{}）", appid, merged.len(), src));
        }
        let installed: Vec<Value> = merged
            .iter()
            .filter(|i| i.get("installed").and_then(|v| v.as_bool()).unwrap_or(false))
            .map(|i| i.get("appid").cloned().unwrap_or(Value::Null))
            .collect();
        let uninstalled: Vec<Value> = merged
            .iter()
            .filter(|i| i.get("installed").and_then(|v| v.as_bool()).unwrap_or(false) == false)
            .map(|i| i.get("appid").cloned().unwrap_or(Value::Null))
            .collect();
        Ok(json!({
            "ok": true,
            "platform": raw.get("platform").cloned().unwrap_or(Value::Null),
            "supported": true,
            "source": raw.get("source").cloned().unwrap_or_else(|| raw.get("platform").cloned().unwrap_or(json!("steam"))),
            "appid": raw.get("appid").cloned().unwrap_or(Value::Null),
            "items": merged,
            "installed": installed,
            "uninstalled": uninstalled,
            "note": raw.get("note").cloned().unwrap_or_else(|| json!("")),
            "manual": Value::Object(manual),
            "cached": raw.get("cached").and_then(|v| v.as_bool()).unwrap_or(false),
            "ts": raw.get("ts").cloned().unwrap_or(json!(0)),
            "stale": raw.get("stale").and_then(|v| v.as_bool()).unwrap_or(false)
        }))
    })
    .await;

    match joined {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            log("dlc", &format!("game_dlc 失败：{}", e));
            json!({ "ok": false, "supported": true, "items": [], "message": format!("DLC 查询失败：{}", e) })
        }
        Err(e) => {
            log("dlc", &format!("game_dlc 失败：{}", e));
            json!({ "ok": false, "supported": true, "items": [], "message": format!("DLC 查询失败：{}", e) })
        }
    }
}

#[tauri::command]
pub fn game_set_dlc_manual(state: State<'_, AppState>, id: String, map: Value) -> Value {
    let cfg = state.store.get_game_config(&id);
    let mut cur = cfg.get("dlcManual").and_then(|v| v.as_object()).cloned().unwrap_or_default();
    if let Some(patch) = map.as_object() {
        for (k, v) in patch {
            match v {
                Value::Null => {
                    cur.remove(k);
                }
                other => {
                    cur.insert(k.clone(), json!(other.as_bool().unwrap_or(false)));
                }
            }
        }
    }
    let cur_val = Value::Object(cur);
    state.store.set_game_config(&id, &json!({ "dlcManual": cur_val }));
    json!({ "ok": true, "dlcManual": cur_val })
}

/* ----------------------------- 内存 ----------------------------- */

#[tauri::command]
pub fn app_memory_info() -> Value {
    memory_info_json()
}

#[tauri::command]
pub fn app_trim_memory(app: AppHandle) -> Value {
    trim_memory(&app, true, Some(false));
    memory_info_json()
}

/* ----------------------------- 电源菜单 ----------------------------- */

#[tauri::command]
pub fn power_restart(app: AppHandle) -> Value {
    match std::env::current_exe() {
        Ok(exe) => match std::process::Command::new(exe).spawn() {
            Ok(_) => {
                before_exit();
                app.exit(0);
                json!({ "ok": true })
            }
            Err(e) => json!({ "ok": false, "message": format!("重启失败：{}", e) }),
        },
        Err(e) => json!({ "ok": false, "message": format!("重启失败：{}", e) }),
    }
}

#[tauri::command]
pub fn power_quit(app: AppHandle) -> Value {
    before_exit();
    app.exit(0);
    json!({ "ok": true })
}

#[tauri::command]
pub fn power_shutdown(seconds: Option<i64>) -> Value {
    let t = seconds.unwrap_or(10).clamp(0, 600);
    let msg = format!("PC Game Master 将在 {} 秒后关机", t);
    match hidden_cmd("shutdown").args(["/s", "/t", &t.to_string(), "/c", &msg]).spawn() {
        Ok(_) => json!({ "ok": true, "seconds": t }),
        Err(e) => json!({ "ok": false, "message": format!("关机指令执行失败：{}", e) }),
    }
}

#[tauri::command]
pub fn power_cancel_shutdown() -> Value {
    match hidden_cmd("shutdown").arg("/a").status() {
        Ok(st) if st.success() => json!({ "ok": true, "message": "已取消关机" }),
        Ok(_) => json!({ "ok": false, "message": "没有待执行的关机计划" }),
        Err(e) => json!({ "ok": false, "message": format!("取消失败：{}", e) }),
    }
}

/* ----------------------------- 音频输出通道 ----------------------------- */

#[tauri::command]
pub async fn audio_list(state: State<'_, AppState>) -> Result<Value, String> {
    Ok(audio_list_inner(state).await)
}

async fn audio_list_inner(state: State<'_, AppState>) -> Value {
    let settings_default = vstr(&state.store.get_settings(), "defaultAudioDevice");
    let list = tauri::async_runtime::spawn_blocking(|| audio::list_devices(false))
        .await
        .unwrap_or_else(|_| audio::AudioList {
            ok: false,
            default_device: None,
            devices: Vec::new(),
            error: Some("enum-failed".into()),
        });
    json!({
        "ok": list.ok,
        "default": list.default_device,
        "devices": list.devices,
        "settingsDefault": settings_default,
        "supported": audio::is_supported()
    })
}

#[tauri::command]
pub async fn audio_apply(device_id: String) -> Value {
    if device_id.is_empty() {
        return json!({ "ok": false, "message": "未选择音频设备" });
    }
    // 用户在界面上手动选通道：本次会话不再守回指定通道，尊重手动选择
    if AUDIO_SESSION.lock().unwrap().is_some() {
        stop_audio_guard();
        log("audio", "用户在界面上手动切换通道，暂停本次会话的音频守护");
    }
    let joined = tauri::async_runtime::spawn_blocking(move || audio::set_default(&device_id)).await;
    match joined {
        Ok(r) => json!(r),
        Err(e) => json!({ "ok": false, "message": format!("切换失败：{}", e) }),
    }
}
