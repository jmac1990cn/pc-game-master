//! 游玩时长统计（移植自原 src/playtime.js）。
//!
//! 两个来源，优先级从高到低：
//!   1) 平台数据 —— Steam 客户端把每个游戏的累计时长写在本地
//!      `<SteamPath>\userdata\<账号>\config\localconfig.vdf` 的
//!      Software/Valve/Steam/apps/<appid>/Playtime（单位：分钟），并且带 LastPlayed 时间戳。
//!      Epic / 战网 / 育碧 / Xbox 没有可离线读取的本地时长（都在各自云端账号里），因此跳过。
//!   2) 本地计时 —— 启动游戏后监视进程，进程退出时把本次时长累加到配置里，覆盖所有平台。
//!
//! 展示规则：平台有数据就用平台数据（跨机器、跨重装都准），没有才用本地累计（见 games.rs）。
//!
//! 与原版的差异：
//!   - 进程探测不再起 `tasklist` / PowerShell：一次 Toolhelp 快照同时拿到进程名与完整 exe 路径；
//!   - 会话监视用独立后台线程 + Condvar 唤醒（替代 Node 的 setTimeout），
//!     结算回调（onEnd）仍在「确认退出」时同步触发，语义与原版一致。

#![allow(dead_code)]

use crate::games::vstr;
use crate::log::log;
use crate::vdf::{block_at, find_block};
use regex::{Regex, RegexBuilder};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/* ------------------------------------------------------------------ Steam */

const STEAM_TTL: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SteamPlay {
    /// 累计总时长（分钟）
    pub minutes: i64,
    /// 近两周时长（分钟，Steam 只在近两周玩过时写这个键）
    pub minutes2wks: i64,
    /// 最后游玩时间戳（秒）
    pub last_played: i64,
}

fn re_apps() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#""(\d{2,8})"\s*\{"#).unwrap())
}

fn re_playtime() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| RegexBuilder::new(r#""Playtime"\s*"(\d+)""#).case_insensitive(true).build().unwrap())
}

fn re_playtime_2wks() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| RegexBuilder::new(r#""Playtime2wks"\s*"(\d+)""#).case_insensitive(true).build().unwrap())
}

fn re_last_played() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| RegexBuilder::new(r#""LastPlayed"\s*"(\d+)""#).case_insensitive(true).build().unwrap())
}

fn cap_u64(re: &Regex, text: &str) -> i64 {
    re.captures(text)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<i64>().ok())
        .unwrap_or(0)
}

/// 解析一份 localconfig.vdf 文本里的游玩时长（纯函数，便于单测）。
/// localconfig.vdf 里每个 appid 块通常含 Playtime / Playtime2wks / LastPlayed，三者同级。
pub fn parse_localconfig_playtime(text: &str) -> HashMap<String, SteamPlay> {
    let mut map: HashMap<String, SteamPlay> = HashMap::new();
    let Some(software) = find_block(text, "Software", 0) else {
        return map;
    };
    let Some(valve) = find_block(&software.text, "Valve", 0) else {
        return map;
    };
    let Some(steam) = find_block(&valve.text, "Steam", 0) else {
        return map;
    };
    let Some(apps) = find_block(&steam.text, "apps", 0) else {
        return map;
    };

    for m in re_apps().captures_iter(&apps.text) {
        let Some(whole) = m.get(0) else { continue };
        let Some(appid) = m.get(1) else { continue };
        // 正则以 "\s*\{" 结尾，最后一个字节就是配对起点 '{'
        let open = whole.end() - 1;
        let Some(blk) = block_at(&apps.text, open) else { continue };
        if !re_playtime().is_match(&blk.text) && !re_playtime_2wks().is_match(&blk.text) && !re_last_played().is_match(&blk.text) {
            continue;
        }
        let minutes = cap_u64(re_playtime(), &blk.text);
        let minutes2wks = cap_u64(re_playtime_2wks(), &blk.text);
        let last_played = cap_u64(re_last_played(), &blk.text);
        let cur = map.entry(appid.as_str().to_string()).or_default();
        cur.minutes = cur.minutes.max(minutes);
        cur.minutes2wks = cur.minutes2wks.max(minutes2wks);
        cur.last_played = cur.last_played.max(last_played);
    }
    map
}

type SteamCache = Mutex<Option<(Instant, HashMap<String, SteamPlay>)>>;

fn steam_cache() -> &'static SteamCache {
    static CACHE: OnceLock<SteamCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn load_steam_playtime() -> Option<HashMap<String, SteamPlay>> {
    let steam_path = crate::registry::read_value("HKCU\\Software\\Valve\\Steam", "SteamPath")?;
    let steam_dir = Path::new(&steam_path);
    if !steam_dir.exists() {
        return None;
    }
    let userdata = steam_dir.join("userdata");
    if !userdata.exists() {
        return None;
    }
    let mut accounts: Vec<PathBuf> = match std::fs::read_dir(&userdata) {
        Ok(rd) => rd
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                let digits = !name.is_empty() && name.chars().all(|c| c.is_ascii_digit());
                digits && e.file_type().map(|t| t.is_dir()).unwrap_or(false)
            })
            .map(|e| e.path())
            .collect(),
        Err(_) => return None,
    };
    if accounts.is_empty() {
        return None;
    }
    accounts.sort();

    let mut merged: HashMap<String, SteamPlay> = HashMap::new();
    for acc in accounts {
        let file = acc.join("config").join("localconfig.vdf");
        if !file.exists() {
            continue;
        }
        let Ok(bytes) = std::fs::read(&file) else { continue };
        if bytes.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for (appid, p) in parse_localconfig_playtime(&text) {
            let cur = merged.entry(appid).or_default();
            cur.minutes = cur.minutes.max(p.minutes);
            cur.minutes2wks = cur.minutes2wks.max(p.minutes2wks);
            cur.last_played = cur.last_played.max(p.last_played);
        }
    }
    Some(merged)
}

