//! 本地配置存储：在 userData 下维护 config.json（与 Electron 版 store.js 结构与语义保持一致）。
//!
//! config.json 的结构（字段全部按原样保留，未知字段不丢弃）：
//!   games:        { [gameId]: { trainer, launchOrder, trainerDelay, customBackground, customCover,
//!                              customName, appid, saveDir, launchArgs, launchArgsMode, audioDevice, dlcManual } }
//!   manualGames:  用户手动添加的游戏
//!   metadata:     游戏基本信息库 { [appid]: { name, nameEn, cover, background, logo, source, ... } }
//!   playtime:     { [gameId]: { ms, last, sessions: [{ t, ms }] } }
//!   hiddenGames:  [gameId]
//!   settings:     扫描开关、扫描路径、音频默认输出通道、界面模式等
//!
//! 之所以内部用 serde_json::Value 而不是强类型结构体：老版本 Electron 写下的 config.json
//! 里有大量可选字段，用 Value 可以保证原有数据零丢失，Rust 侧只做增量修改。

use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const RECENT_WINDOW_MS: i64 = 14 * 24 * 60 * 60 * 1000;
const MAX_SESSIONS: usize = 400;

pub struct Store {
    user_data: PathBuf,
    config_path: PathBuf,
    cache: Mutex<Value>,
}

fn default_settings() -> Value {
    json!({
        "scanSteam": true,
        "scanEpic": true,
        "scanBattleNet": true,
        "scanUbisoft": true,
        "scanXbox": true,
        "scanXboxApps": true,
        "battleNetLauncher": "",
        "extraScanPaths": [],
        "openAtLogin": false,
        "steamGridDbKey": "",
        "cacheImages": true,
        "mode": "fullscreen",
        "trimMemory": true,
        "minimizeOnLaunch": true,
        "restoreBigScreenOnExit": true,
        "startPlatformFirst": true,
        "platformReadyWaitSec": 15,
        "defaultAudioDevice": "",
        "switchAudioOnLaunch": true,
        "focusGameOnLaunch": true,
        "screensaverOnIdle": true,
        "screensaverIdleMin": 3,
        "achievementToast": true,
        "achievementToastPosition": "bottom-right",
        "achievementToastScale": 1.0,
        "achievementToastOpacity": 100,
        "achievementToastStyle": "wow",
        "achievementScreenshot": true
    })
}

