//! Steam 成就解锁监视（纯只读本地文件，不注入游戏进程、不需要 Web API Key）。
//!
//! 数据来源（全部位于 Steam 安装目录）：
//! - `appcache/stats/UserGameStats_<账号ID>_<appid>.bin`：Valve 二进制 KeyValues，
//!   在 `cache/<分组ID>/AchievementTimes/<位序号>` 记录成就解锁时间（Unix 秒）。
//! - `appcache/stats/UserGameStatsSchema_<appid>.bin`：二进制 KeyValues，
//!   `stats/<分组ID>/bits/<位序号>/display` 下保存本地化名称、描述、图标文件名。
//! - `appcache/achievementscache/<appid>/<icon>`：Steam 已缓存的成就图标（JPEG）。
//! - 全球解锁百分比：Steam 公开接口 `GetGlobalAchievementPercentagesForApp/v2`（免 Key），
//!   缓存到用户数据目录，断网时使用旧缓存。
//!
//! 该模块不依赖 egui / Tauri，原生版通过 `#[path]` 复用；`<appid>` 与全局解锁率由调用方负责。

#![allow(dead_code)]

use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/* ----------------------------- Valve 二进制 KeyValues ----------------------------- */

/// 解析后的 KeyValues 节点（只保留成就解析需要的几种类型）
#[derive(Debug, Clone, PartialEq)]
pub enum Kv {
    Table(BTreeMap<String, Kv>),
    Str(String),
    Int(i64),
    UInt(u64),
    Float(f32),
}