/// 读取 Steam 本地游玩时长（120 秒缓存）。
/// 拿不到 Steam 路径 / userdata / 账号目录时返回空表且不写缓存（下次再试）。
pub fn read_steam_playtime() -> HashMap<String, SteamPlay> {
    {
        let guard = steam_cache().lock().unwrap();
        if let Some((at, data)) = guard.as_ref() {
            if at.elapsed() < STEAM_TTL {
                return data.clone();
            }
        }
    }
    match load_steam_playtime() {
        None => HashMap::new(),
        Some(map) => {
            *steam_cache().lock().unwrap() = Some((Instant::now(), map.clone()));
            map
        }
    }
}

pub fn invalidate_steam_cache() {
    *steam_cache().lock().unwrap() = None;
}

/* ------------------------------------------------------------------ 进程监视 */

const MAX_NAMES: usize = 40; // 候选进程名上限
const SCAN_MAX_DEPTH: u32 = 3; // 递归深度：覆盖 …\game\bin\win64\cs2.exe 这类深层主程序
const SCAN_MAX_DIRS: u32 = 400; // 目录预算：超大游戏目录也不至于拖慢启动

const POLL_MS: u64 = 10_000; // 轮询间隔（启动前置期：还没确认见到游戏进程，低频）
const POLL_MS_ACTIVE: u64 = 3_000; // 已确认游戏在跑后：更密地轮询，更快发现退出
const EXIT_CONFIRM_MS: u64 = 2_000; // 发现进程不见后，隔多久做一次强确认
const PATH_CHECK_EVERY: u64 = 3; // 进程名没命中时，每 N 轮做一次「按安装目录核对」
const START_GRACE_MS: u64 = 6 * 60 * 1000; // 6 分钟内没见过进程才放弃
const MAX_SESSION_MS: u64 = 24 * 60 * 60 * 1000;
const MIN_RECORD_MS: i64 = 60 * 1000; // 不足 1 分钟不计入

fn re_skip_proc() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^(unins\d+|vc_redist|dxwebsetup|dotnetfx|dotnet|setup|install|repair|patch|crashsender|crashreport|unitycrashhandler|unitycrashhandler64|steam|steamwebhelper|gameoverlayui|epicgameslauncher|epicwebhelper|battle\.net|battle\.net\slauncher|agent|ubisoftconnect|ubisoftgamelauncher|upc|gamingservices|xboxpcapp|gamebar|explorer|cmd|conhost|node|electron|\w*helper|\w*updater|\w*launcher)\.exe$",
        )
        .unwrap()
    })
}

fn re_skip_dir() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(redist|_commonredist|commonredist|support|directx|vcredist|dotnet|deps|engine|plugins|sdk|thirdparty|tools|extras)$").unwrap()
    })
}

fn basename(p: &str) -> &str {
    p.rsplit(['\\', '/']).next().unwrap_or(p)
}

fn parent_dir(p: &str) -> Option<String> {
    let path = Path::new(p);
    let parent = path.parent()?;
    let s = parent.to_string_lossy().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// 从游戏记录推断「它跑起来会是什么进程名」。
/// 按目录广度优先递归（上限 SCAN_MAX_DEPTH 层）：主程序常常不在安装根目录，
/// 例如 CS2 是 …\Counter-Strike Global Offensive\game\bin\win64\cs2.exe。
pub fn candidate_names(game: &Value) -> Vec<String> {
    let skip_proc = re_skip_proc();
    let skip_dir = re_skip_dir();
    let mut names: Vec<String> = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    fn add_path(p: &str, skip_proc: &Regex, names: &mut Vec<String>, seen: &mut HashSet<String>) {
        if p.is_empty() {
            return;
        }
        let base = basename(p).to_lowercase();
        if !base.ends_with(".exe") {
            return;
        }
        if skip_proc.is_match(&base) {
            return;
        }
        if names.len() < MAX_NAMES && seen.insert(base.clone()) {
            names.push(base);
        }
    }

    let exe = vstr(game, "executable");
    add_path(&exe, skip_proc, &mut names, &mut seen_names);

    let mut queue: VecDeque<(PathBuf, u32)> = VecDeque::new();
    let mut initial: Vec<String> = Vec::new();
    if !exe.is_empty() {
        if let Some(d) = parent_dir(&exe) {
            initial.push(d);
        }
    }
    let install = vstr(game, "installPath");
    if !install.is_empty() {
        initial.push(install);
    }
    for d in initial {
        if !Path::new(&d).exists() {
            continue;
        }
        if queue.iter().any(|(q, _)| q.to_string_lossy() == d.as_str()) {
            continue;
        }
        queue.push_back((PathBuf::from(d), 0));
    }

    let mut visited: u32 = 0;
    while let Some((dir, depth)) = queue.pop_front() {
        if names.len() >= MAX_NAMES || visited >= SCAN_MAX_DIRS {
            break;
        }
        visited += 1;
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            if names.len() >= MAX_NAMES {
                break;
            }
            let Ok(ft) = e.file_type() else { continue };
            let full = e.path();
            if ft.is_file() {
                add_path(&full.to_string_lossy(), skip_proc, &mut names, &mut seen_names);
            } else if ft.is_dir() && depth < SCAN_MAX_DEPTH {
                let ename = e.file_name().to_string_lossy().to_string();
                if !skip_dir.is_match(&ename) {
                    queue.push_back((full, depth + 1));
                }
            }
        }
    }
    names
}