fn default_config() -> Value {
    json!({
        "games": {},
        "manualGames": [],
        "metadata": {},
        "playtime": {},
        "hiddenGames": [],
        "settings": default_settings()
    })
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl Store {
    /// 打开用户数据目录并加载 config.json（不存在则用默认配置，不立即写盘——与原版一致）
    pub fn init(user_data: PathBuf) -> Self {
        let _ = fs::create_dir_all(&user_data);
        let config_path = user_data.join("config.json");
        let mut data = if config_path.exists() {
            match fs::read_to_string(&config_path).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
                Some(parsed) if parsed.is_object() => parsed,
                _ => default_config(),
            }
        } else {
            default_config()
        };
        let changed = normalize_config(&mut data, &user_data);
        let store = Store {
            user_data,
            config_path,
            cache: Mutex::new(data),
        };
        if changed {
            store.save();
        }
        store
    }

    pub fn user_data(&self) -> &Path {
        &self.user_data
    }

    pub fn save(&self) {
        let data = self.cache.lock().unwrap();
        let text = match serde_json::to_string_pretty(&*data) {
            Ok(t) => t,
            Err(_) => return,
        };
        // 先写临时文件再改名，避免写一半断电导致 config.json 损坏
        let tmp = self.config_path.with_extension("json.tmp");
        if fs::write(&tmp, text.as_bytes()).is_ok() {
            let _ = fs::rename(&tmp, &self.config_path);
        }
    }

    pub fn get_config(&self) -> Value {
        self.cache.lock().unwrap().clone()
    }

    /* ----------------------------- settings ----------------------------- */

    pub fn get_settings(&self) -> Value {
        let data = self.cache.lock().unwrap();
        let mut s = data.get("settings").cloned().unwrap_or_else(default_settings);
        if let Some(obj) = s.as_object_mut() {
            // 这几项已固定为默认行为，无论历史配置里是否被关掉一律强制开启（同 store.js）
            obj.insert("trimMemory".into(), json!(true));
            obj.insert("minimizeOnLaunch".into(), json!(true));
            obj.insert("restoreBigScreenOnExit".into(), json!(true));
            obj.insert("focusGameOnLaunch".into(), json!(true));
            // SteamGridDB API Key 功能已取消，清掉历史残留
            obj.insert("steamGridDbKey".into(), json!(""));
        }
        s
    }

    pub fn set_settings(&self, patch: &Value) -> Value {
        {
            let mut data = self.cache.lock().unwrap();
            let root = data.as_object_mut().unwrap();
            let settings = root.entry("settings").or_insert_with(default_settings);
            if let (Some(s), Some(p)) = (settings.as_object_mut(), patch.as_object()) {
                for (k, v) in p {
                    s.insert(k.clone(), v.clone());
                }
            }
        }
        self.save();
        self.get_config().get("settings").cloned().unwrap_or_else(default_settings)
    }

    /* ----------------------------- 单游戏配置 ----------------------------- */

    pub fn get_game_config(&self, id: &str) -> Value {
        let data = self.cache.lock().unwrap();
        data.get("games").and_then(|g| g.get(id)).cloned().unwrap_or_else(|| json!({}))
    }

    pub fn set_game_config(&self, id: &str, patch: &Value) -> Value {
        let out = {
            let mut data = self.cache.lock().unwrap();
            let root = data.as_object_mut().unwrap();
            let games = root.entry("games").or_insert_with(|| json!({})).as_object_mut().unwrap();
            let entry = games.entry(id.to_string()).or_insert_with(|| json!({})).as_object_mut().unwrap();
            if let Some(p) = patch.as_object() {
                for (k, v) in p {
                    entry.insert(k.clone(), v.clone());
                }
            }
            Value::Object(entry.clone())
        };
        self.save();
        out
    }

    /* ----------------------------- 手动游戏 ----------------------------- */

    pub fn get_manual_games(&self) -> Vec<Value> {
        self.cache
            .lock()
            .unwrap()
            .get("manualGames")
            .and_then(|m| m.as_array())
            .cloned()
            .unwrap_or_default()
    }

    pub fn add_manual_game(&self, game: Value) {
        {
            let mut data = self.cache.lock().unwrap();
            let root = data.as_object_mut().unwrap();
            let arr = root.entry("manualGames").or_insert_with(|| json!([])).as_array_mut().unwrap();
            arr.push(game);
        }
        self.save();
    }

    pub fn remove_game(&self, id: &str) {
        {
            let mut data = self.cache.lock().unwrap();
            let root = data.as_object_mut().unwrap();
            if let Some(arr) = root.get_mut("manualGames").and_then(|m| m.as_array_mut()) {
                arr.retain(|g| g.get("id").and_then(|v| v.as_str()) != Some(id));
            }
            for key in ["games", "playtime"] {
                if let Some(obj) = root.get_mut(key).and_then(|m| m.as_object_mut()) {
                    obj.remove(id);
                }
            }
        }
        self.save();
    }

    /* ----------------------------- 游玩时长 ----------------------------- */

    pub fn get_playtime(&self, id: &str) -> Option<Value> {
        self.cache.lock().unwrap().get("playtime").and_then(|p| p.get(id)).cloned()
    }

    pub fn get_recent_ms(&self, id: &str, now: i64) -> i64 {
        let data = self.cache.lock().unwrap();
        let cutoff = now - RECENT_WINDOW_MS;
        let mut sum = 0i64;
        if let Some(sessions) = data.get("playtime").and_then(|p| p.get(id)).and_then(|r| r.get("sessions")).and_then(|s| s.as_array()) {
            for s in sessions {
                let t = s.get("t").and_then(|v| v.as_i64()).unwrap_or(0);
                let ms = s.get("ms").and_then(|v| v.as_i64()).unwrap_or(0);
                if t >= cutoff {
                    sum += ms.max(0);
                }
            }
        }
        sum
    }

    /// 累加一次游玩时长（ms 本次时长；at 本次开始时间戳 ms），同时按会话记账供「近两周」统计
    pub fn add_playtime(&self, id: &str, ms: i64, at: i64) -> Value {
        let now = now_ms();
        let delta = ms.max(0);
        let ts = if at > 0 { at } else { now };
        let cutoff = now - RECENT_WINDOW_MS;
        let next = {
            let mut data = self.cache.lock().unwrap();
            let root = data.as_object_mut().unwrap();
            let playtime = root.entry("playtime").or_insert_with(|| json!({})).as_object_mut().unwrap();
            let cur = playtime.get(id).cloned().unwrap_or_else(|| json!({"ms": 0, "last": 0}));
            let cur_ms = cur.get("ms").and_then(|v| v.as_i64()).unwrap_or(0);
            let cur_last = cur.get("last").and_then(|v| v.as_i64()).unwrap_or(0);
            let mut sessions: Vec<Value> = cur
                .get("sessions")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter(|s| s.get("t").and_then(|v| v.as_i64()).unwrap_or(0) >= cutoff)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if delta > 0 && ts >= cutoff {
                sessions.push(json!({ "t": ts, "ms": delta }));
            }
            if sessions.len() > MAX_SESSIONS {
                let drop_n = sessions.len() - MAX_SESSIONS;
                sessions.drain(0..drop_n);
            }
            let next = json!({
                "ms": (cur_ms + delta).max(0),
                "last": cur_last.max(ts),
                "sessions": sessions
            });
            playtime.insert(id.to_string(), next.clone());
            next
        };
        self.save();
        next
    }

    /// 只更新「最后游玩时间」（启动即记）
    pub fn touch_last_played(&self, id: &str, at: i64) -> Value {
        let ts = if at > 0 { at } else { now_ms() };
        let out = {
            let mut data = self.cache.lock().unwrap();
            let root = data.as_object_mut().unwrap();
            let playtime = root.entry("playtime").or_insert_with(|| json!({})).as_object_mut().unwrap();
            let cur = playtime.get(id).cloned().unwrap_or_else(|| json!({"ms": 0, "last": 0}));
            let cur_last = cur.get("last").and_then(|v| v.as_i64()).unwrap_or(0);
            if cur_last > 0 && cur_last >= ts {
                return cur;
            }
            let next = json!({
                "ms": cur.get("ms").and_then(|v| v.as_i64()).unwrap_or(0),
                "last": ts,
                "sessions": cur.get("sessions").cloned().unwrap_or_else(|| json!([]))
            });
            playtime.insert(id.to_string(), next.clone());
            next
        };
        self.save();
        out
    }

    /* ----------------------------- 目录 ----------------------------- */

    pub fn images_dir(&self) -> PathBuf {
        let d = self.user_data.join("images");
        let _ = fs::create_dir_all(&d);
        d
    }

    /// 某款游戏的资源目录（封面/背景/徽标统一缓存在 userData/assets/<id>/）
    pub fn resolve_assets_dir(&self, id: &str) -> PathBuf {
        let safe: String = if id.is_empty() { "unknown".to_string() } else { id.to_string() }
            .chars()
            .map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c })
            .collect();
        let dir = self.user_data.join("assets").join(safe);
        let _ = fs::create_dir_all(&dir);
        dir
    }

    /* ----------------------------- 信息库 ----------------------------- */

    pub fn get_metadata(&self, appid: &str) -> Option<Value> {
        self.cache.lock().unwrap().get("metadata").and_then(|m| m.get(appid)).cloned()
    }

    pub fn set_metadata(&self, rec: &Value) -> Value {
        let appid = rec.get("appid").map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        }).unwrap_or_default();
        {
            let mut data = self.cache.lock().unwrap();
            let root = data.as_object_mut().unwrap();
            let metadata = root.entry("metadata").or_insert_with(|| json!({})).as_object_mut().unwrap();
            metadata.insert(appid, rec.clone());
        }
        self.save();
        rec.clone()
    }

    pub fn metadata_map(&self) -> Map<String, Value> {
        self.cache
            .lock()
            .unwrap()
            .get("metadata")
            .and_then(|m| m.as_object())
            .cloned()
            .unwrap_or_default()
    }

    /* ----------------------------- 隐藏游戏 ----------------------------- */

    pub fn get_hidden_games(&self) -> Vec<String> {
        self.cache
            .lock()
            .unwrap()
            .get("hiddenGames")
            .and_then(|h| h.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default()
    }

    pub fn hide_game(&self, id: &str) -> Vec<String> {
        {
            let mut data = self.cache.lock().unwrap();
            let root = data.as_object_mut().unwrap();
            let arr = root.entry("hiddenGames").or_insert_with(|| json!([])).as_array_mut().unwrap();
            if !arr.iter().any(|v| v.as_str() == Some(id)) {
                arr.push(json!(id));
            }
        }
        self.save();
        self.get_hidden_games()
    }

    pub fn unhide_game(&self, id: &str) -> Vec<String> {
        {
            let mut data = self.cache.lock().unwrap();
            let root = data.as_object_mut().unwrap();
            if let Some(arr) = root.get_mut("hiddenGames").and_then(|h| h.as_array_mut()) {
                arr.retain(|v| v.as_str() != Some(id));
            }
        }
        self.save();
        self.get_hidden_games()
    }
}