impl Kv {
    pub fn get(&self, key: &str) -> Option<&Kv> {
        match self {
            Kv::Table(m) => m.get(key),
            _ => None,
        }
    }
    pub fn as_table(&self) -> Option<&BTreeMap<String, Kv>> {
        match self {
            Kv::Table(m) => Some(m),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Kv::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Kv::Int(v) => Some(*v),
            Kv::UInt(v) => i64::try_from(*v).ok(),
            Kv::Float(v) => Some(*v as i64),
            Kv::Str(s) => s.trim().parse::<i64>().ok(),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Kv::Int(v) => Some(*v as f64),
            Kv::UInt(v) => Some(*v as f64),
            Kv::Float(v) => Some(*v as f64),
            Kv::Str(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
    }
}

struct KvReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> KvReader<'a> {
    fn byte(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let slice = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }
    fn u32(&mut self) -> Option<u32> {
        let b = self.take(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Option<u64> {
        let b = self.take(8)?;
        Some(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }
    fn cstr(&mut self) -> Option<String> {
        let start = self.pos;
        let rel = self.data.get(start..)?.iter().position(|&c| c == 0)?;
        let bytes = &self.data[start..start + rel];
        self.pos = start + rel + 1;
        Some(String::from_utf8_lossy(bytes).into_owned())
    }
}

fn parse_table(r: &mut KvReader) -> Option<Kv> {
    let mut map = BTreeMap::new();
    loop {
        let kind = r.byte()?;
        match kind {
            0x08 | 0x0b => return Some(Kv::Table(map)), // 子表 / 根表结束
            _ => {}
        }
        let key = r.cstr()?;
        let val = match kind {
            0x00 => parse_table(r)?,
            0x01 | 0x05 => Kv::Str(r.cstr()?),
            0x02 | 0x04 | 0x06 => Kv::Int(r.u32()? as i64),
            0x03 => Kv::Float(f32::from_bits(r.u32()?)),
            0x07 => Kv::UInt(r.u64()?),
            0x0a => Kv::Int(r.u64()? as i64),
            _ => return None, // 未知类型：放弃本次解析，下次轮询再试
        };
        map.insert(key, val);
    }
}

/// 解析 Valve 二进制 KeyValues（UserGameStats / Schema 共用）
pub fn parse_binary_kv(data: &[u8]) -> Option<Kv> {
    if data.is_empty() {
        return None;
    }
    let mut r = KvReader { data, pos: 0 };
    let root = parse_table(&mut r)?;
    // 文件末尾偶尔带 0x08 结束符，多余的尾随字节不追究
    Some(root)
}

/* ----------------------------- 成就数据结构 ----------------------------- */

/// (统计分组ID, 位序号)：对应 `UserGameStats.cache.<分组>.AchievementTimes.<位>`
pub type AchieveKey = (String, u32);

#[derive(Debug, Clone, Default)]
pub struct AchievementDef {
    /// 成就 API 名称（与全球解锁百分比接口的 name 对应）
    pub api_name: String,
    pub name: String,
    pub desc: String,
    /// 图标文件名（如 `4682cdf...jpg`）
    pub icon: String,
    pub hidden: bool,
}

/// 从本地化显示块中挑选中文名称 / 兜底英文
fn localized(v: Option<&Kv>) -> Option<String> {
    let table = v?.as_table()?;
    for lang in ["schinese", "tchinese", "english"] {
        if let Some(s) = table.get(lang).and_then(|x| x.as_str()) {
            if !s.trim().is_empty() {
                return Some(s.to_string());
            }
        }
    }
    for (k, val) in table {
        if k == "token" {
            continue;
        }
        if let Some(s) = val.as_str() {
            if !s.trim().is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}

/// 解析 `UserGameStatsSchema_<appid>.bin`，得到 每个成就 的本地化名称 / 描述 / 图标
pub fn parse_schema(data: &[u8]) -> HashMap<AchieveKey, AchievementDef> {
    let mut out = HashMap::new();
    let Some(root) = parse_binary_kv(data) else {
        return out;
    };
    let Some(root_tbl) = root.as_table() else {
        return out;
    };
    for (_appid, app) in root_tbl {
        let Some(stats) = app.get("stats").and_then(|v| v.as_table()) else {
            continue;
        };
        for (sid, stat) in stats {
            let Some(bits) = stat.get("bits").and_then(|v| v.as_table()) else {
                continue;
            };
            for (bit_key, entry) in bits {
                let Ok(bit) = bit_key.trim().parse::<u32>() else {
                    continue;
                };
                let Some(display) = entry.get("display") else {
                    continue;
                };
                let api_name = entry
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let name = localized(display.get("name")).unwrap_or_else(|| api_name.clone());
                let desc = localized(display.get("desc")).unwrap_or_default();
                let icon = display
                    .get("icon")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let hidden = display
                    .get("hidden")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0)
                    != 0;
                out.insert(
                    (sid.clone(), bit),
                    AchievementDef {
                        api_name,
                        name,
                        desc,
                        icon,
                        hidden,
                    },
                );
            }
        }
    }
    out
}

/// 解析 `UserGameStats_<账号>_<appid>.bin` 中所有分组的成就解锁时间
pub fn parse_unlock_times(data: &[u8]) -> BTreeMap<AchieveKey, i64> {
    let mut out = BTreeMap::new();
    let Some(root) = parse_binary_kv(data) else {
        return out;
    };
    let Some(cache) = root.get("cache").and_then(|v| v.as_table()) else {
        return out;
    };
    for (group, entry) in cache {
        let Some(times) = entry.get("AchievementTimes").and_then(|v| v.as_table()) else {
            continue;
        };
        for (bit_key, tv) in times {
            let Ok(bit) = bit_key.trim().parse::<u32>() else {
                continue;
            };
            if let Some(ts) = tv.as_i64() {
                if ts > 0 {
                    out.insert((group.clone(), bit), ts);
                }
            }
        }
    }
    out
}

/// 比较前后两次快照，返回新解锁的成就（含解锁时间修正）与对应时间
pub fn diff_unlocks(
    old: &BTreeMap<AchieveKey, i64>,
    new: &BTreeMap<AchieveKey, i64>,
) -> Vec<(AchieveKey, i64)> {
    let mut out: Vec<(AchieveKey, i64)> = new
        .iter()
        .filter(|(k, t)| old.get(*k).map(|prev| prev != *t).unwrap_or(true) && **t > 0)
        .map(|(k, t)| (k.clone(), *t))
        .collect();
    out.sort_by_key(|(k, t)| (*t, k.clone()));
    out
}

/// 盾牌上的数字：<10 保留一位小数，其余取整，带百分号（与 Decky 插件版 formatPercent 一致）
pub fn format_percent(percent: f32) -> String {
    if !percent.is_finite() || percent < 0.0 {
        return "--".to_string();
    }
    let p = percent.min(100.0);
    if p < 10.0 {
        format!("{:.1}%", p)
    } else {
        format!("{:.0}%", p)
    }
}

/* ----------------------------- Steam 路径与账号 ----------------------------- */

/// 定位 Steam 安装目录：优先注册表，其次常见路径
pub fn find_steam_root() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = crate::registry::read_value("HKCU\\Software\\Valve\\Steam", "SteamPath") {
        let cleaned = p.trim().trim_matches('"').replace('/', "\\");
        if !cleaned.is_empty() {
            candidates.push(PathBuf::from(cleaned));
        }
    }
    for env in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(base) = std::env::var_os(env) {
            candidates.push(PathBuf::from(base).join("Steam"));
        }
    }
    candidates.push(PathBuf::from("D:\\Steam"));
    candidates.push(PathBuf::from("C:\\Steam"));
    for c in candidates {
        if c.join("appcache").is_dir() || c.join("steamapps").is_dir() {
            return Some(c);
        }
    }
    None
}

fn quoted_tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut parts = line.split('"');
    // split 后奇数位是引号内内容
    let _ = parts.next();
    while let Some(tok) = parts.next() {
        out.push(tok.to_string());
        let _ = parts.next();
    }
    out
}

/// 解析 `loginusers.vdf` 文本，选出当前账号（优先 AutoLogin/MostRecent，其次最新 timestamp）的 32 位账号 ID
pub fn parse_login_users(text: &str) -> Option<String> {
    let mut pending: Option<String> = None;
    let mut cur: Option<(String, bool, i64)> = None;
    let mut users: Vec<(u64, i64, String)> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if t == "{" {
            cur = pending
                .take()
                .filter(|s| s.parse::<u64>().is_ok())
                .map(|id| (id, false, 0i64));
            continue;
        }
        if t == "}" {
            if let Some((id, auto, ts)) = cur.take() {
                let is_steamid64 = id
                    .parse::<u64>()
                    .map(|v| v > 76561197960265728)
                    .unwrap_or(false);
                if is_steamid64 {
                    users.push((if auto { 1 } else { 0 }, ts, id));
                }
            }
            continue;
        }
        let toks = quoted_tokens(t);
        match toks.len() {
            1 => {
                if cur.is_none() {
                    pending = Some(toks[0].clone());
                }
            }
            2 => {
                if let Some((_, auto, ts)) = cur.as_mut() {
                    let key = toks[0].trim();
                    let val = toks[1].trim();
                    if (key.eq_ignore_ascii_case("AutoLogin") || key.eq_ignore_ascii_case("MostRecent"))
                        && val == "1"
                    {
                        *auto = true;
                    }
                    if key.eq_ignore_ascii_case("timestamp") {
                        if let Ok(v) = val.parse::<i64>() {
                            *ts = v;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    // 优先 AutoLogin，其次 timestamp 最大
    users.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)));
    let best = users.into_iter().next()?.2;
    let steamid64: u64 = best.parse().ok()?;
    const BASE: u64 = 76561197960265728;
    Some(steamid64.saturating_sub(BASE).to_string())
}

/// 从 `config/loginusers.vdf` 找出当前登录账号的 32 位账号 ID
pub fn login_users_account(steam_root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(steam_root.join("config").join("loginusers.vdf")).ok()?;
    parse_login_users(&text)
}

/// 找到（或预测）某款 Steam 游戏的 UserGameStats 文件
pub fn stats_file_for(steam_root: &Path, appid: &str) -> Option<PathBuf> {
    let dir = steam_root.join("appcache").join("stats");
    if let Some(account) = login_users_account(steam_root) {
        let p = dir.join(format!("UserGameStats_{}_{}.bin", account, appid));
        if p.exists() {
            return Some(p);
        }
        // 没玩过时文件尚不存在，但启动游戏后 Steam 会创建；继续监视这个路径
        if dir.is_dir() {
            return Some(p);
        }
    }
    let suffix = format!("_{}.bin", appid);
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for ent in std::fs::read_dir(&dir).ok()? {
        let Ok(ent) = ent else { continue };
        let name = ent.file_name().to_string_lossy().to_string();
        if name.starts_with("UserGameStats_") && name.ends_with(&suffix) {
            let mt = ent
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            if best.as_ref().map(|(t, _)| mt > *t).unwrap_or(true) {
                best = Some((mt, ent.path()));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// 供设置界面展示的 Steam 探测信息
pub fn steam_info() -> Value {
    match find_steam_root() {
        Some(root) => serde_json::json!({
            "found": true,
            "root": root.to_string_lossy(),
            "account": login_users_account(&root).unwrap_or_default(),
        }),
        None => serde_json::json!({ "found": false, "root": "", "account": "" }),
    }
}

/* ----------------------------- 全球解锁百分比 ----------------------------- */

fn server_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn global_cache_path(cache_dir: &Path, appid: &str) -> PathBuf {
    cache_dir.join(format!("{}_global.json", appid))
}

pub fn icon_cache_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join("icons")
}

/// 解析公开接口返回的全球解锁百分比（percent 可能是字符串或数字）
pub fn parse_global_percentages(v: &Value) -> Option<HashMap<String, f32>> {
    let arr = v
        .get("achievementpercentages")?
        .get("achievements")?
        .as_array()?;
    let mut out = HashMap::new();
    for item in arr {
        let Some(name) = item.get("name").and_then(|x| x.as_str()) else {
            continue;
        };
        let pct = item
            .get("percent")
            .and_then(|x| {
                x.as_f64()
                    .or_else(|| x.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
            })
            .unwrap_or(0.0);
        out.insert(name.to_string(), pct as f32);
    }
    Some(out)
}

fn fetch_global_percentages(appid: &str) -> Option<HashMap<String, f32>> {
    let url = format!(
        "https://api.steampowered.com/ISteamUserStats/GetGlobalAchievementPercentagesForApp/v2/?gameid={}",
        appid
    );
    let headers = vec![
        ("User-Agent".to_string(), "PCGameMaster/2.1".to_string()),
        ("Accept".to_string(), "application/json".to_string()),
    ];
    let v = crate::netfetch::get_json(&url, &headers, 6000, 2).ok()?;
    parse_global_percentages(&v)
}

/// 读取缓存的全球解锁率，返回 (缓存年龄秒, 映射)
pub fn load_cached_percentages(appid: &str, cache_dir: &Path) -> Option<(i64, HashMap<String, f32>)> {
    let path = global_cache_path(cache_dir, appid);
    let meta = std::fs::metadata(&path).ok()?;
    let age = meta
        .modified()
        .ok()
        .and_then(|m| SystemTime::now().duration_since(m).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(i64::MAX);
    let text = std::fs::read_to_string(&path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let obj = v.as_object()?;
    let mut map = HashMap::new();
    for (k, val) in obj {
        if let Some(p) = val.as_f64() {
            map.insert(k.clone(), p as f32);
        }
    }
    if map.is_empty() {
        return None;
    }
    Some((age, map))
}

fn save_percentages(appid: &str, cache_dir: &Path, map: &HashMap<String, f32>) -> bool {
    if std::fs::create_dir_all(cache_dir).is_err() {
        return false;
    }
    let obj: serde_json::Map<String, Value> = map
        .iter()
        .map(|(k, v)| (k.clone(), serde_json::json!(*v)))
        .collect();
    let Ok(text) = serde_json::to_string(&Value::Object(obj)) else {
        return false;
    };
    let path = global_cache_path(cache_dir, appid);
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, text.as_bytes()).is_err() {
        return false;
    }
    std::fs::rename(&tmp, &path).is_ok()
}

/// 取某款游戏的全球解锁率：有缓存先用，过期（>12 小时）时后台接口刷新失败则沿用旧缓存
fn load_percent_map(appid: &str, cache_dir: &Path) -> HashMap<String, f32> {
    let cached = load_cached_percentages(appid, cache_dir);
    let stale = match &cached {
        Some((age, _)) => *age > 12 * 3600,
        None => true,
    };
    if !stale {
        return cached.map(|(_, m)| m).unwrap_or_default();
    }
    if let Some(fresh) = fetch_global_percentages(appid) {
        let _ = save_percentages(appid, cache_dir, &fresh);
        return fresh;
    }
    cached.map(|(_, m)| m).unwrap_or_default()
}

/* ----------------------------- 图标加载 ----------------------------- */

fn is_image_bytes(b: &[u8]) -> bool {
    if b.len() < 16 {
        return false;
    }
    let jpeg = b[0] == 0xFF && b[1] == 0xD8;
    let png = &b[0..4] == b"\x89PNG";
    let gif = &b[0..3] == b"GIF";
    let webp = &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP";
    jpeg || png || gif || webp
}

fn download_bytes(url: &str, timeout_ms: u64) -> Option<Vec<u8>> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(timeout_ms))
        .user_agent("PCGameMaster/2.1")
        .build()
        .ok()?;
    let resp = client.get(url).send().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().ok()?.to_vec();
    Some(bytes)
}

/// 读取成就图标：Steam 本地缓存 → 本程序缓存 → Steam CDN 下载一次并落盘
pub fn load_icon(steam_root: Option<&Path>, appid: &str, icon: &str, cache_dir: &Path) -> Option<Vec<u8>> {
    let icon = icon.trim();
    if icon.is_empty() {
        return None;
    }
    // 防止图标名里带路径分隔符
    if icon.contains('/') || icon.contains('\\') || icon.contains("..") {
        return None;
    }
    if let Some(root) = steam_root {
        let p = root
            .join("appcache")
            .join("achievementscache")
            .join(appid)
            .join(icon);
        if let Ok(b) = std::fs::read(&p) {
            if is_image_bytes(&b) {
                return Some(b);
            }
        }
    }
    let cached = icon_cache_dir(cache_dir).join(icon);
    if let Ok(b) = std::fs::read(&cached) {
        if is_image_bytes(&b) {
            return Some(b);
        }
    }
    let urls = [
        format!(
            "https://steamcdn-a.akamaihd.net/steamcommunity/public/images/apps/{}/{}",
            appid, icon
        ),
        format!(
            "https://shared.fastly.steamstatic.com/community_assets/images/apps/{}/{}",
            appid, icon
        ),
    ];
    for url in urls {
        if let Some(bytes) = download_bytes(&url, 6000) {
            if is_image_bytes(&bytes) {
                let _ = std::fs::create_dir_all(icon_cache_dir(cache_dir));
                let _ = std::fs::write(&cached, &bytes);
                return Some(bytes);
            }
        }
    }
    None
}

/* ----------------------------- 解锁事件与监视线程 ----------------------------- */

#[derive(Debug, Clone)]
pub struct AchievementEvent {
    pub appid: String,
    pub api_name: String,
    pub title: String,
    pub desc: String,
    pub percent: Option<f32>,
    pub unlocked_at: i64,
    pub icon: Option<Vec<u8>>,
}

pub struct Watcher {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Watcher {
    /// 通知监视线程退出（不阻塞调用方；线程在一个 50ms 睡眠片内退出）
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.join.take();
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// 启动某款 Steam 游戏的成就监视：先把当前已解锁列表当基线，之后只对新解锁触发回调
pub fn start<F>(appid: String, cache_dir: PathBuf, on_event: F) -> Watcher
where
    F: Fn(AchievementEvent) + Send + 'static,
{
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    let join = std::thread::Builder::new()
        .name("ach-watch".into())
        .spawn(move || watch_loop(appid, cache_dir, stop_thread, on_event))
        .ok();
    Watcher { stop, join }
}

fn watch_loop<F>(appid: String, cache_dir: PathBuf, stop: Arc<AtomicBool>, on_event: F)
where
    F: Fn(AchievementEvent),
{
    let Some(steam_root) = find_steam_root() else {
        crate::log::log("ach", "未找到 Steam 安装目录，成就弹窗不生效");
        return;
    };
    let Some(stats_path) = stats_file_for(&steam_root, &appid) else {
        crate::log::log("ach", &format!("找不到成就统计文件 appid={}", appid));
        return;
    };
    let schema_path = steam_root
        .join("appcache")
        .join("stats")
        .join(format!("UserGameStatsSchema_{}.bin", appid));
    let schema = std::fs::read(&schema_path)
        .ok()
        .map(|b| parse_schema(&b))
        .unwrap_or_default();
    let baseline = std::fs::read(&stats_path)
        .ok()
        .map(|b| parse_unlock_times(&b))
        .unwrap_or_default();
    crate::log::log(
        "ach",
        &format!(
            "开始监视成就 appid={} stats={} 成就条目={} 已解锁基线={}",
            appid,
            stats_path.display(),
            schema.len(),
            baseline.len()
        ),
    );

    // 全球解锁率：有缓存立即用；缺失 / 过期在后台线程刷新，不耽误解锁弹窗
    let (pct_tx, pct_rx) = std::sync::mpsc::channel::<HashMap<String, f32>>();
    {
        let appid_pct = appid.clone();
        let cache_pct = cache_dir.clone();
        let _ = std::thread::Builder::new()
            .name("ach-pct".into())
            .spawn(move || {
                let _ = pct_tx.send(load_percent_map(&appid_pct, &cache_pct));
            });
    }
    let mut percents: HashMap<String, f32> = match load_cached_percentages(&appid, &cache_dir) {
        Some((age, map)) if age <= 12 * 3600 => map,
        _ => HashMap::new(),
    };
    let mut pct_pending = true;
    let mut prev = baseline;

    loop {
        // 分段睡眠，尽快响应停止信号
        let mut slept = 0u64;
        while slept < 350 {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
            slept += 50;
        }
        if stop.load(Ordering::SeqCst) {
            return;
        }
        if pct_pending {
            if let Ok(map) = pct_rx.try_recv() {
                percents = map;
                pct_pending = false;
            }
        }
        let Ok(bytes) = std::fs::read(&stats_path) else {
            continue;
        };
        let times = parse_unlock_times(&bytes);
        if times.is_empty() {
            continue;
        }
        let fresh = diff_unlocks(&prev, &times);
        if fresh.is_empty() {
            prev = times;
            continue;
        }
        for ((group, bit), ts) in fresh {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let def = schema.get(&(group.clone(), bit));
            let (api_name, title, desc, icon_name) = match def {
                Some(d) => (d.api_name.clone(), d.name.clone(), d.desc.clone(), d.icon.clone()),
                None => (
                    String::new(),
                    format!("成就 {} #{}", group, bit + 1),
                    String::new(),
                    String::new(),
                ),
            };
            let percent = percents.get(&api_name).copied();
            let icon = load_icon(Some(&steam_root), &appid, &icon_name, &cache_dir);
            crate::log::log(
                "ach",
                &format!(
                    "新解锁 appid={} api={} 名称={} 解锁率={:?} 图标={}",
                    appid,
                    api_name,
                    title,
                    percent,
                    if icon.is_some() { "有" } else { "无" }
                ),
            );
            on_event(AchievementEvent {
                appid: appid.clone(),
                api_name,
                title,
                desc,
                percent,
                unlocked_at: ts,
                icon,
            });
        }
        prev = times;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc_str(out: &mut Vec<u8>, key: &str, val: &str) {
        out.push(0x01);
        out.extend_from_slice(key.as_bytes());
        out.push(0);
        out.extend_from_slice(val.as_bytes());
        out.push(0);
    }
    fn enc_int(out: &mut Vec<u8>, key: &str, val: u32) {
        out.push(0x02);
        out.extend_from_slice(key.as_bytes());
        out.push(0);
        out.extend_from_slice(&val.to_le_bytes());
    }
    fn enc_table(out: &mut Vec<u8>, key: &str, body: impl FnOnce(&mut Vec<u8>)) {
        out.push(0x00);
        out.extend_from_slice(key.as_bytes());
        out.push(0);
        body(out);
        out.push(0x08);
    }
    fn enc_root(body: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let mut out = Vec::new();
        body(&mut out);
        out.push(0x08);
        out
    }

    #[test]
    fn parses_unlock_times_from_cache_groups() {
        let data = enc_root(|o| {
            enc_table(o, "cache", |o| {
                enc_int(o, "crc", 42);
                enc_table(o, "2", |o| {
                    enc_table(o, "AchievementTimes", |o| {
                        enc_int(o, "0", 1700000001);
                        enc_int(o, "31", 1700000002);
                    });
                });
                enc_table(o, "11", |o| {
                    enc_table(o, "AchievementTimes", |o| {
                        enc_int(o, "5", 1700000003);
                    });
                });
            });
        });
        let t = parse_unlock_times(&data);
        assert_eq!(t.len(), 3);
        assert_eq!(t.get(&("2".into(), 0)), Some(&1700000001));
        assert_eq!(t.get(&("2".into(), 31)), Some(&1700000002));
        assert_eq!(t.get(&("11".into(), 5)), Some(&1700000003));
    }

    #[test]
    fn parses_schema_with_chinese_names() {
        let data = enc_root(|o| {
            enc_table(o, "1090630", |o| {
                enc_table(o, "stats", |o| {
                    enc_table(o, "2", |o| {
                        enc_table(o, "bits", |o| {
                            enc_table(o, "0", |o| {
                                enc_str(o, "name", "ACHIEVEMENT000");
                                enc_table(o, "display", |o| {
                                    enc_table(o, "name", |o| {
                                        enc_str(o, "english", "Platinum Sky");
                                        enc_str(o, "schinese", "白金之空");
                                    });
                                    enc_table(o, "desc", |o| {
                                        enc_str(o, "schinese", "已获得所有成就");
                                    });
                                    enc_str(o, "icon", "abc.jpg");
                                    enc_int(o, "hidden", 0);
                                });
                            });
                        });
                    });
                });
            });
        });
        let map = parse_schema(&data);
        let d = map.get(&("2".into(), 0)).expect("achievement parsed");
        assert_eq!(d.api_name, "ACHIEVEMENT000");
        assert_eq!(d.name, "白金之空");
        assert_eq!(d.desc, "已获得所有成就");
        assert_eq!(d.icon, "abc.jpg");
        assert!(!d.hidden);
    }

    #[test]
    fn diff_detects_only_new_unlocks() {
        let mut old = BTreeMap::new();
        old.insert(("2".into(), 0), 100);
        let mut new = old.clone();
        new.insert(("2".into(), 1), 200);
        new.insert(("3".into(), 0), 200);
        let d = diff_unlocks(&old, &new);
        assert_eq!(d.len(), 2);
        assert!(d.iter().all(|(k, _)| k != &("2".into(), 0)));
        assert!(d.contains(&(("2".into(), 1), 200)));
    }

    #[test]
    fn formats_percent_like_plugin() {
        assert_eq!(format_percent(10.0), "10%");
        assert_eq!(format_percent(4.7), "4.7%");
        assert_eq!(format_percent(0.26), "0.3%");
        assert_eq!(format_percent(57.5), "58%");
        assert_eq!(format_percent(100.0), "100%");
        assert_eq!(format_percent(f32::NAN), "--");
    }

    #[test]
    fn parses_global_percentages_from_strings_and_numbers() {
        let v: Value = serde_json::from_str(
            r#"{"achievementpercentages":{"achievements":[
                {"name":"A","percent":"57.5"},{"name":"B","percent":3.2}]}}"#,
        )
        .unwrap();
        let m = parse_global_percentages(&v).unwrap();
        assert!((m["A"] - 57.5).abs() < 0.01);
        assert!((m["B"] - 3.2).abs() < 0.01);
    }

    #[test]
    fn parses_login_users_vdf() {
        let text = r#""users"
{
	"76561198721348861"
	{
		"AccountName"		"jmac199005"
		"AutoLogin"		"1"
		"timestamp"		"1798617221"
	}
	"76561198047049024"
	{
		"AccountName"		"other"
		"AutoLogin"		"0"
		"timestamp"		"1798175416"
	}
}"#;
        // 76561198721348861 - 76561197960265728 = 761083133
        assert_eq!(parse_login_users(text), Some("761083133".to_string()));
    }

    #[test]
    #[ignore]
    fn real_machine_steam_files() {
        let Some(root) = find_steam_root() else {
            println!("no ste steam found");
            return;
        };
        let acct = login_users_account(&root);
        println!("steam_root={} login_account={:?}", root.display(), acct);
        for appid in ["1090630", "2067920", "24010", "367500"] {
            let schema_path = root
                .join("appcache")
                .join("stats")
                .join(format!("UserGameStatsSchema_{}.bin", appid));
            if let Ok(bytes) = std::fs::read(&schema_path) {
                let map = parse_schema(&bytes);
                println!("schema {} -> {} achievements", appid, map.len());
                if let Some(first) = map.iter().next() {
                    println!("  sample key={:?} def={:?}", first.0, first.1);
                }
            }
            if let Some(stats) = stats_file_for(&root, appid) {
                if let Ok(bytes) = std::fs::read(&stats) {
                    let times = parse_unlock_times(&bytes);
                    println!("  stats {} -> {} unlocked", stats.display(), times.len());
                } else {
                    println!("  stats target not created yet: {}", stats.display());
                }
            }
        }
        let cache = std::env::temp_dir().join("pcm_ach_test");
        if let Some(map) = fetch_global_percentages("1090630") {
            println!("global percentages 1090630 -> {}", map.len());
            let _ = save_percentages("1090630", &cache, &map);
            if let Some((age, back)) = load_cached_percentages("1090630", &cache) {
                println!("  cache roundtrip age={} entries={}", age, back.len());
            }
        }
    }

    #[test]
    fn quoted_tokens_handles_vdf_lines() {
        assert_eq!(quoted_tokens("\"SteamID\"\t\t\"765611989\"")[0], "SteamID");
        assert_eq!(quoted_tokens("\"SteamID\"\t\t\"765611989\"")[1], "765611989");
    }
}