fn normalize_dir_prefix(d: &str) -> String {
    let mut s = d.replace('/', "\\").to_lowercase();
    while s.ends_with('\\') {
        s.pop();
    }
    s.push('\\');
    s
}

/// 该游戏的安装目录前缀（小写、统一反斜杠、带尾部反斜杠），用于「按进程路径核对」
pub fn game_dirs(game: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |d: &str| {
        if d.is_empty() {
            return;
        }
        if !Path::new(d).exists() {
            return;
        }
        let s = normalize_dir_prefix(d);
        if !out.contains(&s) {
            out.push(s);
        }
    };
    let install = vstr(game, "installPath");
    push(&install);
    let exe = vstr(game, "executable");
    if !exe.is_empty() {
        if let Some(d) = parent_dir(&exe) {
            push(&d);
        }
    }
    out
}

/// 纯函数：给定的进程名 / 进程路径里，有没有这个游戏。
/// 两个信号是「或」的关系：进程名列表常常推断不到真正的主程序（平台拉起的、
/// 深层目录里的、可执行名和目录名不一样的），所以安装目录前缀匹配必须独立生效。
pub fn match_running(names: &[String], procs: &HashSet<String>, dirs: &[String], paths: &[String]) -> bool {
    if !names.is_empty() && !procs.is_empty() {
        for n in names {
            if procs.contains(&n.to_lowercase()) {
                return true;
            }
        }
    }
    if !dirs.is_empty() && !paths.is_empty() {
        for p in paths {
            let lp = p.replace('/', "\\").to_lowercase();
            for d in dirs {
                let ld = d.replace('/', "\\").to_lowercase();
                if lp.starts_with(&ld) {
                    return true;
                }
            }
        }
    }
    false
}

fn list_process_names() -> HashSet<String> {
    crate::procs::list_processes(false)
        .into_iter()
        .map(|p| p.name.to_lowercase())
        .filter(|n| !n.is_empty())
        .collect()
}

