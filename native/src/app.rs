//! 原生界面主应用：状态、事件处理、业务动作与输入（键盘/手柄）。

use crate::backend::{self, Backend, Ev};
use crate::images::ImageCache;
use crate::theme;
use crate::update::{UpdatePhase, UpdateState};
use eframe::egui::{self, Color32, Context, Key, ViewportCommand};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const PLATFORMS: [(&str, &str); 7] = [
    ("all", "全部"),
    ("steam", "Steam"),
    ("epic", "Epic"),
    ("battlenet", "战网"),
    ("ubisoft", "育碧"),
    ("xbox", "Xbox"),
    ("manual", "手动"),
];

pub fn platform_label(p: &str) -> &'static str {
    match p {
        "steam" => "Steam",
        "epic" => "Epic",
        "battlenet" => "战网",
        "ubisoft" => "育碧",
        "xbox" => "Xbox",
        "manual" => "手动",
        _ => "",
    }
}

/* ----------------------------- 各弹窗/子视图状态 ----------------------------- */

pub struct DlcState {
    pub id: String,
    pub seq: u64,
    pub loading: bool,
    pub open: bool,
    pub data: Option<Value>,
    pub error: String,
}

pub struct ManageState {
    pub id: String,
    pub title: String,
    pub appid: String,
    pub custom_name: String,
    pub cover_url: String,
    pub bg_url: String,
    pub cover_path_text: String,
    pub bg_path_text: String,
    pub trainer: Option<String>,
    pub trainer_delay: String,
    pub launch_order: String,
    pub launch_args: String,
    pub launch_args_mode: String,
    pub sync_steam: bool,
    pub steam_args: String,
    pub is_steam: bool,
    pub save_dir: Option<String>,
    pub audio_device: String,
    pub tab: usize,
    pub audio_hint: String,
    pub audio_loading: bool,
}

pub struct SettingsState {
    pub tab: usize,
    pub scan_steam: bool,
    pub scan_epic: bool,
    pub scan_bnet: bool,
    pub scan_ubi: bool,
    pub scan_xbox: bool,
    pub scan_xbox_apps: bool,
    pub open_at_login: bool,
    pub cache_images: bool,
    pub screensaver_on_idle: bool,
    pub screensaver_idle_min: String,
    pub start_platform_first: bool,
    pub platform_wait: String,
    pub bnet_path: Option<String>,
    pub default_audio_device: String,
    pub switch_audio: bool,
    pub audio_devices: Vec<(String, String)>,
    pub audio_default: String,
    pub audio_hint: String,
    pub audio_ok: bool,
    pub mem_text: String,
    pub meta_text: String,
    pub hidden: Vec<Value>,
    pub localize_result: String,
    pub localize_busy: bool,
    pub ach_toast: bool,
    pub ach_position: String,
    pub ach_scale: f32,
    pub ach_style: String,
    pub ach_opacity: f32,
    pub ach_shot: bool,
    pub ach_shots_dir: String,
    pub ach_steam_text: String,
}

pub struct AddState {
    pub name: String,
    pub exe: Option<String>,
    pub cover: Option<String>,
    pub appid: String,
    pub launch_args: String,
    pub meta: Option<Value>,
    pub busy: bool,
}

pub struct ScanState {
    pub folder: String,
    pub results: Vec<(bool, String, String)>, // checked, name, path
    pub scanning: bool,
}

pub struct SaveState {
    pub id: String,
    pub game_name: String,
    pub hint: String,
    pub dirs: Vec<Value>,
    pub online_hint: String,
}

pub struct LaunchArgsState {
    pub id: String,
    pub game_name: String,
    pub args: String,
}

#[derive(Default)]
pub struct GpPrev {
    pub stick_key: String,
    pub stick_at: Option<Instant>,
    pub stick_last: Option<Instant>,
}

/* ----------------------------- 应用 ----------------------------- */

pub struct App {
    pub(crate) backend: Arc<Backend>,
    pub(crate) rx: mpsc::Receiver<Ev>,
    pub(crate) ctx: Context,

    pub(crate) games: Vec<Value>,
    pub(crate) filtered: Vec<Value>,
    pub(crate) selected: usize,
    pub(crate) filter: &'static str,
    pub(crate) search: String,
    pub(crate) mode_desktop: bool,
    pub(crate) window_fullscreen: bool,
    pub(crate) first_frame: bool,
    /// 游戏结束后「还原窗口 → 全屏 → 置前」的兜底截止时间（窗口管理器漏掉首拍命令时重试）
    pub(crate) restore_pending: Option<Instant>,

    pub(crate) detail_id: Option<String>,
    pub(crate) detail_focus: usize,
    pub(crate) dlc: DlcState,
    pub(crate) dlc_scroll: f32,
    pub(crate) bg_fetching: HashSet<String>,
    pub(crate) ctrl_fetching: HashSet<String>,

    pub(crate) manage: Option<ManageState>,
    pub(crate) settings: Option<SettingsState>,
    pub(crate) add: Option<AddState>,
    pub(crate) scan: Option<ScanState>,
    pub(crate) save: Option<SaveState>,
    pub(crate) launch_args: Option<LaunchArgsState>,
    pub(crate) power_confirm: Option<&'static str>,
    pub(crate) gamepad_modal: bool,
    pub(crate) power_menu: bool,
    pub(crate) power_focus: usize,

    pub(crate) shutdown_deadline: Option<Instant>,
    pub(crate) shutdown_left: i64,

    pub(crate) status: Option<(String, Instant)>,

    pub(crate) images: ImageCache,
    pub(crate) audio_devices: Vec<(String, String)>,
    pub(crate) audio_default: String,

    pub(crate) last_input: Instant,
    pub(crate) ss_active: bool,
    pub(crate) ss_idx: usize,
    pub(crate) ss_next: Instant,

    pub(crate) launching: bool,
    pub(crate) game_running: bool,

    pub(crate) scroll_x: f32,
    pub(crate) sidebar_scroll: f32,

    pub(crate) gilrs: Option<gilrs::Gilrs>,
    pub(crate) gp_prev: HashMap<usize, GpPrev>,
    pub(crate) gp_axes: HashMap<usize, [f32; 12]>,
    pub(crate) gp_buttons: HashMap<usize, u32>,
    pub(crate) gp_names: HashMap<usize, String>,

