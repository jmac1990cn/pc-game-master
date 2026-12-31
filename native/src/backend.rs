//! 原生版的后端控制器：把原 Tauri `commands.rs` 的业务逻辑（无 Tauri 依赖部分）搬过来，
//! 通过 mpsc 通道把异步结果/状态推给 egui 界面（替代原来的 app.emit）。

use crate::achievements;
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
use crate::procs;
use crate::savesdir;
use crate::scanner;
use crate::shots;
use crate::state::AppState;
use crate::steamlaunch;
use crate::store::Store;
use crate::toast;
use crate::winfocus;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::Duration;

/// 后台任务 → 界面的事件
#[derive(Clone, Debug)]
pub enum Ev {
    Status(String),
    GamesUpdated,
    ToBigScreen,
    MemoryTrim,
    Minimize,
    LaunchDone { ok: bool, message: String },
    LocalizeDone { result: Value },
    Meta { purpose: &'static str, appid: String, result: Value },
    DlcDone { id: String, seq: u64, result: Value },
    ScanFolderDone { result: Vec<Value> },
    Quit,
}

/// 成就弹窗相关设置的快照
struct AchCfg {
    enabled: bool,
    position: String,
    scale: f32,
    style: String,
    screenshot: bool,
}

/// 平台展示名（用于外部推送的默认小标题与截图文件夹名）
pub fn platform_display(pf: &str) -> String {
    match pf.trim().to_ascii_lowercase().as_str() {
        "steam" => "Steam".into(),
        "epic" => "EPIC GAMES".into(),
        "ubisoft" | "ubi" => "UBISOFT".into(),
        "xbox" => "XBOX".into(),
        "battlenet" | "bnet" => "BATTLE.NET".into(),
        "gog" => "GOG".into(),
        "ea" => "EA".into(),
        "playstation" | "ps" => "PLAYSTATION".into(),
        "nintendo" | "switch" => "NINTENDO".into(),
        "" => String::new(),
        other => other.to_ascii_uppercase(),
    }
}

pub struct Backend {
    pub state: AppState,
    tx: mpsc::Sender<Ev>,
    ctx: Mutex<Option<egui::Context>>,
    ach_watch: Mutex<Option<achievements::Watcher>>,
}

fn now_ms() -> i64 {
    chrono::Local::now().timestamp_millis()
}

/// 用户数据目录：%APPDATA%\PC Game Master（兼容旧版「游戏管家」目录自动迁移）
pub fn resolve_user_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let new_dir = base.join("PC Game Master");
    let old_dir = base.join("游戏管家");
    if old_dir.exists() && !new_dir.exists() && std::fs::rename(&old_dir, &new_dir).is_ok() {
        // 迁移成功
    }
    let _ = std::fs::create_dir_all(&new_dir);
    new_dir
}

/* ----------------------------- 打开目录 / 链接 ----------------------------- */

#[cfg(windows)]
fn shell_open(target: &str) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let verb = wide("open");
    let file = wide(target);
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    (r as isize) > 32
}

#[cfg(not(windows))]
fn shell_open(_target: &str) -> bool {
    false
}

pub fn open_external(url: &str) -> bool {
    if url.is_empty() {
        return false;
    }
    let ok = shell_open(url);
    if !ok {
        log("shell", &format!("打开链接失败 {}", url));
    }
    ok
}

pub fn open_folder(path: &str) -> bool {
    if path.is_empty() || !Path::new(path).exists() {
        return false;
    }
    let ok = shell_open(path);
    if !ok {
        log("shell", &format!("打开目录失败 {}", path));
    }
    ok
}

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

/* ----------------------------- 音频会话（启动切通道 / 运行守护 / 退出还原） ----------------------------- */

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

/* ----------------------------- 后台元数据预热 ----------------------------- */

const NAME_MISS_TTL_MS: i64 = 2 * 60 * 1000;
static LOCALIZING: AtomicBool = AtomicBool::new(false);
static ENRICHING: AtomicBool = AtomicBool::new(false);

fn name_miss() -> &'static Mutex<HashMap<String, i64>> {
    static MAP: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn last_localize_slot() -> &'static Mutex<Value> {
    static SLOT: OnceLock<Mutex<Value>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(json!({ "at": 0, "updated": 0, "total": 0, "missing": 0, "networkOk": true })))
}