fn list_process_paths() -> Vec<String> {
    crate::procs::list_processes(true)
        .into_iter()
        .filter_map(|p| p.exe_path)
        .filter(|p| p.to_lowercase().ends_with(".exe"))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeVia {
    Name,
    Path,
    Miss,
    Skip,
    Unknown,
}

impl ProbeVia {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProbeVia::Name => "name",
            ProbeVia::Path => "path",
            ProbeVia::Miss => "miss",
            ProbeVia::Skip => "skip",
            ProbeVia::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeResult {
    pub running: bool,
    pub via: ProbeVia,
}

#[derive(Debug, Clone, Copy)]
pub struct ProbeInput<'a> {
    pub names: &'a [String],
    pub dirs: &'a [String],
    pub seen: bool,
    pub ticks: u64,
}

/// 一次运行状态探测。
///   name / path —— 确认在跑；
///   miss        —— 确认不在（可以结算）；
///   skip / unknown —— 本轮证据不足，不能据此判定「已退出」。
fn real_probe(input: &ProbeInput, deep: bool) -> ProbeResult {
    let procs = list_process_names();
    let name_known = !procs.is_empty();
    if name_known && match_running(input.names, &procs, &[], &[]) {
        return ProbeResult { running: true, via: ProbeVia::Name };
    }

    let can_path = !input.dirs.is_empty();
    // 路径核对开销大，按需节流；deep 时无条件执行
    let want_path = can_path && (deep || !name_known || !input.seen || input.ticks % PATH_CHECK_EVERY == 0);
    if !want_path {
        if !can_path && name_known && !input.names.is_empty() {
            return ProbeResult { running: false, via: ProbeVia::Miss };
        }
        return ProbeResult {
            running: false,
            via: if can_path { ProbeVia::Skip } else { ProbeVia::Unknown },
        };
    }

    let paths = list_process_paths();
    if !paths.is_empty() && match_running(&[], &HashSet::new(), input.dirs, &paths) {
        return ProbeResult { running: true, via: ProbeVia::Path };
    }
    if !paths.is_empty() {
        return ProbeResult { running: false, via: ProbeVia::Miss };
    }
    if name_known && !input.names.is_empty() {
        return ProbeResult { running: false, via: ProbeVia::Miss };
    }
    ProbeResult { running: false, via: ProbeVia::Unknown }
}

/* ------------------------------------------------------------------ 会话 */

/// 会话结束时交给 onEnd 的记录（字段与原版 record 对齐）
#[derive(Debug, Clone)]
pub struct SessionRecord {
    pub game: Value,
    /// 会话开始时间（毫秒时间戳）
    pub start_at: i64,
    /// 会话结束时间（毫秒时间戳）
    pub end_at: i64,
    /// 计入时长（从首次见到进程或手动结束时起算，不足 1 分钟不计）
    pub ms: i64,
    /// 是否确认见到过游戏进程
    pub seen: bool,
    /// 确认见到的方式：name / path
    pub via: Option<String>,
    /// 是否计入本地时长
    pub counted: bool,
    /// 结束原因：exited / manual / timeout / superseded / never-started / undetectable
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct ActiveSession {
    pub game_id: String,
    pub start_at: i64,
    pub seen: bool,
}

#[derive(Debug, Clone, Copy)]
struct Timings {
    poll_ms: u64,
    poll_active_ms: u64,
    exit_confirm_ms: u64,
    start_grace_ms: u64,
    max_session_ms: u64,
    min_record_ms: i64,
}

impl Default for Timings {
    fn default() -> Self {
        Timings {
            poll_ms: POLL_MS,
            poll_active_ms: POLL_MS_ACTIVE,
            exit_confirm_ms: EXIT_CONFIRM_MS,
            start_grace_ms: START_GRACE_MS,
            max_session_ms: MAX_SESSION_MS,
            min_record_ms: MIN_RECORD_MS,
        }
    }
}

type ProbeFn = Arc<dyn Fn(&ProbeInput, bool) -> ProbeResult + Send + Sync>;
type EndCallback = Box<dyn FnOnce(SessionRecord) + Send>;

struct SessionCtl {
    game_id: String,
    start_at: i64,
    seen: AtomicBool,
    /// None=运行中；Some(reason)=外部请求停止（manual / superseded）
    cancel: Mutex<Option<&'static str>>,
    cv: Condvar,
}

impl SessionCtl {
    /// 等待 dur 或直到被请求停止；返回停止原因
    fn wait_cancel(&self, dur: Duration) -> Option<&'static str> {
        let guard = self.cancel.lock().unwrap();
        if let Some(r) = *guard {
            return Some(r);
        }
        if dur.is_zero() {
            return None;
        }
        let (guard, _) = self.cv.wait_timeout_while(guard, dur, |c| c.is_none()).unwrap();
        *guard
    }

    fn request_stop(&self, reason: &'static str) {
        let mut g = self.cancel.lock().unwrap();
        if g.is_none() {
            *g = Some(reason);
        }
        self.cv.notify_all();
    }
}

struct ActiveSlot {
    id: u64,
    ctl: Arc<SessionCtl>,
    join: Option<std::thread::JoinHandle<()>>,
}

fn active_slot() -> &'static Mutex<Option<ActiveSlot>> {
    static SLOT: OnceLock<Mutex<Option<ActiveSlot>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

fn clear_active_if(id: u64) {
    let mut g = active_slot().lock().unwrap();
    let mine = g.as_ref().map(|s| s.id == id).unwrap_or(false);
    if mine {
        *g = None;
    }
}

fn stop_active(reason: &'static str) {
    let slot = active_slot().lock().unwrap().take();
    if let Some(mut slot) = slot {
        slot.ctl.request_stop(reason);
        if let Some(h) = slot.join.take() {
            let _ = h.join();
        }
    }
}

fn mark_seen(ctl: &SessionCtl, seen_flag: &mut bool, first_seen: &mut Option<Instant>, seen_via: &mut Option<&'static str>, via: ProbeVia, now: Instant) {
    if !*seen_flag {
        *seen_via = Some(via.as_str());
        log(
            "playtime",
            &format!("见到游戏进程 via={} 游戏={}", via.as_str(), ctl.game_id),
        );
    }
    *seen_flag = true;
    ctl.seen.store(true, Ordering::SeqCst);
    if first_seen.is_none() {
        *first_seen = Some(now);
    }
}

fn run_watcher(
    game: Value,
    ctl: Arc<SessionCtl>,
    names: Vec<String>,
    dirs: Vec<String>,
    start_at: i64,
    session_id: u64,
    timings: Timings,
    probe: ProbeFn,
    on_end: EndCallback,
) {
    let start = Instant::now();
    let mut seen = false;
    let mut first_seen: Option<Instant> = None;
    let mut seen_via: Option<&'static str> = None;
    let mut ticks: u64 = 0;
    let mut next_poll = timings.poll_ms;
    let reason: &'static str;

    loop {
        if let Some(r) = ctl.wait_cancel(Duration::from_millis(next_poll)) {
            reason = r;
            break;
        }
        if start.elapsed().as_millis() as u64 > timings.max_session_ms {
            reason = "timeout";
            break;
        }
        ticks += 1;
        let r = probe(
            &ProbeInput { names: &names, dirs: &dirs, seen, ticks },
            false,
        );

        if r.running {
            mark_seen(&ctl, &mut seen, &mut first_seen, &mut seen_via, r.via, Instant::now());
        } else if matches!(r.via, ProbeVia::Skip | ProbeVia::Unknown) {
            // 证据不足：不结算，也不当作退出。宽限期到了还从没见过进程 → 放弃跟踪
            if !seen && r.via == ProbeVia::Unknown && start.elapsed().as_millis() as u64 > timings.start_grace_ms {
                reason = "undetectable";
                break;
            }
        } else if seen {
            // 进程「不见」之后的强确认：EXIT_CONFIRM_MS 后再核一次（含安装目录路径核对）
            if let Some(cr) = ctl.wait_cancel(Duration::from_millis(timings.exit_confirm_ms)) {
                reason = cr;
                break;
            }
            let deep = probe(
                &ProbeInput { names: &names, dirs: &dirs, seen, ticks },
                true,
            );
            if deep.running {
                mark_seen(&ctl, &mut seen, &mut first_seen, &mut seen_via, deep.via, Instant::now());
            } else if matches!(deep.via, ProbeVia::Skip | ProbeVia::Unknown) {
                log(
                    "playtime",
                    &format!("退出确认证据不足（{}），继续跟踪 游戏={}", deep.via.as_str(), ctl.game_id),
                );
            } else {
                reason = "exited";
                break;
            }
        } else if start.elapsed().as_millis() as u64 > timings.start_grace_ms {
            // 一直没见过进程：放弃前做一次强核对（含路径），仍找不到才判定「没启动起来」
            let deep = probe(
                &ProbeInput { names: &names, dirs: &dirs, seen, ticks },
                true,
            );
            if deep.running {
                mark_seen(&ctl, &mut seen, &mut first_seen, &mut seen_via, deep.via, Instant::now());
            } else if !matches!(deep.via, ProbeVia::Skip | ProbeVia::Unknown) {
                reason = "never-started";
                break;
            }
        }

        next_poll = if seen { timings.poll_active_ms } else { timings.poll_ms };
    }

    // 结算：先摘掉活动会话（与 Node 版 active = null 对应），再触发回调
    clear_active_if(session_id);

    let end_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let from = first_seen.unwrap_or(start);
    let ms = std::cmp::max(0, Instant::now().saturating_duration_since(from).as_millis() as i64);
    let counted = ms >= timings.min_record_ms && (seen || reason == "manual");
    let via = seen_via.map(|s| s.to_string());

    log(
        "playtime",
        &format!(
            "会话结束 reason={} seen={} via={} 用时={}s 计入={} 游戏={}",
            reason,
            seen,
            via.as_deref().unwrap_or("none"),
            (ms as f64 / 1000.0).round() as i64,
            counted,
            ctl.game_id
        ),
    );

    let record = SessionRecord {
        game,
        start_at,
        end_at,
        ms,
        seen,
        via,
        counted,
        reason: reason.to_string(),
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_end(record)));
    if result.is_err() {
        log("playtime", "会话结束回调异常（已忽略）");
    }
}