    pub(crate) quit: bool,
    pub(crate) pending_redraw: bool,
    /// 后台挂起：窗口最小化（含游戏启动后自动最小化）期间不渲染、不轮播屏保、不响应手柄界面操作
    pub(crate) suspended: bool,
    /// 后台手柄唤醒线程的暂停开关（挂起时置 true，游戏里按手柄不再反复唤醒界面）
    pub(crate) padwake_paused: Arc<AtomicBool>,
    /// 自动更新提示 / 下载状态（发现新版本时出现；关闭后为 None，不影响当前版本使用）
    pub(crate) update: Option<UpdateState>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        theme::setup(&ctx);
        let (backend, rx) = Backend::new();
        backend.set_ctx(ctx.clone());
        let settings = backend.state.store.get_settings();
        let desktop = settings.get("mode").and_then(|v| v.as_str()) == Some("desktop");
        let games = backend.games();
        let gilrs = gilrs::Gilrs::new().ok();
        let mut app = App {
            backend,
            rx,
            ctx,
            games,
            filtered: Vec::new(),
            selected: 0,
            filter: "all",
            search: String::new(),
            mode_desktop: desktop,
            window_fullscreen: !desktop,
            first_frame: true,
            restore_pending: None,
            detail_id: None,
            detail_focus: 0,
            dlc_scroll: 0.0,
            dlc: DlcState {
                id: String::new(),
                seq: 0,
                loading: false,
                open: false,
                data: None,
                error: String::new(),
            },
            bg_fetching: HashSet::new(),
            ctrl_fetching: HashSet::new(),
            manage: None,
            settings: None,
            add: None,
            scan: None,
            save: None,
            launch_args: None,
            power_confirm: None,
            gamepad_modal: false,
            power_menu: false,
            power_focus: 0,
            shutdown_deadline: None,
            shutdown_left: 10,
            status: None,
            images: ImageCache::new(),
            audio_devices: Vec::new(),
            audio_default: String::new(),
            last_input: Instant::now(),
            ss_active: false,
            ss_idx: 0,
            ss_next: Instant::now(),
            launching: false,
            game_running: false,
            scroll_x: 0.0,
            sidebar_scroll: 0.0,
            gilrs,
            gp_prev: HashMap::new(),
            gp_axes: HashMap::new(),
            gp_buttons: HashMap::new(),
            gp_names: HashMap::new(),
            quit: false,
            pending_redraw: false,
            suspended: false,
            padwake_paused: Arc::new(AtomicBool::new(false)),
            update: None,
        };
        app.apply_filter();
        // 手柄状态变化唤醒线程：只在 XInput 状态变化时唤醒重绘，避免有手柄时持续 60fps 重绘
        crate::padwake::spawn(app.ctx.clone(), app.padwake_paused.clone());
        // 启动完成约 5 秒后，在后台静默做一次工作集回收（相当于最小化时的内存整理）：
        // 启动阶段分配后已闲置的物理页会还给系统，窗口状态与画面不受影响
        let _ = std::thread::Builder::new()
            .name("startup-trim".into())
            .spawn(|| {
                std::thread::sleep(Duration::from_secs(5));
                crate::backend::trim_working_set();
                crate::log::log("app", "启动完成 5 秒后已在后台整理内存（EmptyWorkingSet）");
            });
        // 启动后后台检查 GitHub 最新正式版（延迟 2 秒，不阻塞启动、失败静默）
        app.backend.check_update_async(false);
        app
    }

    /* ----------------------------- 基础工具 ----------------------------- */

    pub fn status(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), Instant::now()));
    }

    pub fn is_modal_open(&self) -> bool {
        self.manage.is_some()
            || self.settings.is_some()
            || self.add.is_some()
            || self.scan.is_some()
            || self.save.is_some()
            || self.launch_args.is_some()
            || self.power_confirm.is_some()
            || self.gamepad_modal
    }

    pub fn selected_game(&self) -> Option<&Value> {
        self.filtered.get(self.selected)
    }

    pub fn game_by_id(&self, id: &str) -> Option<&Value> {
        self.games.iter().find(|g| backend::get_str(g, "id") == id)
    }

    pub fn apply_filter(&mut self) {
        // 挂起期间不保留过滤后的游戏列表副本（省内存），还原时由 exit_suspended 重建
        if self.suspended {
            self.filtered.clear();
            return;
        }
        let term = self.search.trim().to_lowercase();
        let keep_id = self.filtered.get(self.selected).map(|g| backend::get_str(g, "id").to_string());
        self.filtered = self
            .games
            .iter()
            .filter(|g| {
                let plat = backend::get_str(g, "platform");
                let ok_plat = self.filter == "all" || plat == self.filter;
                if !ok_plat {
                    return false;
                }
                if term.is_empty() {
                    return true;
                }
                let name = backend::get_str(g, "name").to_lowercase();
                let name_en = backend::get_str(g, "nameEn").to_lowercase();
                let appid = backend::get_str(g, "appid");
                name.contains(&term) || name_en.contains(&term) || appid.contains(&term)
            })
            .cloned()
            .collect();
        if self.filtered.is_empty() {
            self.selected = 0;
            return;
        }
        if let Some(id) = keep_id {
            if let Some(i) = self.filtered.iter().position(|g| backend::get_str(g, "id") == id) {
                self.selected = i;
                return;
            }
        }
        if self.selected >= self.filtered.len() {
            self.selected = self.filtered.len() - 1;
        }
    }

    pub fn refresh_list(&mut self) {
        self.games = self.backend.games();
        self.apply_filter();
        if let Some(did) = self.detail_id.clone() {
            if !self.games.iter().any(|g| backend::get_str(g, "id") == did) {
                self.close_detail();
            }
        }
    }

    pub fn select(&mut self, i: usize) {
        if self.filtered.is_empty() {
            return;
        }
        self.selected = i.min(self.filtered.len() - 1);
        self.last_input = Instant::now();
        self.pending_redraw = true;
    }

    fn set_mode(&mut self, desktop: bool, persist: bool) {
        self.mode_desktop = desktop;
        let want_fullscreen = !desktop;
        self.window_fullscreen = want_fullscreen;
        self.ctx.send_viewport_cmd(ViewportCommand::Fullscreen(want_fullscreen));
        if persist {
            let _ = self.backend.settings_set(&json!({ "mode": if desktop { "desktop" } else { "fullscreen" } }));
        }
        self.apply_filter();
    }

    pub fn toggle_mode(&mut self) {
        let d = !self.mode_desktop;
        self.set_mode(d, true);
        self.sidebar_scroll = 0.0;
        self.status(if d { "已切换到桌面模式" } else { "已切换到大屏模式" });
    }

    /* ----------------------------- 动作：详情 / 启动 / 隐藏 ----------------------------- */

    /// 载入某款游戏的详情附带数据：DLC 资料 + 缺失的背景 / 手柄支持补全
    fn load_detail_data(&mut self, id: &str) {
        let Some(g) = self.game_by_id(id).cloned() else { return };
        self.dlc.seq += 1;
        self.dlc.id = id.to_string();
        self.dlc.data = None;
        self.dlc.error.clear();
        self.dlc.loading = true;
        self.dlc_scroll = 0.0;
        let seq = self.dlc.seq;
        self.backend.dlc_async(id.to_string(), false, seq);

        // 背景缺失 → 异步补全；手柄支持未知 → 异步补全
        let bg = backend::get_str(&g, "background").to_string();
        let appid = backend::get_str(&g, "appid").to_string();
        if !appid.is_empty() && (bg.is_empty() || bg.starts_with("http")) && self.bg_fetching.insert(appid.clone()) {
            self.backend.metadata_async("detail", appid.clone(), false);
        }
        let cs = backend::get_str(&g, "controllerSupport").to_string();
        if !appid.is_empty()
            && appid.chars().all(|c| c.is_ascii_digit())
            && !matches!(cs.as_str(), "full" | "partial" | "none")
            && self.ctrl_fetching.insert(appid.clone())
        {
            self.backend.metadata_async("detail", appid, false);
        }
    }

    pub fn open_detail(&mut self, id: &str) {
        if self.game_by_id(id).is_none() {
            return;
        }
        self.detail_id = Some(id.to_string());
        self.detail_focus = 0;
        self.load_detail_data(id);
    }

    pub fn close_detail(&mut self) {
        let was_open = self.detail_id.take().is_some();
        self.detail_focus = 0;
        if was_open {
            self.dlc.seq += 1;
            self.dlc.data = None;
            self.dlc.loading = false;
        }
    }

    /// 桌面模式：右侧常驻详情页跟随当前选中的游戏，切换时重载该游戏的 DLC / 元数据
    pub fn sync_desktop_detail(&mut self) {
        if !self.mode_desktop {
            return;
        }
        let Some(id) = self.selected_game().map(|g| backend::get_str(g, "id").to_string()) else {
            return;
        };
        if self.dlc.id != id {
            self.detail_focus = 0;
            self.load_detail_data(&id);
        }
    }

    pub fn launch(&mut self, id: &str, override_args: Option<String>) {
        let Some(g) = self.game_by_id(id).cloned() else { return };
        if override_args.is_none() && backend::get_str(&g, "launchArgsMode") == "ask" {
            self.launch_args = Some(LaunchArgsState {
                id: id.to_string(),
                game_name: backend::get_str(&g, "name").to_string(),
                args: backend::get_str(&g, "launchArgs").to_string(),
            });
            return;
        }
        if self.launching {
            return;
        }
        self.launching = true;
        self.game_running = true;
        self.status(format!("正在启动《{}》…", backend::get_str(&g, "name")));
        self.backend.launch(id.to_string(), override_args);
    }

    pub fn hide_game(&mut self, id: &str) {
        self.backend.hide_game(id);
        self.refresh_list();
        if let Some(g) = self.game_by_id(id) {
            let n = backend::get_str(g, "name").to_string();
            self.status(format!("已隐藏《{}》（可在设置里恢复）", n));
        }
    }

    pub fn hide_current(&mut self) {
        let Some(g) = self.selected_game().cloned() else { return };
        let id = backend::get_str(&g, "id").to_string();
        let name = backend::get_str(&g, "name").to_string();
        if backend::get_str(&g, "platform") == "manual" {
            self.backend.remove_game(&id);
            self.refresh_list();
            self.status(format!("已移除《{}》", name));
        } else {
            self.backend.hide_game(&id);
            self.refresh_list();
            self.status(format!("已隐藏《{}》（可在设置里恢复）", name));
        }
    }

    pub fn open_folder_of(&mut self, g: &Value) {
        let path = backend::get_str(g, "installPath");
        if !path.is_empty() {
            backend::open_folder(path);
        } else {
            self.status("该游戏没有记录安装目录");
        }
    }

    /* ----------------------------- 动作：存档目录 ----------------------------- */

    pub fn open_game_save(&mut self, id: &str) {
        let Some(g) = self.game_by_id(id).cloned() else { return };
        let r = self.backend.save_dirs(id);
        if !backend::get_bool(&r, "ok", false) {
            self.status(backend::get_str(&r, "message").to_string());
            return;
        }
        let dirs: Vec<Value> = r.get("dirs").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        if dirs.len() == 1 {
            let rr = self.backend.open_save_dir(id, Some(backend::get_str(&dirs[0], "path").to_string()));
            let msg = backend::get_str(&rr, "message");
            self.status(if msg.is_empty() { "已打开存档目录".to_string() } else { msg.to_string() });
            return;
        }
        let g_name = backend::get_str(&g, "name").to_string();
        let mut term = backend::get_str(&g, "nameEn").trim().to_string();
        if term.is_empty() {
            term = g_name.trim().to_string();
        }
        let online_hint = if term.is_empty() {
            "该游戏暂无英文名，在线查询可能不准；可先在「管理」里填 Steam appid 抓取英文名。".to_string()
        } else {
            format!("在线查询将以「{}」打开 SteamDB（有 Steam appid 直达游戏详情页，否则站内搜索）；网页搜索作为兜底。", term)
        };
        let hint = if dirs.is_empty() {
            "没有自动探测到存档目录。可用下方按钮手动指定一次，之后就能一键直达；也可以到资料站查一下这款游戏的存档路径。".to_string()
        } else {
            format!("探测到 {} 个可能的存档位置，点任意一个直接打开：", dirs.len())
        };
        self.save = Some(SaveState {
            id: id.to_string(),
            game_name: g_name,
            hint,
            dirs,
            online_hint,
        });
    }

    /* ----------------------------- 动作：管理 / 设置 / 添加 / 扫描 ----------------------------- */

    pub fn open_manage(&mut self, id: &str) {
        let Some(g) = self.game_by_id(id).cloned() else { return };
        let appid = backend::get_str(&g, "appid").to_string();
        let platform = backend::get_str(&g, "platform").to_string();
        let trainer = g.get("trainer").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string());
        let save_dir = g.get("saveDir").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string());
        let audio_device = backend::get_str(&g, "audioDevice").to_string();
        let steam_args = backend::get_str(&g, "steamLaunchOptions").to_string();
        let has_audio = !audio_device.is_empty();
        let mut st = ManageState {
            id: id.to_string(),
            title: format!("管理 · {}", backend::get_str(&g, "name")),
            appid,
            custom_name: backend::get_str(&g, "customName").to_string(),
            cover_url: backend::get_str(&g, "cover").to_string(),
            bg_url: backend::get_str(&g, "background").to_string(),
            cover_path_text: {
                let p = backend::get_str(&g, "customCoverPath");
                if !p.is_empty() {
                    p.to_string()
                } else if backend::get_bool(&g, "hasCustomCover", false) {
                    "已设置".into()
                } else {
                    "未设置（使用在线/默认封面）".into()
                }
            },
            bg_path_text: {
                let p = backend::get_str(&g, "customBackgroundPath");
                if !p.is_empty() {
                    p.to_string()
                } else if backend::get_bool(&g, "hasCustomBg", false) {
                    "已设置".into()
                } else {
                    "未设置".into()
                }
            },
            trainer,
            trainer_delay: backend::get_i64(&g, "trainerDelay").to_string(),
            launch_order: {
                let o = backend::get_str(&g, "launchOrder");
                if o.is_empty() { "game-first".into() } else { o.to_string() }
            },
            launch_args: backend::get_str(&g, "launchArgs").to_string(),
            launch_args_mode: {
                if backend::get_str(&g, "launchArgsMode") == "ask" { "ask".into() } else { "normal".into() }
            },
            sync_steam: true,
            is_steam: platform == "steam" && !backend::get_str(&g, "appid").is_empty(),
            steam_args,
            save_dir,
            audio_device,
            tab: 0,
            audio_hint: String::new(),
            audio_loading: true,
        };
        st.audio_hint = if has_audio {
            "启动时切到指定通道，游戏结束后切回默认通道".into()
        } else {
            "启动该游戏时切到此通道，游戏进程结束后自动切回默认通道。".into()
        };
        self.add = None;
        self.manage = Some(st);
        self.load_audio_devices_into_manage();
    }

    fn load_audio_devices_into_manage(&mut self) {
        let r = self.backend.audio_list();
        let ok = backend::get_bool(&r, "ok", false);
        if ok {
            self.audio_devices = devices_from(&r);
            self.audio_default = r.get("default").and_then(|v| v.as_str()).unwrap_or("").to_string();
        }
        if let Some(m) = &mut self.manage {
            m.audio_loading = false;
            if ok {
                let label = audio_label_of(&self.audio_devices, &m.audio_device);
                let has = !m.audio_device.is_empty();
                m.audio_hint = if has {
                    format!("启动时切到「{}」，游戏结束后切回默认通道", label)
                } else {
                    "启动该游戏时切到此通道，游戏进程结束后自动切回默认通道。".into()
                };
            } else {
                m.audio_hint = "读取音频设备失败（该功能仅支持 Windows）".into();
            }
        }
    }

    pub fn audio_label(&self, id: &str) -> String {
        audio_label_of(&self.audio_devices, id)
    }

    pub fn open_settings(&mut self) {
        let s = self.backend.state.store.get_settings();
        let audio = self.backend.audio_list();
        let audio_ok = backend::get_bool(&audio, "ok", false);
        let devices = if audio_ok { devices_from(&audio) } else { Vec::new() };
        let audio_default = audio.get("default").and_then(|v| v.as_str()).unwrap_or("").to_string();
        self.audio_devices = devices.clone();
        self.audio_default = audio_default.clone();
        let audio_hint = if audio_ok {
            if devices.is_empty() {
                "没有检测到可用的音频输出设备".to_string()
            } else {
                let def_name = devices
                    .iter()
                    .find(|(i, _)| i == &audio_default)
                    .map(|(_, n)| n.clone())
                    .unwrap_or_else(|| "未知设备".into());
                format!("共 {} 个可用输出设备。当前系统默认：{}", devices.len(), def_name)
            }
        } else {
            "读取音频设备失败（该功能仅支持 Windows）".into()
        };
        let mem = self.backend.memory_info();
        let mem_text = format!(
            "当前占用 {} MB（主 {} · 界面 {} · GPU {}）",
            backend::get_i64(&mem, "totalMB"),
            backend::get_i64(&mem, "mainMB"),
            backend::get_i64(&mem, "rendererMB"),
            backend::get_i64(&mem, "gpuMB")
        );
        let meta_text = self.meta_text_now();
        let ach_info = self.backend.achievement_steam_info();
        let ach_steam_text = if backend::get_bool(&ach_info, "found", false) {
            let root = backend::get_str(&ach_info, "root");
            let acct = backend::get_str(&ach_info, "account");
            if acct.is_empty() {
                format!("已检测到 Steam：{}", root)
            } else {
                format!("已检测到 Steam：{}（当前账号 {}）", root, acct)
            }
        } else {
            "未检测到 Steam 安装目录：成就弹窗仅对 Steam 游戏生效".to_string()
        };
        let ach_position = {
            let p = backend::get_str(&s, "achievementToastPosition");
            if p.is_empty() { "bottom-right".to_string() } else { p.to_string() }
        };
        let ach_scale = s
            .get("achievementToastScale")
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0)
            .clamp(0.5, 2.5) as f32;
        let ach_style = {
            let v = backend::get_str(&s, "achievementToastStyle");
            if v.is_empty() { "wow".to_string() } else { v.to_string() }
        };
        let ach_opacity = s
            .get("achievementToastOpacity")
            .and_then(|v| v.as_f64())
            .unwrap_or(100.0)
            .clamp(0.0, 100.0) as f32;
        let ach_info2 = self.backend.achievement_shots_info();
        let ach_shots_dir = backend::get_str(&ach_info2, "dir").to_string();
        self.settings = Some(SettingsState {
            tab: 0,
            scan_steam: backend::get_bool(&s, "scanSteam", false),
            scan_epic: backend::get_bool(&s, "scanEpic", false),
            scan_bnet: backend::get_bool(&s, "scanBattleNet", false),
            scan_ubi: backend::get_bool(&s, "scanUbisoft", false),
            scan_xbox: backend::get_bool(&s, "scanXbox", true),
            scan_xbox_apps: backend::get_bool(&s, "scanXboxApps", true),
            open_at_login: backend::get_bool(&s, "openAtLogin", false),
            cache_images: backend::get_bool(&s, "cacheImages", true),
            screensaver_on_idle: backend::get_bool(&s, "screensaverOnIdle", true),
            screensaver_idle_min: backend::get_i64(&s, "screensaverIdleMin").max(1).to_string(),
            start_platform_first: backend::get_bool(&s, "startPlatformFirst", true),
            platform_wait: backend::get_i64(&s, "platformReadyWaitSec").max(5).to_string(),
            bnet_path: s.get("battleNetLauncher").and_then(|v| v.as_str()).filter(|x| !x.is_empty()).map(|x| x.to_string()),
            default_audio_device: backend::get_str(&s, "defaultAudioDevice").to_string(),
            switch_audio: backend::get_bool(&s, "switchAudioOnLaunch", true),
            audio_devices: devices,
            audio_default,
            audio_hint,
            audio_ok,
            mem_text,
            meta_text,
            hidden: self.backend.hidden_list(),
            localize_result: String::new(),
            localize_busy: false,
            ach_toast: backend::get_bool(&s, "achievementToast", true),
            ach_position,
            ach_scale,
            ach_style,
            ach_opacity,
            ach_shot: backend::get_bool(&s, "achievementScreenshot", true),
            ach_shots_dir,
            ach_steam_text,
        });
    }

    pub fn meta_text_now(&self) -> String {
        let s = self.backend.metadata_stats();
        let net = if backend::get_str(&s, "network") == "chromium" { "系统代理" } else { "直连" };
        let mut msg = format!(
            "信息库 {} 条 · 已命名 {}（中文 {} / 未命名 {}） · 网络走{}",
            backend::get_i64(&s, "records"),
            backend::get_i64(&s, "named"),
            backend::get_i64(&s, "zhName"),
            backend::get_i64(&s, "unnamed"),
            net
        );
        if let Some(last) = s.get("last") {
            if backend::get_i64(last, "at") > 0 {
                msg.push_str(&format!(
                    " · 上次抓取 更新{}/共{}",
                    backend::get_i64(last, "updated"),
                    backend::get_i64(last, "total")
                ));
                if last.get("networkOk").and_then(|v| v.as_bool()) == Some(false) {
                    msg.push_str(" ⚠ 网络失败");
                }
            }
        }
        msg
    }

    pub fn save_settings_modal(&mut self) {
        let Some(st) = self.settings.take() else { return };
        let patch = json!({
            "scanSteam": st.scan_steam,
            "scanEpic": st.scan_epic,
            "scanBattleNet": st.scan_bnet,
            "scanUbisoft": st.scan_ubi,
            "scanXbox": st.scan_xbox,
            "scanXboxApps": st.scan_xbox_apps,
            "battleNetLauncher": st.bnet_path.clone().unwrap_or_default(),
            "openAtLogin": st.open_at_login,
            "cacheImages": st.cache_images,
            "screensaverOnIdle": st.screensaver_on_idle,
            "screensaverIdleMin": st.screensaver_idle_min.trim().parse::<i64>().unwrap_or(3).clamp(1, 120),
            "startPlatformFirst": st.start_platform_first,
            "platformReadyWaitSec": st.platform_wait.trim().parse::<i64>().unwrap_or(15).clamp(5, 120),
            "defaultAudioDevice": st.default_audio_device,
            "switchAudioOnLaunch": st.switch_audio,
            "achievementToast": st.ach_toast,
            "achievementToastPosition": if st.ach_position.is_empty() { "bottom-right".to_string() } else { st.ach_position.clone() },
            "achievementToastScale": ((st.ach_scale.clamp(0.5, 2.5) as f64) * 100.0).round() / 100.0,
            "achievementToastStyle": if st.ach_style.is_empty() { "wow".to_string() } else { st.ach_style.clone() },
            "achievementToastOpacity": st.ach_opacity.clamp(0.0, 100.0).round(),
            "achievementScreenshot": st.ach_shot,
        });
        self.backend.settings_set(&patch);
        self.refresh_list();
        self.status("设置已保存 · 扫描项改动重启后生效（或点右上角刷新）");
    }

    /// 设置页里点「预览弹窗」：按当前界面上的位置 / 缩放 / 样式立即弹一条示例
    pub fn preview_ach_toast(&mut self) {
        let (pos, scale, style, opacity) = match &self.settings {
            Some(st) => (
                st.ach_position.clone(),
                st.ach_scale,
                st.ach_style.clone(),
                st.ach_opacity,
            ),
            None => ("bottom-right".to_string(), 1.0, "wow".to_string(), 100.0),
        };
        self.backend.preview_achievement_toast(&pos, scale, &style, opacity);
        self.status("已弹出成就弹窗预览（约 6 秒）");
    }

    /// 设置页「打开截图文件夹」：打开成就截图总目录
    pub fn open_ach_shots_dir(&mut self) {
        let r = self.backend.open_achievement_shots_root();
        if backend::get_bool(&r, "ok", false) {
            self.status(format!("已打开成就截图目录：{}", backend::get_str(&r, "path")));
        } else {
            let msg = backend::get_str(&r, "message").to_string();
            self.status(if msg.is_empty() { "打开截图目录失败".into() } else { msg });
        }
    }

    /// 详情页「截图」按钮：打开（必要时创建）该游戏的成就截图文件夹
    pub fn open_game_shots(&mut self, id: &str) {
        let Some(g) = self.game_by_id(id).cloned() else { return };
        let name = backend::get_str(&g, "name").to_string();
        let r = self.backend.open_achievement_shots(&name);
        if backend::get_bool(&r, "ok", false) {
            self.status(format!("已打开该游戏的成就截图目录：{}", backend::get_str(&r, "path")));
        } else {
            let msg = backend::get_str(&r, "message").to_string();
            self.status(if msg.is_empty() { "打开截图目录失败".into() } else { msg });
        }
    }

    pub fn open_add(&mut self) {
        self.add = Some(AddState {
            name: String::new(),
            exe: None,
            cover: None,
            appid: String::new(),
            launch_args: String::new(),
            meta: None,
            busy: false,
        });
    }

    pub fn open_scan(&mut self) {
        self.scan = Some(ScanState {
            folder: String::new(),
            results: Vec::new(),
            scanning: false,
        });
    }

    pub fn hide_all_modals(&mut self) {
        self.manage = None;
        self.settings = None;
        self.add = None;
        self.scan = None;
        self.save = None;
        self.launch_args = None;
        self.power_confirm = None;
        self.gamepad_modal = false;
    }

    /* ----------------------------- 事件处理 ----------------------------- */

    pub fn handle_event(&mut self, ev: Ev) {
        match ev {
            Ev::Status(s) => self.status(s),
            Ev::GamesUpdated => {
                self.refresh_list();
                if let Some(st) = &mut self.settings {
                    st.hidden = self.backend.hidden_list();
                }
            }
            Ev::ToBigScreen => {
                self.game_running = false;
                self.exit_suspended();
                self.last_input = Instant::now();
                self.mode_desktop = false;
                self.window_fullscreen = true;
                // 游戏启动时窗口被最小化过：最小化状态下只发 Fullscreen(true) 不会把窗口还原出来
                // （winit 不会自动 unminimize），必须先 Minimized(false) 还原，再全屏，再置前。
                self.ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                self.ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
                self.ctx.send_viewport_cmd(ViewportCommand::Focus);
                // 兜底：窗口管理器还原是异步的，偶尔会吞掉同一拍的全屏请求 → tick 里最多重试 2 秒
                self.restore_pending = Some(Instant::now());
                self.apply_filter();
                self.refresh_list();
            }
            Ev::MemoryTrim => {
                self.images.clear_big();
                // 纹理清掉后稍等一拍，把闲置的工作集物理页还给系统
                std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_millis(400));
                    crate::backend::trim_working_set();
                });
            }
            Ev::Minimize => {
                // 游戏启动：先停掉屏保/动画，再让窗口最小化；真正最小化后 update 会进入挂起
                self.ss_active = false;
                self.ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                self.ctx.request_repaint();
            }
            Ev::SessionEnded => {
                // 游戏会话真正结束（退出 / 超时 / 未检测到进程）：恢复屏保抑制逻辑
                self.game_running = false;
                self.ss_active = false;
                self.last_input = Instant::now();
            }
            Ev::LaunchDone { ok, message } => {
                self.launching = false;
                self.game_running = ok;
                self.refresh_list();
                self.status(message);
            }
            Ev::LocalizeDone { result } => {
                let net = if result.get("network").and_then(|v| v.as_str()) == Some("chromium") {
                    "系统代理"
                } else {
                    "直连"
                };
                let updated = backend::get_i64(&result, "updated");
                let total = backend::get_i64(&result, "total");
                let net_ok = backend::get_bool(&result, "networkOk", true);
                let mut msg = format!("更新 {} / {} 条（{}）", updated, total, net);
                if !net_ok {
                    msg.push_str(" · ⚠ 网络请求失败，请检查代理/网络后重试");
                } else if updated == 0 {
                    msg.push_str(" · 这些游戏 Steam 商店没有中文标题（可在游戏管理里手填显示名）");
                }
                let meta_text = self.meta_text_now();
                if let Some(st) = &mut self.settings {
                    st.localize_busy = false;
                    st.localize_result = format!("上次结果：{}", msg);
                    st.meta_text = meta_text;
                }
                self.refresh_list();
            }
            Ev::Meta { purpose, appid, result } => self.handle_meta(purpose, appid, result),
            Ev::DlcDone { id, seq, result } => {
                if seq == self.dlc.seq && self.dlc.id == id {
                    self.dlc.loading = false;
                    if backend::get_bool(&result, "ok", false) {
                        self.dlc.data = Some(result);
                        self.dlc.error.clear();
                    } else {
                        self.dlc.error = backend::get_str(&result, "message").to_string();
                        self.dlc.data = None;
                    }
                }
            }
            Ev::ScanFolderDone { result } => {
                if let Some(sc) = &mut self.scan {
                    sc.scanning = false;
                    sc.results = result
                        .iter()
                        .map(|it| {
                            (
                                true,
                                backend::get_str(it, "name").to_string(),
                                backend::get_str(it, "path").to_string(),
                            )
                        })
                        .collect();
                }
            }
            Ev::UpdateChecked { info, error, manual } => {
                if let Some(info) = info {
                    let ver = info.version.clone();
                    if self.update.is_none() {
                        self.update = Some(UpdateState::new(info));
                        self.ss_active = false;
                        self.last_input = Instant::now();
                        self.status(format!("发现新版本 v{}，可点击「立即更新」", ver));
                    } else if manual {
                        self.status(format!("发现新版本 v{}", ver));
                    }
                } else if manual {
                    if let Some(err) = error {
                        self.status(format!("检查更新失败：{}", err));
                    } else {
                        self.status(format!(
                            "当前已是最新正式版 v{}",
                            crate::update::current_version()
                        ));
                    }
                }
            }
            Ev::UpdateDownloaded { ok, path, message } => {
                let mut status_msg: Option<String> = None;
                if let Some(u) = &mut self.update {
                    if matches!(u.phase, UpdatePhase::Downloading) {
                        if ok {
                            let p = std::path::PathBuf::from(path);
                            if p.exists() {
                                u.phase = UpdatePhase::Ready {
                                    path: p,
                                    apply_at: Instant::now() + Duration::from_millis(1400),
                                };
                                u.error.clear();
                                status_msg = Some(format!("v{} 下载完成，即将重启完成更新", u.info.version));
                            } else {
                                u.phase = UpdatePhase::Failed;
                                u.error = "下载完成但找不到更新文件".into();
                            }
                        } else {
                            u.phase = UpdatePhase::Failed;
                            u.error = if message.is_empty() { "下载失败".into() } else { message };
                        }
                    }
                }
                if let Some(m) = status_msg {
                    self.status(m);
                }
            }
            Ev::Quit => {
                self.quit = true;
                self.ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn update_meta_in_games(&mut self, appid: &str, meta: &Value) {
        let patch_fields = ["cover", "background", "logo", "controllerSupport", "nameEn"];
        for list in [&mut self.games, &mut self.filtered] {
            for g in list.iter_mut() {
                if backend::get_str(g, "appid") != appid {
                    continue;
                }
                for k in patch_fields {
                    if let Some(v) = meta.get(k) {
                        let s = v.as_str().unwrap_or("");
                        if !s.is_empty() {
                            g[k] = json!(s);
                        }
                    }
                }
            }
        }
        // 若当前选中的游戏背景变化，滚动区域需要刷新（立即模式自动生效）
    }

    fn handle_meta(&mut self, purpose: &'static str, appid: String, result: Value) {
        let ok = backend::get_bool(&result, "ok", false);
        if !ok {
            let msg = backend::get_str(&result, "message").to_string();
            match purpose {
                "add" => {
                    if let Some(a) = &mut self.add {
                        a.busy = false;
                    }
                    self.status(if msg.is_empty() { "查询失败".into() } else { msg });
                }
                "manage" => {
                    self.status(if msg.is_empty() { "查询失败".into() } else { msg });
                }
                _ => {}
            }
            return;
        }
        let missing: Vec<String> = result
            .get("missing")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();
        match purpose {
            "hero" | "detail" => {
                if let Some(meta) = result.get("meta") {
                    self.update_meta_in_games(&appid, meta);
                }
            }
            "add" => {
                let meta = result.get("meta").cloned().unwrap_or(json!({}));
                let name = backend::get_str(&meta, "name").to_string();
                if let Some(a) = &mut self.add {
                    a.busy = false;
                    a.appid = appid.clone();
                    if a.name.trim().is_empty() {
                        a.name = name.clone();
                    }
                    a.meta = Some(meta);
                }
                let miss_tip = if missing.is_empty() {
                    String::new()
                } else {
                    format!("（{}未找到）", missing.join("、"))
                };
                self.status(format!("已查到《{}》{}，可点击添加", if name.is_empty() { appid } else { name }, miss_tip));
            }
            "manage" => {
                let Some(m) = &self.manage else { return };
                let id = m.id.clone();
                self.backend.set_game_config(&id, json!({ "appid": appid }));
                self.manage = None;
                self.refresh_list();
                let name = result
                    .get("meta")
                    .and_then(|m| m.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&appid)
                    .to_string();
                if !missing.is_empty() {
                    self.status(format!(
                        "已补全《{}》，但{}没拿到：Steam 上该游戏没有这张图，可在下方指定本地图片，或配置 SteamGridDB Key",
                        name,
                        missing.join("、")
                    ));
                } else {
                    self.status(format!("已补全《{}》的名称/封面/背景/徽标", name));
                }
            }
            _ => {}
        }
    }

    /* ----------------------------- 输入：键盘 ----------------------------- */

    fn handle_keys(&mut self, ctx: &Context) {
        let typing = ctx.memory(|m| m.focused()).is_some();
        let (keys, scroll, pointer_pos) = ctx.input(|i| {
            (
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::Key { key, pressed: true, .. } => Some(*key),
                        _ => None,
                    })
                    .collect::<Vec<Key>>(),
                i.smooth_scroll_delta,
                i.pointer.hover_pos(),
            )
        });
        let has_key = !keys.is_empty();
        if has_key || scroll.length_sq() > 0.0 {
            self.last_input = Instant::now();
            if self.ss_active {
                self.ss_active = false;
                return;
            }
            if self.game_running {
                self.game_running = false;
            }
        }
        if keys.is_empty() && scroll.length_sq() == 0.0 {
            return;
        }

        // 更新提示弹窗：Enter 执行主操作（立即更新 / 立即重启更新），Esc 关闭提示
        if self.update.is_some() {
            if keys.contains(&Key::Escape) {
                self.dismiss_update();
            } else if !typing && keys.contains(&Key::Enter) {
                self.update_primary_action();
            }
            return;
        }

        // Esc 始终生效
        if keys.contains(&Key::Escape) {
            if self.power_menu {
                self.power_menu = false;
                return;
            }
            if self.is_modal_open() {
                self.hide_all_modals();
                return;
            }
            if self.detail_id.is_some() {
                self.close_detail();
                return;
            }
        }

        // 电源确认弹窗（关机 / 重启 / 关闭）：Enter 确认（Esc 已在上面按取消处理）
        if self.power_confirm.is_some() {
            if !typing && keys.contains(&Key::Enter) {
                self.run_power_confirm();
            }
            return;
        }

        // 弹窗打开时：只处理分页切换等少量按键
        if self.is_modal_open() {
            if !typing {
                let dir = if keys.contains(&Key::ArrowRight) {
                    1
                } else if keys.contains(&Key::ArrowLeft) {
                    -1
                } else {
                    0
                };
                if dir != 0 {
                    if let Some(st) = &mut self.settings {
                        st.tab = ((st.tab as i32 + dir + 5) % 5) as usize;
                    }
                    if let Some(m) = &mut self.manage {
                        m.tab = ((m.tab as i32 + dir + 4) % 4) as usize;
                    }
                }
            }
            return;
        }

        // 电源菜单
        if self.power_menu {
            if keys.contains(&Key::ArrowDown) {
                self.power_focus = (self.power_focus + 1) % 4;
            }
            if keys.contains(&Key::ArrowUp) {
                self.power_focus = (self.power_focus + 3) % 4;
            }
            if keys.contains(&Key::Enter) {
                let action = ["mode", "restart", "quit", "shutdown"][self.power_focus.min(3)];
                self.ask_power(action);
            }
            return;
        }

        // 详情页
        if self.detail_id.is_some() {
            let n = self.detail_action_count();
            if n > 0 {
                if keys.contains(&Key::ArrowRight) || keys.contains(&Key::ArrowDown) {
                    self.detail_focus = (self.detail_focus + 1) % n;
                }
                if keys.contains(&Key::ArrowLeft) || keys.contains(&Key::ArrowUp) {
                    self.detail_focus = (self.detail_focus + n - 1) % n;
                }
            }
            if keys.contains(&Key::Enter) {
                self.activate_detail_action(self.detail_focus);
            }
            if keys.contains(&Key::M) {
                if let Some(id) = self.detail_id.clone() {
                    self.close_detail();
                    self.open_manage(&id);
                }
            }
            return;
        }

        if typing {
            return;
        }

        // 主界面层
        for k in &keys {
            if self.mode_desktop {
                // 桌面模式：左侧列表上下选游戏，右侧详情页左右切按钮焦点，Enter 执行
                match k {
                    Key::ArrowUp => self.move_selection(0, -1),
                    Key::ArrowDown => self.move_selection(0, 1),
                    Key::ArrowLeft => self.cycle_detail_focus(-1),
                    Key::ArrowRight => self.cycle_detail_focus(1),
                    Key::Enter => {
                        let f = self.detail_focus;
                        self.activate_detail_action(f);
                    }
                    Key::F10 => self.toggle_mode(),
                    Key::F11 => {
                        self.window_fullscreen = !self.window_fullscreen;
                        self.ctx.send_viewport_cmd(ViewportCommand::Fullscreen(self.window_fullscreen));
                    }
                    Key::H => self.hide_current(),
                    Key::M => {
                        if let Some(g) = self.selected_game().cloned() {
                            let id = backend::get_str(&g, "id").to_string();
                            self.open_manage(&id);
                        }
                    }
                    Key::Y => self.open_settings(),
                    Key::Delete | Key::Backspace => self.hide_current(),
                    _ => {}
                }
            } else {
                match k {
                    Key::ArrowRight => self.move_selection(1, 0),
                    Key::ArrowLeft => self.move_selection(-1, 0),
                    Key::ArrowDown => self.move_selection(0, 1),
                    Key::ArrowUp => self.move_selection(0, -1),
                    Key::Enter => {
                        if let Some(g) = self.selected_game().cloned() {
                            let id = backend::get_str(&g, "id").to_string();
                            self.open_detail(&id);
                        }
                    }
                    Key::F10 => self.toggle_mode(),
                    Key::F11 => {
                        self.window_fullscreen = !self.window_fullscreen;
                        self.ctx.send_viewport_cmd(ViewportCommand::Fullscreen(self.window_fullscreen));
                    }
                    Key::H => self.hide_current(),
                    Key::M => {
                        if let Some(g) = self.selected_game().cloned() {
                            let id = backend::get_str(&g, "id").to_string();
                            self.open_manage(&id);
                        }
                    }
                    Key::Y => self.open_settings(),
                    Key::Delete | Key::Backspace => self.hide_current(),
                    _ => {}
                }
            }
        }

        // 滚轮：大屏模式横向卷轴（逐格切换），桌面模式滚动侧栏（详情区内的 DLC 列表自行处理）
        if scroll.y != 0.0 {
            if self.mode_desktop {
                let over_sidebar = pointer_pos
                    .map(|p| p.x < 300.0 && p.y > 56.0)
                    .unwrap_or(false);
                if over_sidebar {
                    self.sidebar_scroll = (self.sidebar_scroll - scroll.y * 0.6).max(0.0);
                }
            } else if scroll.y.abs() > 2.0 {
                self.move_selection(if scroll.y > 0.0 { 1 } else { -1 }, 0);
            }
        }
    }

    pub fn move_selection(&mut self, dx: i32, dy: i32) {
        let n = self.filtered.len();
        if n == 0 {
            return;
        }
        if !self.mode_desktop {
            if dx > 0 {
                self.select((self.selected + 1) % n);
            } else if dx < 0 {
                self.select((self.selected + n - 1) % n);
            }
            return;
        }
        // 桌面模式：左侧单列列表，上下（或左右）逐项切换
        let step = dx + dy;
        if step > 0 {
            self.select((self.selected + 1).min(n - 1));
        } else if step < 0 {
            self.select(self.selected.saturating_sub(1));
        }
    }

    pub fn ask_power(&mut self, action: &'static str) {
        self.power_menu = false;
        if action == "mode" {
            self.toggle_mode();
            return;
        }
        self.power_confirm = Some(action);
    }

    pub fn run_power_confirm(&mut self) {
        let Some(action) = self.power_confirm.take() else { return };
        match action {
            "restart" | "quit" => {
                let r = self.backend.power_action(action);
                if !backend::get_bool(&r, "ok", true) {
                    self.status(backend::get_str(&r, "message").to_string());
                }
            }
            "shutdown" => {
                let r = self.backend.shutdown(10);
                if backend::get_bool(&r, "ok", false) {
                    self.shutdown_left = backend::get_i64(&r, "seconds").max(1);
                    self.shutdown_deadline = Some(Instant::now() + Duration::from_secs(self.shutdown_left as u64));
                } else {
                    self.status(backend::get_str(&r, "message").to_string());
                }
            }
            _ => {}
        }
    }

    pub fn cancel_shutdown(&mut self) {
        self.shutdown_deadline = None;
        let r = self.backend.cancel_shutdown();
        let msg = backend::get_str(&r, "message");
        self.status(if msg.is_empty() { "已取消关机".into() } else { msg.to_string() });
    }

    /* ----------------------------- 输入：手柄 ----------------------------- */

    fn handle_gamepad(&mut self, ctx: &Context) {
        self.poll_gamepad(ctx, true);
    }

    /// 读空 gilrs 事件队列并更新按键/轴状态；`dispatch=false` 时只排空队列不产生任何界面操作
    /// （后台挂起时用，避免游戏里按手柄触发管家界面、也避免事件在 gilrs 队列里越积越多）
    fn poll_gamepad(&mut self, ctx: &Context, dispatch: bool) {
        let mut actions: Vec<GpAct> = Vec::new();
        if let Some(g) = &mut self.gilrs {
            loop {
                let Some(ev) = g.next_event() else { break };
                let id = ev.id;
                let idx = id_to_u32(id) as usize;
                match ev.event {
                gilrs::EventType::Connected => {
                    let name = g
                        .connected_gamepad(id)
                        .map(|p| p.name().to_string())
                        .unwrap_or_else(|| "手柄".into());
                    self.gp_names.insert(idx, name.clone());
                    if dispatch {
                        actions.push(GpAct::Connected(name));
                    }
                }
                gilrs::EventType::Disconnected => {
                    self.gp_names.remove(&idx);
                    self.gp_buttons.remove(&idx);
                    self.gp_axes.remove(&idx);
                    self.gp_prev.remove(&idx);
                    if dispatch {
                        actions.push(GpAct::Disconnected);
                    }
                }
                gilrs::EventType::ButtonPressed(b, _) => {
                    let bit = button_bit(b);
                    if bit != 0 {
                        *self.gp_buttons.entry(idx).or_insert(0) |= bit;
                    }
                    if dispatch {
                        actions.push(GpAct::Button(b));
                    }
                }
                gilrs::EventType::ButtonReleased(b, _) => {
                    let bit = button_bit(b);
                    if bit != 0 {
                        let e = self.gp_buttons.entry(idx).or_insert(0);
                        *e &= !bit;
                    }
                }
                gilrs::EventType::AxisChanged(axis, v, _) => {
                    let e = self.gp_axes.entry(idx).or_insert([0.0; 12]);
                    let ai = axis_index(axis);
                    if ai < 12 {
                        e[ai] = v;
                    }
                    if dispatch {
                        actions.push(GpAct::Axis);
                    }
                }
                _ => {}
                }
            }
        }
        if dispatch {
            for act in actions {
                self.apply_gp_action(act, ctx);
            }
        }
    }

    fn apply_gp_action(&mut self, act: GpAct, ctx: &Context) {
        if self.suspended {
            return;
        }
        if matches!(act, GpAct::Connected(_)) || matches!(act, GpAct::Disconnected) {
            self.last_input = Instant::now();
            if let GpAct::Connected(name) = act {
                self.status(format!("手柄已连接：{}", name.chars().take(48).collect::<String>()));
            } else {
                self.status("手柄已断开");
            }
            return;
        }
        self.last_input = Instant::now();
        if self.ss_active {
            self.ss_active = false;
            return;
        }
        // 手柄自检弹窗里只观察不触发，B 关闭
        if self.gamepad_modal {
            if let GpAct::Button(gilrs::Button::East) = act {
                self.gamepad_modal = false;
            }
            return;
        }
        // 更新提示弹窗：A 执行主操作（立即更新 / 立即重启更新），B 关闭提示，X 打开发布页
        if self.update.is_some() {
            if let GpAct::Button(b) = act {
                match b {
                    gilrs::Button::South => self.update_primary_action(),
                    gilrs::Button::East => self.dismiss_update(),
                    gilrs::Button::West => self.open_update_page(),
                    _ => {}
                }
            }
            ctx.request_repaint();
            return;
        }
        // 电源确认弹窗（关机 / 重启 / 关闭）：A 确认，B 取消（桌面模式下同样生效）
        if self.power_confirm.is_some() {
            if let GpAct::Button(b) = act {
                match b {
                    gilrs::Button::South => self.run_power_confirm(),
                    gilrs::Button::East => self.power_confirm = None,
                    _ => {}
                }
            }
            ctx.request_repaint();
            return;
        }
        let layer = self.active_layer();
        if layer == "shutdown" {
            if let GpAct::Button(gilrs::Button::Select) = act {
                self.cancel_shutdown();
            }
            if let GpAct::Button(gilrs::Button::East) = act {
                self.cancel_shutdown();
            }
            return;
        }
        if self.mode_desktop && layer != "power" {
            // 桌面模式：手柄只负责调出电源菜单（默认焦点落在「切换大屏模式」），其余操作都交给键鼠
            if let GpAct::Button(gilrs::Button::Select) = act {
                self.power_menu = true;
                self.power_focus = 0; // 默认落在第一项「切换大屏模式」
                self.last_input = Instant::now();
                self.pending_redraw = true;
                ctx.request_repaint();
            }
            return;
        }
        if let GpAct::Button(gilrs::Button::Select) = act {
            self.power_menu = !self.power_menu;
            if self.power_menu {
                self.power_focus = 0;
            }
            self.pending_redraw = true;
            ctx.request_repaint();
            return;
        }
        if self.mode_desktop {
            // 桌面模式电源菜单内：只响应 A 确定 / B 返回 / Select 关闭，其余按键忽略
            if let GpAct::Button(b) = act {
                match b {
                    gilrs::Button::South => self.advance_layer(),
                    gilrs::Button::East => self.back_layer(),
                    _ => {}
                }
            }
            ctx.request_repaint();
            return;
        }
        match act {
            GpAct::Button(b) => match b {
                // D-Pad 方向键与摇杆统一由 tick_gamepad_stick 做「首次即时 + 长按连发」，避免双触发与重复延迟
                gilrs::Button::South => self.advance_layer(),
                gilrs::Button::East => self.back_layer(),
                gilrs::Button::West => {
                    if layer == "detail" {
                        if let Some(id) = self.detail_id.clone() {
                            self.close_detail();
                            self.open_manage(&id);
                        }
                    } else if layer == "grid" {
                        if let Some(g) = self.selected_game().cloned() {
                            self.open_manage(backend::get_str(&g, "id"));
                        }
                    }
                }
                gilrs::Button::North => {
                    if layer == "detail" {
                        self.close_detail();
                    }
                    self.open_settings();
                }
                gilrs::Button::LeftTrigger => self.cycle_filter(-1),
                gilrs::Button::RightTrigger => self.cycle_filter(1),
                gilrs::Button::Start => self.refresh_list(),
                _ => {}
            },
            // 摇杆/Dpad 轴由 tick 里的 tick_gamepad_stick 按「首次即时 + 长按连发」统一处理
            GpAct::Axis => {}
            _ => {}
        }
        ctx.request_repaint();
    }

    pub fn active_layer(&self) -> &'static str {
        if self.shutdown_deadline.is_some() {
            "shutdown"
        } else if self.power_menu {
            "power"
        } else if self.is_modal_open() || self.update.is_some() {
            "modal"
        } else if self.detail_id.is_some() {
            "detail"
        } else {
            "grid"
        }
    }

    fn nav_focus(&mut self, step: i32, vertical: bool) {
        match self.active_layer() {
            "power" => {
                let _ = vertical;
                self.power_focus = ((self.power_focus as i32 + step + 4) % 4) as usize;
            }
            "detail" => {
                let n = self.detail_action_count();
                if n > 0 {
                    self.detail_focus = ((self.detail_focus as i32 + step + n as i32) % n as i32) as usize;
                }
            }
            "modal" => {
                if !vertical {
                    // 弹窗：左右切分页 / 高亮按钮由鼠标决定，这里只切分页
                    if let Some(st) = &mut self.settings {
                        st.tab = ((st.tab as i32 + step + 6) % 6) as usize;
                    }
                    if let Some(m) = &mut self.manage {
                        m.tab = ((m.tab as i32 + step + 4) % 4) as usize;
                    }
                }
            }
            "grid" => {
                if self.mode_desktop {
                    if vertical {
                        self.move_selection(0, step);
                    } else {
                        self.cycle_detail_focus(step);
                    }
                } else {
                    // 大屏横向卷轴：左右 / 上下都切换到相邻游戏
                    self.move_selection(step, 0);
                }
            }
            _ => {}
        }
    }

    fn advance_layer(&mut self) {
        match self.active_layer() {
            "power" => {
                let action = ["mode", "restart", "quit", "shutdown"][self.power_focus.min(3)];
                self.ask_power(action);
            }
            "detail" => {
                let f = self.detail_focus;
                self.activate_detail_action(f);
            }
            "grid" => {
                if self.mode_desktop {
                    let f = self.detail_focus;
                    self.activate_detail_action(f);
                } else if let Some(g) = self.selected_game().cloned() {
                    self.open_detail(backend::get_str(&g, "id"));
                }
            }
            "shutdown" => {}
            _ => {}
        }
    }

    fn back_layer(&mut self) {
        match self.active_layer() {
            "shutdown" => self.cancel_shutdown(),
            "power" => self.power_menu = false,
            "modal" => self.hide_all_modals(),
            "detail" => self.close_detail(),
            _ => {}
        }
    }

    pub fn cycle_filter(&mut self, dir: i32) {
        let idx = PLATFORMS.iter().position(|(k, _)| *k == self.filter).unwrap_or(0) as i32;
        let n = PLATFORMS.len() as i32;
        let next = ((idx + dir + n) % n) as usize;
        self.filter = PLATFORMS[next].0;
        self.selected = 0;
        self.apply_filter();
        self.status(format!("平台筛选：{}", PLATFORMS[next].1));
    }

    /* ----------------------------- 详情页动作 ----------------------------- */

    fn detail_target_id(&self) -> Option<String> {
        if let Some(id) = &self.detail_id {
            return Some(id.clone());
        }
        if self.mode_desktop {
            return self.selected_game().map(|g| backend::get_str(g, "id").to_string());
        }
        None
    }

    pub fn detail_action_count(&self) -> usize {
        // 大屏全屏详情页只保留「启动游戏」一个动作；桌面嵌入式详情保留完整操作按钮
        if self.detail_id.is_some() && !self.mode_desktop {
            return 1;
        }
        let Some(id) = self.detail_target_id() else { return 0 };
        let Some(g) = self.game_by_id(&id) else { return 0 };
        6 + if backend::get_str(g, "platform") == "manual" { 1 } else { 0 }
    }

    pub fn activate_detail_action(&mut self, idx: usize) {
        let Some(id) = self.detail_target_id() else { return };
        self.activate_detail_action_for(&id, idx);
    }

    pub fn cycle_detail_focus(&mut self, step: i32) {
        let n = self.detail_action_count();
        if n == 0 {
            return;
        }
        self.detail_focus = ((self.detail_focus as i32 + step + n as i32) % n as i32) as usize;
        self.pending_redraw = true;
    }

    fn activate_detail_action_for(&mut self, id: &str, idx: usize) {
        let Some(g) = self.game_by_id(id).cloned() else { return };
        let overlay = self.detail_id.as_deref() == Some(id);
        let id = id.to_string();
        match idx {
            0 => {
                self.launch(&id, None);
                if overlay {
                    self.close_detail();
                }
            }
            1 => {
                if overlay {
                    self.close_detail();
                }
                self.open_manage(&id);
            }
            2 => {
                if overlay {
                    self.close_detail();
                }
                self.open_game_save(&id);
            }
            3 => self.open_folder_of(&g),
            4 => self.open_game_shots(&id),
            5 => {
                if overlay {
                    self.close_detail();
                }
                self.hide_game(&id);
            }
            _ => {
                let is_manual = backend::get_str(&g, "platform") == "manual";
                if overlay {
                    self.close_detail();
                }
                if is_manual {
                    self.backend.remove_game(&id);
                    self.refresh_list();
                    self.status("已移除");
                } else {
                    self.hide_game(&id);
                }
            }
        }
    }

    /* ----------------------------- 后台挂起（最小化） ----------------------------- */

    /// 窗口最小化（游戏启动后自动最小化 / 手动最小化）：进入后台挂起。
    /// 停止渲染与屏保轮播、暂停手柄唤醒、清掉图片纹理等大头内存，随后把闲置物理页还给系统。
    fn enter_suspended(&mut self) {
        if self.suspended {
            return;
        }
        self.suspended = true;
        self.ss_active = false;
        if self.game_running {
            // 游戏运行中：关闭弹窗 / 详情页 / 电源菜单，释放其数据（DLC 列表、详情缓存等）
            self.hide_all_modals();
            self.close_detail();
            self.power_menu = false;
            self.power_confirm = None;
            self.dlc.data = None;
            self.dlc.loading = false;
        }
        // 释放所有图片纹理与解码缓存
        self.images.clear_big();
        // 过滤后的游戏列表是 games 的一份副本，挂起时释放，还原时重建
        self.filtered = Vec::new();
        // 暂停 pad-wake 后台线程：游戏里用手柄时不再反复唤醒界面重绘
        self.padwake_paused.store(true, Ordering::Relaxed);
        std::thread::spawn(|| {
            // 等这一帧把释放后的纹理交还给渲染器、窗口完成最小化
            std::thread::sleep(Duration::from_millis(600));
            crate::backend::trim_working_set();
        });
    }

    /// 窗口从最小化还原：退出挂起，恢复渲染、手柄唤醒与界面操作
    fn exit_suspended(&mut self) {
        if !self.suspended {
            return;
        }
        self.suspended = false;
        self.padwake_paused.store(false, Ordering::Relaxed);
        self.last_input = Instant::now();
        self.apply_filter();
    }

    /* ----------------------------- 自动更新 ----------------------------- */

    /// 关闭更新提示（下载中则同时取消下载）。关闭后当前版本照常使用，可随时从发布页手动下载。
    pub fn dismiss_update(&mut self) {
        if let Some(u) = self.update.take() {
            if matches!(u.phase, UpdatePhase::Downloading) {
                u.cancel.store(true, Ordering::Relaxed);
            }
        }
        self.last_input = Instant::now();
    }

    /// 在系统默认浏览器打开发布页（具体 Release 链接）
    pub fn open_update_page(&mut self) {
        let url = self
            .update
            .as_ref()
            .map(|u| {
                if u.info.page_url.is_empty() {
                    crate::update::RELEASES_PAGE.to_string()
                } else {
                    u.info.page_url.clone()
                }
            })
            .unwrap_or_else(|| crate::update::RELEASES_PAGE.to_string());
        if !backend::open_external(&url) {
            self.status("打开浏览器失败，请手动访问发布页");
        }
    }

    /// 开始后台下载新版本
    pub fn start_update_download(&mut self) {
        let Some(u) = &mut self.update else { return };
        if u.info.asset_url.is_empty() {
            u.phase = UpdatePhase::Failed;
            u.error = "该版本没有可自动下载的安装包，请打开发布页手动下载".into();
            return;
        }
        u.cancel.store(false, Ordering::Relaxed);
        u.progress.store(0, Ordering::Relaxed);
        u.error.clear();
        u.phase = UpdatePhase::Downloading;
        let info = u.info.clone();
        let progress = u.progress.clone();
        let cancel = u.cancel.clone();
        let dest = crate::update::download_target();
        self.backend.download_update_async(info, dest, progress, cancel);
        self.status("开始下载新版本…");
    }

    fn update_fail(&mut self, msg: String) {
        if let Some(u) = &mut self.update {
            u.phase = UpdatePhase::Failed;
            u.error = msg;
        }
    }

    /// 主操作：提示阶段 → 开始下载；下载完成阶段 → 立即重启更新
    pub fn update_primary_action(&mut self) {
        let phase = match &self.update {
            Some(u) => u.phase.clone(),
            None => return,
        };
        match phase {
            UpdatePhase::Prompt | UpdatePhase::Failed => self.start_update_download(),
            UpdatePhase::Downloading => {}
            UpdatePhase::Ready { path, .. } => self.install_update_and_restart(&path),
        }
    }

    /// 启动更新助手覆盖当前程序并退出本进程；新程序会在旧进程退出后自动拉起
    pub fn install_update_and_restart(&mut self, new_exe: &std::path::Path) {
        let target = match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => {
                self.update_fail(format!("无法定位当前程序：{}", e));
                return;
            }
        };
        if !new_exe.exists() {
            self.update_fail("更新文件已丢失，请重试下载".into());
            return;
        }
        if !crate::update::can_write_dir(&target) {
            self.update_fail("当前程序所在目录没有写入权限，请打开发布页手动下载更新".into());
            return;
        }
        match crate::update::spawn_apply(new_exe, &target) {
            Ok(()) => {
                crate::log::log(
                    "update",
                    &format!(
                        "开始安装更新：v{} -> {}（由更新助手覆盖当前程序并重启）",
                        self.update.as_ref().map(|u| u.info.version.as_str()).unwrap_or("?"),
                        target.display()
                    ),
                );
                self.backend.before_exit();
                self.quit = true;
                self.ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            Err(e) => self.update_fail(e),
        }
    }

    /* ----------------------------- 屏保 ----------------------------- */

    /// 摇杆 / D-Pad 方向导航：越过死区立即响应，持续 300ms 后每 85ms 连发（比旧版更跟手、无 D-Pad 双触发）
    fn tick_gamepad_stick(&mut self, ctx: &Context) {
        if self.gp_axes.is_empty() && self.gp_buttons.is_empty() {
            return;
        }
        // 桌面模式只用键鼠，除电源菜单打开时外不响应方向操作
        if self.mode_desktop && !self.power_menu {
            for prev in self.gp_prev.values_mut() {
                prev.stick_key.clear();
                prev.stick_at = None;
                prev.stick_last = None;
            }
            return;
        }
        let now = Instant::now();
        let mut ids: Vec<usize> = self.gp_axes.keys().chain(self.gp_buttons.keys()).copied().collect();
        ids.sort_unstable();
        ids.dedup();
        let mut acts: Vec<(i32, i32)> = Vec::new();
        let mut held = false;
        for id in ids {
            let a = self.gp_axes.get(&id).copied().unwrap_or([0.0; 12]);
            let bs = self.gp_buttons.get(&id).copied().unwrap_or(0);
            let dpad_up = bs & (1 << 12) != 0;
            let dpad_down = bs & (1 << 13) != 0;
            let dpad_left = bs & (1 << 14) != 0;
            let dpad_right = bs & (1 << 15) != 0;
            // 左摇杆优先，其次 D-Pad 按键，最后才看 D-Pad 轴（避免同一操作被按钮 + 轴触发两次）
            let dx = if a[0] > 0.6 {
                1
            } else if a[0] < -0.6 {
                -1
            } else if dpad_right {
                1
            } else if dpad_left {
                -1
            } else if a[2] > 0.5 {
                1
            } else if a[2] < -0.5 {
                -1
            } else {
                0
            };
            // gilrs 在 Windows（WGI 后端）里 Y 轴正方向是「上」：这里统一成 dy > 0 = 下，与方向键 / 菜单一致
            let dy = if a[1] < -0.6 {
                1
            } else if a[1] > 0.6 {
                -1
            } else if dpad_down {
                1
            } else if dpad_up {
                -1
            } else if a[3] < -0.5 {
                1
            } else if a[3] > 0.5 {
                -1
            } else {
                0
            };
            let prev = self.gp_prev.entry(id).or_default();
            if dx == 0 && dy == 0 {
                prev.stick_key.clear();
                prev.stick_at = None;
                prev.stick_last = None;
                continue;
            }
            held = true;
            let key = format!("{},{}", dx, dy);
            if prev.stick_key != key {
                prev.stick_key = key;
                prev.stick_at = Some(now);
                prev.stick_last = Some(now);
                acts.push((dx, dy));
            } else {
                let started = prev.stick_at.unwrap_or(now);
                let last = prev.stick_last.unwrap_or(now);
                if now.duration_since(started) >= Duration::from_millis(300)
                    && now.duration_since(last) >= Duration::from_millis(85)
                {
                    prev.stick_last = Some(now);
                    acts.push((dx, dy));
                }
            }
        }
        for (dx, dy) in acts {
            self.apply_gp_nav(dx, dy);
        }
        if held {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    fn apply_gp_nav(&mut self, dx: i32, dy: i32) {
        self.last_input = Instant::now();
        if self.ss_active {
            self.ss_active = false;
            return;
        }
        if self.gamepad_modal || self.update.is_some() {
            return;
        }
        if self.mode_desktop && !self.power_menu {
            return;
        }
        if dx != 0 {
            self.nav_focus(dx, false);
        } else if dy != 0 {
            self.nav_focus(dy, true);
        }
        self.pending_redraw = true;
    }

    fn tick_screensaver(&mut self, ctx: &Context) {
        // 窗口最小化 / 后台挂起时不跑屏保，也不申请重绘
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if minimized || self.suspended {
            self.ss_active = false;
            return;
        }
        let st = self.backend.state.store.get_settings();
        let enabled = backend::get_bool(&st, "screensaverOnIdle", true);
        let idle_min = backend::get_i64(&st, "screensaverIdleMin").max(1) as u64;
        let blocked = self.game_running
            || self.is_modal_open()
            || self.update.is_some()
            || self.power_menu
            || self.detail_id.is_some();
        if self.ss_active {
            if blocked {
                self.ss_active = false;
                self.last_input = Instant::now();
                return;
            }
            if Instant::now() >= self.ss_next {
                self.ss_idx = self.ss_idx.wrapping_add(1);
                self.ss_next = Instant::now() + Duration::from_secs(5);
            }
            ctx.request_repaint_after(Duration::from_millis(500));
            return;
        }
        if enabled && !blocked {
            // 没有输入时 egui 会休眠不再跑帧；定期唤醒以检查空闲时长
            ctx.request_repaint_after(Duration::from_millis(500));
            if self.last_input.elapsed() >= Duration::from_secs(idle_min * 60) {
                let list = self.screensaver_list();
                if !list.is_empty() {
                    self.ss_active = true;
                    self.ss_idx = 0;
                    self.ss_next = Instant::now() + Duration::from_secs(5);
                }
            }
        }
    }

    pub fn screensaver_list(&self) -> Vec<(String, String, String)> {
        self.games
            .iter()
            .filter_map(|g| {
                let bg = backend::get_str(g, "background");
                let cover = backend::get_str(g, "cover");
                let url = if !bg.is_empty() { bg } else { cover };
                if url.is_empty() {
                    None
                } else {
                    Some((
                        url.to_string(),
                        backend::get_str(g, "name").to_string(),
                        backend::get_str(g, "id").to_string(),
                    ))
                }
            })
            .collect()
    }

    /* ----------------------------- 主循环 ----------------------------- */

    pub fn tick(&mut self, ctx: &Context) {
        // 更新下载进度 / 下载完成后延时自动重启更新
        let ready_to_apply = if let Some(u) = &self.update {
            match &u.phase {
                UpdatePhase::Downloading => {
                    ctx.request_repaint_after(Duration::from_millis(120));
                    None
                }
                UpdatePhase::Ready { path, apply_at } => {
                    if Instant::now() >= *apply_at {
                        Some(path.clone())
                    } else {
                        ctx.request_repaint_after(Duration::from_millis(100));
                        None
                    }
                }
                _ => None,
            }
        } else {
            None
        };
        if let Some(path) = ready_to_apply {
            self.install_update_and_restart(&path);
            if self.quit {
                return;
            }
        }
        // 游戏结束恢复兜底：窗口还在最小化 / 还没真正全屏时补发命令（最多重试 2 秒）
        if let Some(t) = self.restore_pending {
            let (minimized, fullscreen) = ctx.input(|i| {
                let v = i.viewport();
                (v.minimized.unwrap_or(false), v.fullscreen.unwrap_or(false))
            });
            if (!minimized && fullscreen) || t.elapsed() > Duration::from_millis(2000) {
                self.restore_pending = None;
            } else {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
                ctx.request_repaint_after(Duration::from_millis(150));
            }
        }
        // 状态提示过期
        if let Some((_, t)) = &self.status {
            if t.elapsed() > Duration::from_millis(2600) {
                self.status = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        }
        // 关机倒计时
        if let Some(dl) = self.shutdown_deadline {
            let now = Instant::now();
            if now >= dl {
                self.shutdown_deadline = None;
                self.shutdown_left = 0;
            } else {
                let left = (dl - now).as_secs_f64().ceil() as i64;
                self.shutdown_left = left.max(1);
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        }
        self.tick_gamepad_stick(ctx);
        self.tick_screensaver(ctx);

        // 鼠标活动
        let pointer_moved = ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::PointerMoved(_)
                        | egui::Event::PointerButton { .. }
                        | egui::Event::MouseWheel { .. }
                        | egui::Event::Key { .. }
                )
            })
        });
        if pointer_moved {
            self.last_input = Instant::now();
            if self.ss_active {
                self.ss_active = false;
                self.last_input = Instant::now();
            }
            if self.game_running {
                self.game_running = false;
            }
        }

        // 平滑滚动（选中项居中）
        if self.pending_redraw {
            ctx.request_repaint();
            self.pending_redraw = false;
        }
    }

    pub fn refresh_audio_cache(&mut self) -> Value {
        let r = self.backend.audio_list();
        if backend::get_bool(&r, "ok", false) {
            self.audio_devices = devices_from(&r);
            self.audio_default = r.get("default").and_then(|v| v.as_str()).unwrap_or("").to_string();
        }
        r
    }
}