pub fn get_last_localize() -> Value {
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

impl Backend {
    pub fn new() -> (Arc<Self>, mpsc::Receiver<Ev>) {
        let user_data = resolve_user_data_dir();
        crate::log::init(&user_data);
        log(
            "app",
            &format!(
                "启动 PC Game Master v{} (native egui) userData={}",
                env!("CARGO_PKG_VERSION"),
                user_data.display()
            ),
        );
        let store = Store::init(user_data);
        let state = AppState::new(store);
        let count = state.refresh_cache(true).len();
        log("scan", &format!("启动扫描完成，共 {} 款游戏", count));
        let open_at_login = state
            .store
            .get_settings()
            .get("openAtLogin")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        autostart::apply_login_item(open_at_login);
        let (tx, rx) = mpsc::channel();
        let me = Arc::new(Backend {
            state,
            tx,
            ctx: Mutex::new(None),
            ach_watch: Mutex::new(None),
        });
        // 本地成就推送接口（HTTP 127.0.0.1）：供 Xbox / Epic / 育碧等无本地成就文件的平台接入
        crate::bridge::start(me.clone());
        // 预热弹窗线程（提前加载贴图与字体，避免首次成就弹窗等待）
        toast::warm_up();
        (me, rx)
    }

    pub fn set_ctx(&self, ctx: egui::Context) {
        *self.ctx.lock().unwrap() = Some(ctx);
    }

    pub fn emit_ev(&self, ev: Ev) {
        let _ = self.tx.send(ev);
        if let Some(c) = self.ctx.lock().unwrap().as_ref() {
            c.request_repaint();
        }
    }

    /* ----------------------------- 成就弹窗 ----------------------------- */

    fn achievement_cfg(&self) -> AchCfg {
        let s = self.state.store.get_settings();
        let enabled = s.get("achievementToast").and_then(|v| v.as_bool()).unwrap_or(true);
        let pos = s
            .get("achievementToastPosition")
            .and_then(|v| v.as_str())
            .filter(|x| !x.is_empty())
            .unwrap_or("bottom-right")
            .to_string();
        let scale = s
            .get("achievementToastScale")
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0) as f32;
        let style = s
            .get("achievementToastStyle")
            .and_then(|v| v.as_str())
            .filter(|x| !x.is_empty())
            .unwrap_or("wow")
            .to_string();
        let screenshot = s
            .get("achievementScreenshot")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        AchCfg {
            enabled,
            position: pos,
            scale: scale.clamp(0.5, 2.5),
            style,
            screenshot,
        }
    }

    /// 停止当前会话的成就监视线程（游戏退出 / 切换游戏时调用）
    pub fn stop_achievement_watch(&self) {
        if let Some(mut w) = self.ach_watch.lock().unwrap().take() {
            w.stop();
        }
    }

    /// 启动 Steam 游戏后开始监视成就解锁：基线为启动瞬间的已解锁列表，只对新解锁弹窗
    fn start_achievement_watch(self: &Arc<Self>, game: &Value) {
        self.stop_achievement_watch();
        if vstr(game, "platform") != "steam" {
            return;
        }
        let mut appid = vstr(game, "appid").to_string();
        if appid.is_empty() {
            if let Some(rest) = vstr(game, "id").strip_prefix("steam:") {
                appid = rest.split(':').next().unwrap_or("").to_string();
            }
        }
        if appid.is_empty() || !appid.chars().all(|c| c.is_ascii_digit()) {
            return;
        }
        let cfg = self.achievement_cfg();
        if !cfg.enabled {
            log("ach", "成就弹窗已在设置中关闭");
            return;
        }
        let game_name = vstr(game, "name").to_string();
        let style = toast::Style::parse_setting(&cfg.style, "steam");
        let shot_dir = if cfg.screenshot {
            Some(shots::game_dir(&game_name))
        } else {
            None
        };
        let cache_dir = self.state.store.user_data().join("achievement_cache");
        let appid_log = appid.clone();
        let position_show = cfg.position.clone();
        let scale = cfg.scale;
        let watcher = achievements::start(appid, cache_dir, move |ev| {
            log(
                "ach",
                &format!(
                    "弹出成就弹窗 名称={} 解锁率={:?} 样式={} 自动截图={}",
                    ev.title,
                    ev.percent,
                    style.key(),
                    shot_dir.is_some()
                ),
            );
            toast::show(toast::ToastRequest {
                title: ev.title,
                desc: ev.desc,
                label: "获得成就".to_string(),
                percent: ev.percent,
                icon: ev.icon,
                position: position_show.clone(),
                scale,
                style,
                shot_dir: shot_dir.clone(),
            });
        });
        *self.ach_watch.lock().unwrap() = Some(watcher);
        log(
            "ach",
            &format!(
                "已启动成就监视 appid={} 位置={} 缩放={:.2} 样式设置={} 自动截图={}",
                appid_log, cfg.position, cfg.scale, cfg.style, cfg.screenshot
            ),
        );
    }

    pub fn preview_achievement_toast(&self, position: &str, scale: f32, style: &str) {
        let st = toast::Style::parse_setting(style, "steam");
        toast::preview(position, scale.clamp(0.5, 2.5), st, None);
    }

    /// 外部平台（Xbox / Epic / 育碧 / GOG / 战网 / EA…）推送成就：本地 HTTP 接口与命令行共用
    pub fn external_achievement(&self, v: &Value) -> Result<(), String> {
        let title = v
            .get("title")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if title.is_empty() {
            return Err("title 不能为空".into());
        }
        let cfg = self.achievement_cfg();
        if !cfg.enabled {
            return Err("成就弹窗已在设置中关闭".into());
        }
        let platform = v
            .get("platform")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let desc = v.get("desc").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let game = v
            .get("game")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let percent = v
            .get("percent")
            .and_then(|x| {
                x.as_f64().or_else(|| {
                    x.as_str()
                        .and_then(|s| s.trim().trim_end_matches('%').parse::<f64>().ok())
                })
            })
            .map(|x| x as f32)
            .filter(|x| x.is_finite() && *x >= 0.0 && *x <= 100.0);
        let icon = v
            .get("icon")
            .and_then(|x| x.as_str())
            .filter(|p| !p.is_empty())
            .and_then(|p| std::fs::read(p).ok());
        let style = match v
            .get("style")
            .and_then(|x| x.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            Some(s) if !s.eq_ignore_ascii_case("auto") => toast::Style::parse_setting(s, &platform),
            _ => toast::Style::parse_setting(&cfg.style, &platform),
        };
        let default_label = if platform.is_empty() || platform == "steam" {
            "获得成就".to_string()
        } else {
            format!("{} 成就解锁", platform_display(&platform))
        };
        let label = v
            .get("label")
            .and_then(|x| x.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or(default_label);
        let position = v
            .get("position")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| cfg.position.clone());
        let scale = v
            .get("scale")
            .and_then(|x| x.as_f64())
            .map(|x| x as f32)
            .unwrap_or(cfg.scale)
            .clamp(0.5, 2.5);
        let want_shot = v
            .get("screenshot")
            .and_then(|x| x.as_bool())
            .unwrap_or(cfg.screenshot);
        let game_for_dir = if game.is_empty() {
            if platform.is_empty() {
                shots::FALLBACK_GAME.to_string()
            } else {
                platform_display(&platform)
            }
        } else {
            game
        };
        let shot_dir = if want_shot {
            Some(shots::game_dir(&game_for_dir))
        } else {
            None
        };
        log(
            "ach",
            &format!(
                "外部成就推送 平台={} 名称={} 样式={} 截图={}",
                if platform.is_empty() { "未指定" } else { &platform },
                title,
                style.key(),
                want_shot
            ),
        );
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
        Ok(())
    }

    /// 打开某款游戏的成就截图目录（不存在则创建）
    pub fn open_achievement_shots(&self, game_name: &str) -> Value {
        let dir = shots::game_dir(game_name);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return json!({ "ok": false, "message": format!("创建截图目录失败：{}", e) });
        }
        let s = dir.to_string_lossy().to_string();
        if open_folder(&s) {
            json!({ "ok": true, "path": s })
        } else {
            json!({ "ok": false, "message": format!("打开目录失败：{}", s) })
        }
    }

    /// 打开成就截图总目录
    pub fn open_achievement_shots_root(&self) -> Value {
        let dir = shots::root_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return json!({ "ok": false, "message": format!("创建截图目录失败：{}", e) });
        }
        let s = dir.to_string_lossy().to_string();
        if open_folder(&s) {
            json!({ "ok": true, "path": s })
        } else {
            json!({ "ok": false, "message": format!("打开目录失败：{}", s) })
        }
    }

    /// 成就截图 / 外部接口信息（设置页显示）
    pub fn achievement_shots_info(&self) -> Value {
        let root = shots::root_dir();
        let port = crate::bridge::active_port().unwrap_or(crate::bridge::BASE_PORT);
        json!({
            "dir": root.to_string_lossy(),
            "port": port,
        })
    }

    pub fn achievement_steam_info(&self) -> Value {
        achievements::steam_info()
    }

    /* ----------------------------- 游戏库 ----------------------------- */

    pub fn games(&self) -> Vec<Value> {
        let last = self.state.last_games.lock().unwrap();
        if last.is_empty() {
            drop(last);
            let list = self.state.build_games();
            *self.state.last_games.lock().unwrap() = list.clone();
            return list;
        }
        last.clone()
    }

    pub fn scan(self: &Arc<Self>) -> Vec<Value> {
        let list = self.state.refresh_cache(true);
        log("scan", &format!("全量扫描完成，共 {} 款游戏", list.len()));
        self.warm_metadata();
        list
    }

    pub fn find_game(&self, id: &str) -> Option<Value> {
        if let Some(g) = self.state.find_game(id) {
            return Some(g);
        }
        self.state.build_games().into_iter().find(|g| vstr(g, "id") == id)
    }

    /* ----------------------------- 启动游戏 ----------------------------- */

    pub fn launch(self: &Arc<Self>, id: String, args: Option<String>) {
        let Some(game) = self.find_game(&id) else {
            self.emit_ev(Ev::LaunchDone {
                ok: false,
                message: "未找到该游戏".into(),
            });
            return;
        };
        let settings = self.state.store.get_settings();
        let start_platform_first = settings
            .get("startPlatformFirst")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let focus_on_launch = settings
            .get("focusGameOnLaunch")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let trainer_flag = if vstr(&game, "trainer").is_empty() { "无" } else { "有" };

        self.apply_game_audio(&game);
        self.stop_achievement_watch();

        let me = self.clone();
        let platform_id = vstr(&game, "platform");
        let game_t = game.clone();
        let _ = std::thread::Builder::new().name("launch".into()).spawn(move || {
            if start_platform_first && platform::needs_platform(&platform_id) {
                let label = platform::label_of(&platform_id);
                me.emit_ev(Ev::Status(format!("正在检查 {} 客户端…", label)));
                let p = platform::ensure_running(&platform_id, &settings, |msg| {
                    me.emit_ev(Ev::Status(msg.to_string()));
                });
                if p.started {
                    log("launch", &format!("{} 客户端已拉起", label));
                }
                if !p.ok {
                    log("launch", &format!("{} 客户端准备未成功：{}", label, p.message));
                }
                if !p.message.is_empty() && !p.already_running {
                    me.emit_ev(Ev::Status(p.message.clone()));
                }
            }
            let r = launcher::launch_game(&game_t, args.as_deref());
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
                me.restore_audio(Some("已切回默认音频通道"));
                me.emit_ev(Ev::LaunchDone { ok: false, message: r.message });
                return;
            }
            me.state.store.touch_last_played(&id, now_ms());
            let _ = me.state.refresh_cache(false);
            me.emit_ev(Ev::GamesUpdated);

            let me_end = me.clone();
            let game_end = game_t.clone();
            playtime::begin_session(&game_t, move |rec| {
                me_end.on_session_end(&game_end, &rec);
            });
            me.start_achievement_watch(&game_t);

            if focus_on_launch {
                let f = winfocus::focus_game_window(&game_t);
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
            me.trim_memory(false, None);
            me.start_audio_guard();
            me.emit_ev(Ev::LaunchDone { ok: true, message: r.message });
        });
    }

    fn apply_game_audio(&self, game: &Value) {
        let settings = self.state.store.get_settings();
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
            self.emit_ev(Ev::Status("该游戏指定的音频通道当前不可用，保持系统设置".into()));
            log("audio", &format!("指定通道不可用，跳过切换 游戏={}", game_id));
            return;
        }
        let settings_default = vstr(&settings, "defaultAudioDevice");
        let settings_default_valid =
            !settings_default.is_empty() && list.devices.iter().any(|d| d.id == settings_default);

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
        self.emit_ev(Ev::Status(format!("正在切换音频到「{}」…", audio_label(&list, &want))));
        let r = audio::set_default(&want);
        if !r.ok {
            self.emit_ev(Ev::Status("音频通道切换失败，继续启动游戏".into()));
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

    fn start_audio_guard(self: &Arc<Self>) {
        let sess = AUDIO_SESSION.lock().unwrap().clone();
        let Some(sess) = sess else { return };
        if sess.want.is_empty() {
            return;
        }
        Self::stop_audio_guard();
        let gen = AUDIO_GUARD_GEN.load(Ordering::SeqCst);
        let me = self.clone();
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
            me.emit_ev(Ev::Status(format!("默认音频被改走，已切回「{}」", want_label)));
        });
    }

    pub fn restore_audio(&self, msg: Option<&str>) {
        Self::stop_audio_guard();
        let sess = match AUDIO_SESSION.lock().unwrap().take() {
            Some(s) => s,
            None => return,
        };
        let Some(to) = sess.restore_to else { return };
        let r = audio::set_default(&to);
        if r.ok {
            if let Some(m) = msg {
                self.emit_ev(Ev::Status(m.to_string()));
            }
        }
        log(
            "audio",
            &format!("还原默认输出 游戏={} {}", sess.game_id, if r.ok { "ok" } else { "fail" }),
        );
    }

    pub fn audio_apply(&self, device_id: &str) -> Value {
        if device_id.is_empty() {
            return json!({ "ok": false, "message": "未选择音频设备" });
        }
        if AUDIO_SESSION.lock().unwrap().is_some() {
            Self::stop_audio_guard();
            log("audio", "用户在界面上手动切换通道，暂停本次会话的音频守护");
        }
        let r = audio::set_default(device_id);
        match serde_json::to_value(&r) {
            Ok(v) => v,
            Err(_) => json!({ "ok": r.ok, "message": r.message }),
        }
    }

    pub fn before_exit(&self) {
        Self::stop_audio_guard();
        let to = AUDIO_SESSION.lock().unwrap().take().and_then(|s| s.restore_to);
        if let Some(to) = to {
            let _ = audio::set_default(&to);
            log("audio", "管家退出，已还原默认输出");
        }
        playtime::end_session();
    }

    /* ----------------------------- 内存清理 ----------------------------- */

    fn trim_memory(self: &Arc<Self>, force: bool, minimize: Option<bool>) {
        let settings = self.state.store.get_settings();
        let do_trim = force || settings.get("trimMemory").and_then(|v| v.as_bool()) != Some(false);
        let minimize = minimize
            .unwrap_or_else(|| settings.get("minimizeOnLaunch").and_then(|v| v.as_bool()) != Some(false));
        if do_trim && minimize {
            self.emit_ev(Ev::MemoryTrim);
        }
        if minimize {
            let me = self.clone();
            let _ = std::thread::Builder::new().name("trim-minimize".into()).spawn(move || {
                std::thread::sleep(Duration::from_millis(1500));
                // 1.5 秒内游戏已结束（秒退 / 启动失败 / 被顶替）：不要再最小化，
                // 否则会把刚恢复出来的窗口重新收起，看起来就是「游戏结束后窗口不回来」
                if playtime::get_active_session().is_none() {
                    return;
                }
                me.emit_ev(Ev::Minimize);
            });
        }
    }

    pub fn trim_memory_manual(&self) -> Value {
        self.emit_ev(Ev::MemoryTrim);
        self.memory_info()
    }

    pub fn memory_info(&self) -> Value {
        let (main_mb, renderer_mb, gpu_mb, total_mb) = procs::memory_info(std::process::id());
        json!({ "mainMB": main_mb, "rendererMB": renderer_mb, "gpuMB": gpu_mb, "totalMB": total_mb })
    }

    /* ----------------------------- 后台元数据预热 ----------------------------- */

    pub fn warm_metadata(self: &Arc<Self>) {
        let me = self.clone();
        let _ = std::thread::Builder::new().name("metadata-warm".into()).spawn(move || {
            let r = me.localize_in_background(false);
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
            me.enrich_in_background();
        });
    }

    pub fn localize_in_background(&self, force: bool) -> Value {
        if LOCALIZING.swap(true, Ordering::SeqCst) {
            return get_last_localize();
        }
        let result = (|| -> Value {
            if force {
                name_miss().lock().unwrap().clear();
            }
            let games_list = {
                let last = self.state.last_games.lock().unwrap();
                if last.is_empty() {
                    drop(last);
                    self.state.build_games()
                } else {
                    last.clone()
                }
            };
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
            let r = metadata::localize_names(&self.state.store, &targets, force);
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
                let _ = self.state.refresh_cache(false);
                self.emit_ev(Ev::GamesUpdated);
            }
            last
        })();
        LOCALIZING.store(false, Ordering::SeqCst);
        result
    }

    pub fn localize_now_async(self: &Arc<Self>) {
        let me = self.clone();
        let _ = std::thread::Builder::new().name("localize-now".into()).spawn(move || {
            let last = me.localize_in_background(true);
            let mut obj = last.as_object().cloned().unwrap_or_default();
            obj.insert("ok".into(), json!(true));
            obj.insert("network".into(), json!(netfetch::network_label()));
            me.emit_ev(Ev::LocalizeDone { result: Value::Object(obj) });
        });
    }

    pub fn enrich_in_background(&self) {
        if ENRICHING.swap(true, Ordering::SeqCst) {
            return;
        }
        {
            let settings = self.state.store.get_settings();
            if settings.get("cacheImages").and_then(|v| v.as_bool()) == Some(false) {
                ENRICHING.store(false, Ordering::SeqCst);
                return;
            }
            let games_list = {
                let last = self.state.last_games.lock().unwrap();
                if last.is_empty() {
                    drop(last);
                    self.state.build_games()
                } else {
                    last.clone()
                }
            };
            let mut seen: HashSet<String> = HashSet::new();
            let mut todo: Vec<(String, String)> = Vec::new();
            for g in &games_list {
                let appid = vstr(g, "appid");
                if appid.is_empty() || !seen.insert(appid.clone()) {
                    continue;
                }
                if metadata::needs_local_image(&self.state.store, &appid) {
                    todo.push((appid, vstr(g, "id")));
                }
            }
            if !todo.is_empty() {
                for (appid, id) in &todo {
                    let asset_dir = self.state.store.resolve_assets_dir(id);
                    let _ = metadata::fetch_and_store(&self.state.store, appid, false, Some(asset_dir));
                    std::thread::sleep(Duration::from_millis(150));
                }
                let _ = self.state.refresh_cache(false);
                self.emit_ev(Ev::GamesUpdated);
            }
        }
        ENRICHING.store(false, Ordering::SeqCst);
    }

    /* ----------------------------- 元数据查询 ----------------------------- */

    pub fn meta_result(&self, appid: &str, force: bool) -> Value {
        let dir_id = {
            let last = self.state.last_games.lock().unwrap();
            last.iter()
                .find(|g| appid_of_game(g, appid))
                .map(|g| vstr(g, "id"))
                .unwrap_or_else(|| format!("appid-{}", appid))
        };
        let asset_dir = self.state.store.resolve_assets_dir(&dir_id);
        let meta = match metadata::fetch_and_store(&self.state.store, appid, force, Some(asset_dir)) {
            Ok(m) => m,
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
                "cover": cover,
                "background": background,
                "logo": logo,
                "controllerSupport": meta.get("controllerSupport").cloned().unwrap_or(Value::Null),
                "source": meta.get("source").and_then(|v| v.as_str()).unwrap_or("unknown")
            }
        })
    }

    pub fn metadata_async(self: &Arc<Self>, purpose: &'static str, appid: String, force: bool) {
        let me = self.clone();
        let _ = std::thread::Builder::new().name("metadata-query".into()).spawn(move || {
            let result = me.meta_result(&appid, force);
            me.emit_ev(Ev::Meta { purpose, appid, result });
        });
    }

    pub fn metadata_library_count(&self) -> usize {
        self.state.store.metadata_map().len()
    }

    pub fn metadata_stats(&self) -> Value {
        let all = self.state.store.metadata_map();
        let ids: Vec<&String> = all.keys().collect();
        let named = ids
            .iter()
            .filter(|id| all.get(**id).map(|r| !vstr(r, "name").is_empty()).unwrap_or(false))
            .count();
        let zh = ids
            .iter()
            .filter(|id| {
                all.get(**id)
                    .map(|r| vstr(r, "name").chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)))
                    .unwrap_or(false)
            })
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

    /* ----------------------------- 设置 / 单游戏配置 ----------------------------- */

    pub fn settings_set(&self, patch: &Value) -> Value {
        let s = self.state.store.set_settings(patch);
        if patch.get("openAtLogin").is_some() {
            let open = s.get("openAtLogin").and_then(|v| v.as_bool()).unwrap_or(false);
            autostart::apply_login_item(open);
            log("settings", &format!("openAtLogin={} 已应用开机自启设置", open));
        }
        let _ = self.state.refresh_cache(false);
        s
    }

    pub fn set_game_config(&self, id: &str, patch: Value) -> Value {
        let mut next = patch.as_object().cloned().unwrap_or_default();
        let want_sync_steam = next.remove("syncSteam").and_then(|v| v.as_bool()).unwrap_or(false);
        let patch_launch_args = next.get("launchArgs").cloned();
        if let Some(rest) = id.strip_prefix("steam:") {
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) && next.contains_key("appid") {
                next.insert("appid".to_string(), json!(rest));
            }
        }
        let patch_appid = next.get("appid").cloned();
        let assets_dir = self.state.store.resolve_assets_dir(id);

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
                if netfetch::download_to(&url, &dest, 30_000) {
                    next.insert("customBackground".to_string(), json!(dest.to_string_lossy().to_string()));
                }
            }
        }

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
                    if src_path != dest.as_path() && std::fs::copy(src_path, &dest).is_ok() {
                        next.insert(field.to_string(), json!(dest.to_string_lossy().to_string()));
                    }
                }
            }
        }

        self.state.store.set_game_config(id, &Value::Object(next));

        let mut steam_sync = Value::Null;
        if want_sync_steam {
            let game = self
                .find_game(id)
                .or_else(|| self.state.store.get_manual_games().into_iter().find(|g| vstr(g, "id") == id))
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
                    None => vstr(&self.state.store.get_game_config(id), "launchArgs"),
                };
                steam_sync = match serde_json::to_value(steamlaunch::write(&appid_sync, &args)) {
                    Ok(v) => v,
                    Err(_) => Value::Null,
                };
            }
        }
        let _ = self.state.refresh_cache(false);
        json!({ "ok": true, "steamSync": steam_sync })
    }

    pub fn add_manual_game(&self, game: Value) -> String {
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
        self.state.store.add_manual_game(rec);
        let _ = self.state.refresh_cache(false);
        id
    }

    pub fn remove_game(&self, id: &str) {
        self.state.store.remove_game(id);
        let _ = self.state.refresh_cache(false);
    }

    pub fn add_games(&self, list: &[Value]) -> usize {
        let mut added = 0;
        let mut seq = 0;
        for item in list {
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
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0);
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
            self.state.store.add_manual_game(rec);
            added += 1;
        }
        let _ = self.state.refresh_cache(false);
        added
    }

    pub fn hide_game(&self, id: &str) {
        self.state.store.hide_game(id);
        let _ = self.state.refresh_cache(false);
    }

    pub fn unhide_game(&self, id: &str) {
        self.state.store.unhide_game(id);
        let _ = self.state.refresh_cache(false);
    }

    pub fn hidden_list(&self) -> Vec<Value> {
        let hidden: HashSet<String> = self.state.store.get_hidden_games().into_iter().collect();
        self.state
            .build_all()
            .into_iter()
            .filter(|g| hidden.contains(&vstr(g, "id")))
            .map(|g| json!({ "id": vstr(&g, "id"), "name": vstr(&g, "name"), "platform": vstr(&g, "platform") }))
            .collect()
    }

    /* ----------------------------- 存档目录 ----------------------------- */

    pub fn save_dirs(&self, id: &str) -> Value {
        let Some(game) = self.find_game(id) else {
            return json!({ "ok": false, "message": "未找到该游戏", "dirs": [] });
        };
        let dirs = savesdir::find_save_dirs(&game);
        let custom = game
            .get("saveDir")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| json!(s))
            .unwrap_or(Value::Null);
        let dirs_val = serde_json::to_value(&dirs).unwrap_or_else(|_| json!([]));
        json!({ "ok": true, "dirs": dirs_val, "custom": custom })
    }

    pub fn open_save_dir(&self, id: &str, target: Option<String>) -> Value {
        let Some(game) = self.find_game(id) else {
            return json!({ "ok": false, "message": "未找到该游戏" });
        };
        let mut dir = target.unwrap_or_default();
        if dir.is_empty() {
            let dirs = savesdir::find_save_dirs(&game);
            match dirs.into_iter().find(|d| d.exists) {
                Some(hit) => dir = hit.path,
                None => return json!({ "ok": false, "message": "未找到存档目录，可在「管理」里手动指定" }),
            }
        }
        if !Path::new(&dir).exists() {
            return json!({ "ok": false, "message": format!("目录不存在：{}", dir) });
        }
        if open_folder(&dir) {
            json!({ "ok": true, "path": dir })
        } else {
            json!({ "ok": false, "message": "打开失败" })
        }
    }

    pub fn search_save_online(&self, id: Option<&str>, engine: Option<&str>) -> Value {
        let Some(id) = id else {
            return json!({ "ok": false, "message": "请先选择游戏" });
        };
        let game = self
            .find_game(id)
            .or_else(|| self.state.store.get_manual_games().into_iter().find(|g| vstr(g, "id") == id));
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
        let (url, used_engine) = if engine == Some("search") {
            (format!("https://www.bing.com/search?q={}+save+game+file+location", q), "search")
        } else if !appid.is_empty() && appid.chars().all(|c| c.is_ascii_digit()) {
            (format!("https://steamdb.info/app/{}/", appid), "steamdb")
        } else {
            (format!("https://steamdb.info/search/?a=app&q={}", q), "steamdb")
        };
        if open_external(&url) {
            json!({ "ok": true, "term": term, "url": url, "engine": used_engine })
        } else {
            json!({ "ok": false, "message": "打开浏览器失败" })
        }
    }

    /* ----------------------------- 文件夹扫描 ----------------------------- */

    pub fn scan_folder_async(self: &Arc<Self>, folder: String) {
        let me = self.clone();
        let _ = std::thread::Builder::new().name("folder-scan".into()).spawn(move || {
            let result = if folder.is_empty() || !Path::new(&folder).exists() {
                Vec::new()
            } else {
                scanner::find_exes(&folder)
            };
            me.emit_ev(Ev::ScanFolderDone { result });
        });
    }

    /* ----------------------------- DLC ----------------------------- */

    pub fn dlc_async(self: &Arc<Self>, id: String, force: bool, seq: u64) {
        let me = self.clone();
        let _ = std::thread::Builder::new().name("dlc-query".into()).spawn(move || {
            let result = me.dlc_result(&id, force);
            if force {
                if let Some(items) = result.get("items").and_then(|v| v.as_array()) {
                    let appid = result.get("appid").and_then(|v| v.as_str()).unwrap_or("-");
                    let src = result
                        .get("source")
                        .and_then(|v| v.as_str())
                        .or_else(|| result.get("platform").and_then(|v| v.as_str()))
                        .unwrap_or("-");
                    log("dlc", &format!("缓存更新：appid={} 共 {} 项（{}）", appid, items.len(), src));
                }
            }
            me.emit_ev(Ev::DlcDone { id, seq, result });
        });
    }

    fn dlc_result(&self, id: &str, force: bool) -> Value {
        let game = self
            .find_game(id)
            .or_else(|| self.state.store.get_manual_games().into_iter().find(|g| vstr(g, "id") == id));
        let Some(game) = game else {
            return json!({ "ok": false, "message": "未找到该游戏" });
        };
        let raw = dlc::get_dlc(self.state.store.user_data(), &game, force);
        if raw.get("supported").and_then(|v| v.as_bool()) != Some(true) {
            return json!({
                "ok": true,
                "platform": raw.get("platform").cloned().unwrap_or(Value::Null),
                "supported": false,
                "source": raw.get("source").cloned().unwrap_or_else(|| json!("none")),
                "items": [],
                "note": raw.get("note").cloned().unwrap_or_else(|| json!(""))
            });
        }
        let cfg = self.state.store.get_game_config(id);
        let manual = cfg.get("dlcManual").and_then(|v| v.as_object()).cloned().unwrap_or_default();
        let raw_items: Vec<Value> = raw.get("items").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let merged = dlc::merge_manual(&raw_items, &manual);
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
        json!({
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
        })
    }

    pub fn dlc_set_manual(&self, id: &str, appid_key: &str, checked: bool) {
        let cfg = self.state.store.get_game_config(id);
        let mut cur = cfg.get("dlcManual").and_then(|v| v.as_object()).cloned().unwrap_or_default();
        cur.insert(appid_key.to_string(), json!(checked));
        let cur_val = Value::Object(cur);
        self.state.store.set_game_config(id, &json!({ "dlcManual": cur_val }));
    }

    /* ----------------------------- 音频设备 ----------------------------- */

    pub fn audio_list(&self) -> Value {
        let settings_default = vstr(&self.state.store.get_settings(), "defaultAudioDevice");
        let list = audio::list_devices(false);
        json!({
            "ok": list.ok,
            "default": list.default_device,
            "devices": list.devices,
            "settingsDefault": settings_default,
            "supported": audio::is_supported()
        })
    }

    /* ----------------------------- 电源 ----------------------------- */

    /// 返回 true 表示界面应退出
    pub fn power_action(&self, action: &str) -> Value {
        match action {
            "restart" => match std::env::current_exe() {
                Ok(exe) => match std::process::Command::new(exe).spawn() {
                    Ok(_) => {
                        self.before_exit();
                        self.emit_ev(Ev::Quit);
                        json!({ "ok": true })
                    }
                    Err(e) => json!({ "ok": false, "message": format!("重启失败：{}", e) }),
                },
                Err(e) => json!({ "ok": false, "message": format!("重启失败：{}", e) }),
            },
            "quit" => {
                self.before_exit();
                self.emit_ev(Ev::Quit);
                json!({ "ok": true })
            }
            _ => json!({ "ok": false }),
        }
    }

    pub fn shutdown(&self, seconds: i64) -> Value {
        let t = seconds.clamp(0, 600);
        let msg = format!("PC Game Master 将在 {} 秒后关机", t);
        match hidden_cmd("shutdown").args(["/s", "/t", &t.to_string(), "/c", &msg]).spawn() {
            Ok(_) => json!({ "ok": true, "seconds": t }),
            Err(e) => json!({ "ok": false, "message": format!("关机指令执行失败：{}", e) }),
        }
    }

    pub fn cancel_shutdown(&self) -> Value {
        match hidden_cmd("shutdown").arg("/a").status() {
            Ok(st) if st.success() => json!({ "ok": true, "message": "已取消关机" }),
            Ok(_) => json!({ "ok": false, "message": "没有待执行的关机计划" }),
            Err(e) => json!({ "ok": false, "message": format!("取消失败：{}", e) }),
        }
    }

    /* ----------------------------- 游玩会话收尾 ----------------------------- */

    /// 把主窗口从最小化还原并置前（Win32 直调，不依赖 egui 帧循环是否还在跑）。
    /// 游戏启动后窗口会被最小化；结束后仅发 ViewportCommand 对最小化窗口不一定生效，
    /// 所以这里先同步还原窗口，再让界面线程补 Fullscreen(true)。
    fn restore_window(&self) {
        #[cfg(windows)]
        {
            unsafe {
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE,
                };
                let title: Vec<u16> = "PC Game Master\0".encode_utf16().collect();
                let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
                if !hwnd.is_null() {
                    if IsIconic(hwnd) != 0 {
                        ShowWindow(hwnd, SW_RESTORE);
                    }
                    SetForegroundWindow(hwnd);
                }
            }
        }
    }

    fn on_session_end(&self, game: &Value, rec: &playtime::SessionRecord) {
        self.stop_achievement_watch();
        if rec.counted {
            self.state.store.add_playtime(&vstr(game, "id"), rec.ms, rec.start_at);
        }
        let trainer = vstr(game, "trainer");
        if !trainer.is_empty() {
            let _ = launcher::terminate_trainer(&trainer);
        }
        if rec.reason == "superseded" {
            return;
        }
        self.restore_audio(Some("已切回默认音频通道"));
        let started = matches!(rec.reason.as_str(), "exited" | "manual" | "timeout");
        if !started {
            self.emit_ev(Ev::Status("没有检测到游戏进程，音频已还回默认通道".into()));
            let _ = self.state.refresh_cache(false);
            self.emit_ev(Ev::GamesUpdated);
            return;
        }
        let _ = self.state.refresh_cache(false);
        // 恢复窗口与切回大屏
        let restore_big = self
            .state
            .store
            .get_settings()
            .get("restoreBigScreenOnExit")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        if restore_big {
            self.state.store.set_settings(&json!({ "mode": "fullscreen" }));
            // 先用 Win32 把最小化的窗口还原回来（不依赖界面帧是否在跑），
            // 再发事件让 egui 侧补 Fullscreen(true) + 焦点（窗口可见后事件就能被处理）
            self.restore_window();
            self.emit_ev(Ev::ToBigScreen);
        }
        if !trainer.is_empty() {
            self.emit_ev(Ev::Status("已联动关闭修改器".into()));
        }
        self.emit_ev(Ev::GamesUpdated);
    }
}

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

/// 供 UI 复用的 JSON 小工具
pub fn get_i64(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(|x| x.as_i64()).unwrap_or(0)
}

pub fn get_bool(v: &Value, k: &str, default: bool) -> bool {
    v.get(k).and_then(|x| x.as_bool()).unwrap_or(default)
}

pub fn get_str<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}