fn begin_session_with<F>(game: &Value, timings: Timings, probe: ProbeFn, on_end: F)
where
    F: FnOnce(SessionRecord) + Send + 'static,
{
    if !game.is_object() {
        return;
    }
    let id = vstr(game, "id");
    if id.is_empty() {
        return;
    }
    // 上一个没结束就先结算（superseded）
    stop_active("superseded");

    let names = candidate_names(game);
    let dirs = game_dirs(game);
    let start_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    log(
        "playtime",
        &format!(
            "会话开始 游戏={} 候选进程名={} 路径核对目录={}",
            id,
            names.len(),
            dirs.len()
        ),
    );

    static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);
    let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::SeqCst);
    let ctl = Arc::new(SessionCtl {
        game_id: id,
        start_at,
        seen: AtomicBool::new(false),
        cancel: Mutex::new(None),
        cv: Condvar::new(),
    });

    // 先登记槽位再起线程：避免极短会话在线程结束清理槽位之后才把旧句柄写回去
    *active_slot().lock().unwrap() = Some(ActiveSlot {
        id: session_id,
        ctl: ctl.clone(),
        join: None,
    });

    let game_owned = game.clone();
    let ctl_thread = ctl.clone();
    let spawned = std::thread::Builder::new()
        .name("playtime-watch".to_string())
        .spawn(move || {
            run_watcher(
                game_owned,
                ctl_thread,
                names,
                dirs,
                start_at,
                session_id,
                timings,
                probe,
                Box::new(on_end),
            );
        });

    match spawned {
        Ok(handle) => {
            let mut g = active_slot().lock().unwrap();
            if let Some(s) = g.as_mut() {
                if s.id == session_id {
                    s.join = Some(handle);
                }
                // 不匹配说明线程已经结束并清理了槽位，句柄直接丢弃
            }
        }
        Err(e) => {
            log("playtime", &format!("会话线程启动失败：{}", e));
            clear_active_if(session_id);
        }
    }
}

/// 开始一次游玩会话监视（同一时刻只跟踪一个游戏）。
/// 上一场未结束会先以 `superseded` 结算（其 onEnd 在返回前同步执行完毕）。
pub fn begin_session<F>(game: &Value, on_end: F)
where
    F: FnOnce(SessionRecord) + Send + 'static,
{
    begin_session_with(game, Timings::default(), Arc::new(real_probe), on_end);
}