/* ----------------------------- 手柄辅助 ----------------------------- */

enum GpAct {
    Connected(String),
    Disconnected,
    Button(gilrs::Button),
    Axis,
}

fn id_to_u32(id: gilrs::GamepadId) -> u32 {
    let s = format!("{:?}", id);
    s.chars().filter(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0)
}

fn button_bit(b: gilrs::Button) -> u32 {
    match b {
        gilrs::Button::South => 1 << 0,
        gilrs::Button::East => 1 << 1,
        gilrs::Button::West => 1 << 2,
        gilrs::Button::North => 1 << 3,
        gilrs::Button::LeftTrigger => 1 << 4,
        gilrs::Button::RightTrigger => 1 << 5,
        gilrs::Button::Select => 1 << 6,
        gilrs::Button::Start => 1 << 7,
        gilrs::Button::DPadUp => 1 << 12,
        gilrs::Button::DPadDown => 1 << 13,
        gilrs::Button::DPadLeft => 1 << 14,
        gilrs::Button::DPadRight => 1 << 15,
        _ => 0,
    }
}

fn axis_index(a: gilrs::Axis) -> usize {
    match a {
        gilrs::Axis::LeftStickX => 0,
        gilrs::Axis::LeftStickY => 1,
        gilrs::Axis::DPadX => 2,
        gilrs::Axis::DPadY => 3,
        _ => 11,
    }
}