/// 确保嵌套对象存在、settings 与默认值合并（对应原版 load() 里的兜底）
fn normalize_config(data: &mut Value, user_data: &Path) -> bool {
    let defaults = default_config();
    let Some(root) = data.as_object_mut() else { return false };
    let def = defaults.as_object().unwrap();
    for (k, v) in def {
        let need_fill = match root.get(k) {
            None | Some(Value::Null) => true,
            _ => false,
        };
        if need_fill {
            root.insert(k.clone(), v.clone());
        }
    }
    // settings 与默认值逐项合并（保留用户已有值）
    let mut merged = default_settings();
    if let (Some(m), Some(cur)) = (merged.as_object_mut(), root.get("settings").and_then(|s| s.as_object())) {
        for (k, v) in cur {
            m.insert(k.clone(), v.clone());
        }
    }
    root.insert("settings".into(), merged);

    let mut changed = false;

    // 迁移 1：Steam 平台游戏 id 即 appid（steam:<appid>）。历史配置里若存在被误填的 games["steam:<n>"].appid
    // （例如在管理弹窗给 Dota 2 填了别的 appid），会导致名称/封面/时长全串到另一款游戏 —— 纠正回 id 里的数字。
    if let Some(games) = root.get_mut("games").and_then(|g| g.as_object_mut()) {
        for (id, cfg) in games.iter_mut() {
            let Some(rest) = id.strip_prefix("steam:") else { continue };
            if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let Some(obj) = cfg.as_object_mut() else { continue };
            let bad = match obj.get("appid") {
                Some(Value::String(s)) => s != rest,
                Some(Value::Number(n)) => n.to_string() != rest,
                Some(Value::Null) | None => false,
                _ => true,
            };
            if bad {
                obj.insert("appid".to_string(), json!(rest));
                changed = true;
            }
        }
    }

    // 迁移 2：old 用户数据目录「游戏管家」已改名为「PC Game Master」，信息库里记录的绝对图片路径
    // 若仍指向旧目录会整片失效 —— 统一改写为当前 userData 下的路径。
    if let Some(parent) = user_data.parent() {
        let old_prefix = parent.join("游戏管家").to_string_lossy().replace('/', "\\");
        let new_prefix = user_data.to_string_lossy().replace('/', "\\");
        if old_prefix != new_prefix {
            if let Some(meta) = root.get_mut("metadata").and_then(|m| m.as_object_mut()) {
                for rec in meta.values_mut() {
                    let Some(obj) = rec.as_object_mut() else { continue };
                    for k in ["cover", "background", "logo"] {
                        let Some(Value::String(s)) = obj.get(k) else { continue };
                        let hit = s
                            .get(..old_prefix.len())
                            .map(|head| head.eq_ignore_ascii_case(&old_prefix))
                            .unwrap_or(false);
                        if hit {
                            let fixed = format!("{}{}", new_prefix, &s[old_prefix.len()..]);
                            obj.insert(k.to_string(), json!(fixed));
                            changed = true;
                        }
                    }
                }
            }
        }
    }

    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_repairs_steam_appid_and_old_metadata_paths() {
        let user_data = Path::new("C:\\Users\\u\\AppData\\Roaming\\PC Game Master");
        let mut data = json!({
            "games": {
                "steam:570": { "appid": "4623570", "audioDevice": "x" },
                "steam:730": { "appid": "730" },
                "manual:1": { "appid": "123" }
            },
            "metadata": {
                "582160": {
                    "cover": "C:\\Users\\u\\AppData\\Roaming\\游戏管家\\assets\\steam_582160\\cover.jpg",
                    "background": "https://x/bg.jpg",
                    "logo": null
                }
            }
        });
        assert!(normalize_config(&mut data, user_data));
        assert_eq!(data["games"]["steam:570"]["appid"], "570");
        assert_eq!(data["games"]["steam:570"]["audioDevice"], "x");
        assert_eq!(data["games"]["steam:730"]["appid"], "730");
        assert_eq!(data["games"]["manual:1"]["appid"], "123");
        assert_eq!(
            data["metadata"]["582160"]["cover"],
            "C:\\Users\\u\\AppData\\Roaming\\PC Game Master\\assets\\steam_582160\\cover.jpg"
        );
        assert_eq!(data["metadata"]["582160"]["background"], "https://x/bg.jpg");
        // 再次归一化应无改动（幂等）
        assert!(!normalize_config(&mut data, user_data));
    }
}