pub fn get_active_session() -> Option<ActiveSession> {
    let g = active_slot().lock().unwrap();
    g.as_ref().map(|s| ActiveSession {
        game_id: s.ctl.game_id.clone(),
        start_at: s.ctl.start_at,
        seen: s.ctl.seen.load(Ordering::SeqCst),
    })
}

/// 结束当前会话（应用退出时调用；reason=manual，不足 1 分钟也计入）
pub fn end_session() {
    stop_active("manual");
}

/// 立刻判断游戏是否还在运行（音频还原前确认、诊断用）。
/// true=在跑，false=确实不在，None=判断不了
pub fn is_running_now(game: &Value) -> Option<bool> {
    if !cfg!(windows) || !game.is_object() {
        return None;
    }
    let names = candidate_names(game);
    let procs = list_process_names();
    let name_known = !procs.is_empty();
    if match_running(&names, &procs, &[], &[]) {
        return Some(true);
    }
    let dirs = game_dirs(game);
    if !dirs.is_empty() {
        let paths = list_process_paths();
        if !paths.is_empty() {
            return Some(match_running(&[], &HashSet::new(), &dirs, &paths));
        }
    }
    if name_known && !names.is_empty() {
        return Some(false);
    }
    None
}

/* ------------------------------------------------------------------ 单元测试 */

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::mpsc;

    fn tmp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let p = std::env::temp_dir().join(format!("pcm-{}-{}-{}", tag, std::process::id(), nanos));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn parse_localconfig_playtime_reads_minutes_2wks_and_lastplayed() {
        let fixture = r#"
"UserLocalConfigStore"
{
	"Software"
	{
		"Valve"
		{
			"Steam"
			{
				"apps"
				{
					"730"
					{
						"LastPlayed"		"1700000000"
						"Playtime"		"1234"
						"Playtime2wks"		"56"
					}
					"570"
					{
						"Playtime"		"999"
					}
					"440"
					{
						"cloud"		"enabled"
					}
					"1091500"
					{
						"LastPlayed"		"1700000100"
						"Playtime"		"0"
						"Playtime2wks"		"0"
					}
				}
				"Other" { "730" { "Playtime" "5" } }
			}
		}
	}
}
"#;
        let map = parse_localconfig_playtime(fixture);
        assert_eq!(map.get("730"), Some(&SteamPlay { minutes: 1234, minutes2wks: 56, last_played: 1700000000 }));
        assert_eq!(map.get("570"), Some(&SteamPlay { minutes: 999, minutes2wks: 0, last_played: 0 }));
        assert!(!map.contains_key("440"), "没有时长字段的块应跳过");
        assert_eq!(map.get("1091500"), Some(&SteamPlay { minutes: 0, minutes2wks: 0, last_played: 1700000100 }));
        // 非 apps 下的块不算
        assert_eq!(map.get("730").unwrap().minutes, 1234);
        // 完全没有 Software/Valve/Steam 结构 → 空表
        assert!(parse_localconfig_playtime("\"UserLocalConfigStore\" { }").is_empty());
        assert!(parse_localconfig_playtime("").is_empty());
    }

    #[test]
    fn candidate_names_recurses_three_levels_and_skips_noise() {
        let root = tmp_dir("playtime-names");
        let deep = root.join("game").join("bin").join("win64");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("cs2.exe"), b"").unwrap();
        std::fs::write(deep.join("cs2.dll"), b"").unwrap();
        std::fs::write(root.join("readme.txt"), b"").unwrap();
        std::fs::write(root.join("steam.exe"), b"").unwrap();
        let skip = root.join("redist");
        std::fs::create_dir_all(&skip).unwrap();
        std::fs::write(skip.join("vcredist_x64.exe"), b"").unwrap();
        std::fs::write(root.join("unins000.exe"), b"").unwrap();

        let g = json!({ "id": "steam:730", "platform": "steam", "installPath": root.to_string_lossy(), "executable": Value::Null });
        let names = candidate_names(&g);
        assert!(names.contains(&"cs2.exe".to_string()), "深层主程序应被找到：{:?}", names);
        assert!(!names.contains(&"cs2.dll".to_string()));
        assert!(!names.contains(&"readme.txt".to_string()));
        assert!(!names.contains(&"steam.exe".to_string()), "平台客户端名应被过滤");
        assert!(!names.contains(&"unins000.exe".to_string()), "卸载程序名应被过滤");
        assert!(!names.contains(&"vcredist_x64.exe".to_string()), "SKIP_DIR 下的 exe 不应递归");

        // executable 自身优先加入候选
        let g2 = json!({
            "id": "manual:1", "platform": "manual", "installPath": root.to_string_lossy(),
            "executable": deep.join("CS2.EXE").to_string_lossy(),
        });
        let names2 = candidate_names(&g2);
        assert_eq!(names2.first().map(|s| s.as_str()), Some("cs2.exe"));

        // 安装目录前缀：统一小写、尾部反斜杠，避免 D:\Games\CS2 命中 D:\Games\CS2000
        let dirs = game_dirs(&g);
        assert_eq!(dirs.len(), 1, "{:?}", dirs);
        assert!(dirs[0].ends_with('\\'));
        let exe_dir_game = json!({
            "id": "manual:1", "installPath": Value::Null,
            "executable": deep.join("cs2.exe").to_string_lossy(),
        });
        let dirs2 = game_dirs(&exe_dir_game);
        assert_eq!(dirs2.len(), 1);
        assert!(dirs2[0].ends_with("\\game\\bin\\win64\\"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn match_running_uses_name_or_install_dir_prefix() {
        let root = tmp_dir("playtime-match");
        let deep = root.join("game").join("bin").join("win64");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("cs2.exe"), b"").unwrap();
        let root_s = root.join("game").to_string_lossy().to_string();
        let game = json!({ "id": "steam:730", "installPath": root_s, "executable": Value::Null });
        let dirs = game_dirs(&game);
        assert_eq!(dirs.len(), 1, "{:?}", dirs);

        let procs: HashSet<String> = ["explorer.exe".to_string()].into_iter().collect();
        let paths = vec![deep.join("cs2.exe").to_string_lossy().to_string()];
        assert!(match_running(&[], &procs, &dirs, &paths), "进程名没命中时按安装目录路径判定在跑");

        // 前缀碰撞：同前缀的另一个目录不算
        let outside = vec![root.join("game2").join("x.exe").to_string_lossy().to_string()];
        assert!(!match_running(&[], &procs, &dirs, &outside), "安装目录之外的进程不算命中");

        // 按进程名命中
        let p2: HashSet<String> = ["cs2.exe".to_string()].into_iter().collect();
        assert!(match_running(&["cs2.exe".to_string()], &p2, &[], &[]));
        // 大小写不敏感
        assert!(match_running(&["CS2.EXE".to_string()], &p2, &[], &[]));
        assert!(!match_running(&["other.exe".to_string()], &p2, &[], &[]));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[derive(Clone)]
    struct ScriptProbe {
        results: Arc<Mutex<VecDeque<ProbeResult>>>,
        default: ProbeResult,
    }

    impl ScriptProbe {
        fn new(script: Vec<ProbeResult>, default: ProbeResult) -> Self {
            ScriptProbe {
                results: Arc::new(Mutex::new(script.into())),
                default,
            }
        }
        fn probe_fn(&self) -> ProbeFn {
            let q = self.results.clone();
            let def = self.default;
            Arc::new(move |_input: &ProbeInput, _deep: bool| {
                q.lock().unwrap().pop_front().unwrap_or(def)
            })
        }
    }

    fn running(via: ProbeVia) -> ProbeResult {
        ProbeResult { running: true, via }
    }
    fn not_running(via: ProbeVia) -> ProbeResult {
        ProbeResult { running: false, via }
    }

    fn wait_for<T>(rx: &mpsc::Receiver<T>, ms: u64) -> Option<T> {
        rx.recv_timeout(Duration::from_millis(ms)).ok()
    }

    #[test]
    fn session_watcher_lifecycle() {
        // 注意：会话槽位是进程级单例，所有会话场景都放在这一个测试里顺序执行
        let game = json!({ "id": "steam:730", "name": "CS2", "platform": "steam", "installPath": Value::Null, "executable": Value::Null });
        let fast = Timings {
            poll_ms: 5,
            poll_active_ms: 5,
            exit_confirm_ms: 5,
            start_grace_ms: 40,
            max_session_ms: 60_000,
            min_record_ms: 0,
        };

        // --- A. 正常见到进程 → 退出（miss → 2s 强确认仍 miss → exited）
        let sp = ScriptProbe::new(
            vec![
                running(ProbeVia::Name),
                running(ProbeVia::Name),
                not_running(ProbeVia::Miss),
                not_running(ProbeVia::Miss),
            ],
            not_running(ProbeVia::Miss),
        );
        let (tx, rx) = mpsc::channel();
        begin_session_with(&game, fast, sp.probe_fn(), move |rec| {
            let _ = tx.send(rec);
        });
        let active = get_active_session().expect("会话应已登记");
        assert_eq!(active.game_id, "steam:730");
        assert!(active.start_at > 1_000_000_000_000, "startAt 应为毫秒时间戳");
        let rec = wait_for(&rx, 2000).expect("应收到 exited 结算");
        assert_eq!(rec.reason, "exited");
        assert!(rec.seen);
        assert_eq!(rec.via.as_deref(), Some("name"));
        assert!(rec.counted);
        assert!(get_active_session().is_none(), "结算后不应再有活动会话");

        // --- B. 退回瞬断：miss 后的强确认里进程还在 → 继续跟踪，不误判退出
        let sp2 = ScriptProbe::new(
            vec![
                running(ProbeVia::Path), // 第 1 轮见到
                not_running(ProbeVia::Miss), // 第 2 轮不见 → 强确认
                running(ProbeVia::Path), // 强确认发现还在跑
                not_running(ProbeVia::Miss), // 真实退出
                not_running(ProbeVia::Miss), // 强确认也不在
            ],
            not_running(ProbeVia::Miss),
        );
        let (tx2, rx2) = mpsc::channel();
        begin_session_with(&game, fast, sp2.probe_fn(), move |rec| {
            let _ = tx2.send(rec);
        });
        let rec2 = wait_for(&rx2, 2000).expect("应收到最终结算");
        assert_eq!(rec2.reason, "exited");
        assert!(rec2.seen);
        assert_eq!(rec2.via.as_deref(), Some("path"));

        // --- C. 从未见到进程：宽限期过后强核对仍 miss → never-started（不计入）
        let sp3 = ScriptProbe::new(vec![], not_running(ProbeVia::Miss));
        let (tx3, rx3) = mpsc::channel();
        begin_session_with(&game, fast, sp3.probe_fn(), move |rec| {
            let _ = tx3.send(rec);
        });
        let rec3 = wait_for(&rx3, 2000).expect("应收到 never-started 结算");
        assert_eq!(rec3.reason, "never-started");
        assert!(!rec3.seen);
        assert!(!rec3.counted);

        // --- D. 一直无法判断（unknown）：宽限期过后放弃，reason=undetectable
        let sp4 = ScriptProbe::new(vec![], not_running(ProbeVia::Unknown));
        let (tx4, rx4) = mpsc::channel();
        begin_session_with(&game, fast, sp4.probe_fn(), move |rec| {
            let _ = tx4.send(rec);
        });
        let rec4 = wait_for(&rx4, 2000).expect("应收到 undetectable 结算");
        assert_eq!(rec4.reason, "undetectable");
        assert!(!rec4.seen);
        assert!(!rec4.counted);

        // --- E. 手动结束（应用退出）：即使从未见到进程也计入（manual）
        let sp5 = ScriptProbe::new(vec![], not_running(ProbeVia::Miss));
        let (tx5, rx5) = mpsc::channel();
        begin_session_with(
            &game,
            Timings { start_grace_ms: 60_000, ..fast },
            sp5.probe_fn(),
            move |rec| {
                let _ = tx5.send(rec);
            },
        );
        std::thread::sleep(Duration::from_millis(20));
        end_session();
        let rec5 = rx5.try_recv().expect("end_session 返回前应完成结算");
        assert_eq!(rec5.reason, "manual");
        assert!(!rec5.seen);
        assert!(rec5.counted, "manual 结束不足 1 分钟也应计入（min_record_ms=0）");
        assert!(get_active_session().is_none());

        // --- F. superseded：新会话顶替旧会话，旧会话先同步结算
        let sp6 = ScriptProbe::new(vec![], running(ProbeVia::Name));
        let (tx6, rx6) = mpsc::channel();
        begin_session_with(&game, fast, sp6.probe_fn(), move |rec| {
            let _ = tx6.send(rec);
        });
        std::thread::sleep(Duration::from_millis(20));
        let game2 = json!({ "id": "steam:570", "name": "Dota 2", "platform": "steam" });
        let sp7 = ScriptProbe::new(vec![], running(ProbeVia::Name));
        let (tx7, rx7) = mpsc::channel();
        begin_session_with(&game2, fast, sp7.probe_fn(), move |rec| {
            let _ = tx7.send(rec);
        });
        let rec6 = rx6.try_recv().expect("旧会话应在 begin_session 返回前以 superseded 结算");
        assert_eq!(rec6.reason, "superseded");
        assert!(rec6.seen);
        assert!(rec6.counted);
        let cur = get_active_session().expect("新会话应处于活动状态");
        assert_eq!(cur.game_id, "steam:570");
        std::thread::sleep(Duration::from_millis(20));
        end_session();
        let rec7 = rx7.try_recv().expect("新会话 manual 结算");
        assert_eq!(rec7.reason, "manual");
        assert!(rec7.seen);
        assert!(get_active_session().is_none());
    }

    #[test]
    fn real_probe_matches_current_process_by_name() {
        if !cfg!(windows) {
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let name = exe.file_name().unwrap().to_string_lossy().to_lowercase();
        let names = vec![name];
        let input = ProbeInput { names: &names, dirs: &[], seen: true, ticks: 1 };
        let r = real_probe(&input, false);
        assert!(r.running, "Toolhelp 快照应能按进程名命中当前测试进程");
        assert_eq!(r.via, ProbeVia::Name);

        let game = serde_json::json!({ "id": "manual:self", "executable": exe.to_string_lossy() });
        assert_eq!(is_running_now(&game), Some(true));
    }

    #[test]
    #[ignore = "真机诊断：读取本机 Steam localconfig.vdf 的游玩时长"]
    fn real_machine_steam_playtime() {
        invalidate_steam_cache();
        let map = read_steam_playtime();
        println!("Steam 时长记录数: {}", map.len());
        let mut items: Vec<(&String, &SteamPlay)> = map.iter().collect();
        items.sort_by(|a, b| b.1.minutes.cmp(&a.1.minutes));
        for (appid, p) in items.iter().take(12) {
            println!(
                "  appid={} 总时长={}分钟 近两周={}分钟 最后游玩={}",
                appid, p.minutes, p.minutes2wks, p.last_played
            );
        }
        if map.is_empty() {
            println!("本机没有可读取的 Steam 时长记录（可能未安装 Steam），跳过");
            return;
        }
        assert!(items.iter().any(|(_, p)| p.minutes > 0), "至少应有一条累计时长大于 0 的记录");
    }
}