pub(crate) fn audio_label_of(devices: &[(String, String)], id: &str) -> String {
    devices
        .iter()
        .find(|(i, _)| i == id)
        .map(|(_, n)| n.clone())
        .unwrap_or_else(|| if id.is_empty() { "未知设备".into() } else { id.to_string() })
}

pub(crate) fn devices_from(list_resp: &Value) -> Vec<(String, String)> {
    list_resp
        .get("devices")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|d| {
                    (
                        backend::get_str(d, "id").to_string(),
                        backend::get_str(d, "name").to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

impl eframe::App for App {
    /// 每帧清屏用不透明的主题底色（eframe 默认是 alpha=180 的半透明深灰；
    /// 透明/半透明清屏帧被串流采集到会发灰发白，这里直接铺成不透明底色）
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BG.to_normalized_gamma_f32()
    }

    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        if self.first_frame {
            self.first_frame = false;
            let full = !self.mode_desktop;
            self.window_fullscreen = full;
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(full));
            if !full {
                let (ww, wh) = (1280.0_f32, 760.0_f32);
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(egui::vec2(ww, wh)));
                // egui 0.32 没有 Center 命令，用显示器尺寸自己居中
                if let Some(ms) = ctx.input(|i| i.viewport().monitor_size) {
                    let x = ((ms.x - ww) * 0.5).max(0.0);
                    let y = ((ms.y - wh) * 0.5).max(0.0);
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(x, y)));
                }
            }
            let me = self.backend.clone();
            std::thread::spawn(move || {
                me.warm_metadata();
            });
        }

        while let Ok(ev) = self.rx.try_recv() {
            self.handle_event(ev);
        }

        // 最小化（含游戏启动后的自动最小化）：进入后台挂起，不渲染、不轮播屏保。
        // restore_pending 期间说明刚收到 ToBigScreen 正在还原窗口，本帧的视口信息可能还是旧的「已最小化」，不要误挂起
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if minimized && !self.suspended && self.restore_pending.is_none() {
            self.enter_suspended();
        } else if !minimized && self.suspended {
            self.exit_suspended();
        }
        if self.suspended {
            // 只排空手柄事件（不触发界面操作），低频心跳确保 gilrs 队列不堆积、
            // 且窗口被还原时能及时醒来；不重绘、不请求高频重绘
            self.poll_gamepad(ctx, false);
            ctx.request_repaint_after(Duration::from_millis(1000));
            return;
        }

        self.images.begin_frame();

        self.handle_keys(ctx);
        self.handle_gamepad(ctx);
        self.tick(ctx);

        if ctx.input(|i| i.viewport().close_requested()) && !self.quit {
            self.quit = true;
            self.backend.before_exit();
        }
        if self.launching || self.ss_active {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if self.gilrs.is_some() {
            // 注意：不要在有手柄时持续 60fps 重绘。Sunshine/Moonlight 等桌面串流会虚拟出
            // 一个 Xbox 手柄，若因此让全屏窗口一直提交帧，本机全屏画面会出现闪烁。
            // 手柄状态变化由 pad-wake 后台线程即时唤醒重绘（见 padwake.rs），
            // 这里只保留 200ms 低频心跳：兜底发现新接入手柄，以及唤醒窗口（WGI 独有设备）。
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        let screen = ctx.screen_rect();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG).inner_margin(0))
            .show(ctx, |ui| {
                ui.painter().rect_filled(screen, 0, theme::BG);
                if self.ss_active {
                    self.paint_screensaver(ui);
                    return;
                }
                let detail_open = self.detail_id.is_some();
                if detail_open {
                    self.paint_detail(ui);
                } else {
                    self.paint_home(ui);
                }
                // 电源菜单 / 弹窗 / 关机条 / 状态提示
                if self.power_menu {
                    self.paint_power_menu(ui);
                }
                self.paint_modals(ui);
                self.paint_shutdown_bar(ui);
                self.paint_status(ui);
            });
    }
}

/// 给 egui 颜色辅助：把 Color32 变亮/变暗
pub fn lighten(c: Color32, f: f32) -> Color32 {
    Color32::from_rgb(
        (c.r() as f32 + (255.0 - c.r() as f32) * f).min(255.0) as u8,
        (c.g() as f32 + (255.0 - c.g() as f32) * f).min(255.0) as u8,
        (c.b() as f32 + (255.0 - c.b() as f32) * f).min(255.0) as u8,
    )
}
