//! 应用运行时状态：保存配置存储、扫描缓存与最近一次合并后的游戏列表。

use crate::games;
use crate::scanner;
use crate::store::Store;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Mutex;

pub struct AppState {
    pub store: Store,
    /// 上次全平台扫描结果（只有启动 / 手动刷新时才重扫，其它时候只做合并）
    pub detected: Mutex<Option<Vec<Value>>>,
    /// 最近一次合并并过滤隐藏项后的游戏列表
    pub last_games: Mutex<Vec<Value>>,
}

impl AppState {
    pub fn new(store: Store) -> Self {
        AppState {
            store,
            detected: Mutex::new(None),
            last_games: Mutex::new(Vec::new()),
        }
    }

    /// 全平台扫描（按 id 去重）
    pub fn detect_games(&self) -> Vec<Value> {
        let settings = self.store.get_settings();
        let mut seen: HashSet<String> = HashSet::new();
        let mut list: Vec<Value> = Vec::new();
        for g in scanner::scan_all(&settings) {
            let id = games::vstr(&g, "id");
            if id.is_empty() {
                continue;
            }
            if seen.insert(id.to_lowercase()) {
                list.push(g);
            }
        }
        list
    }

    /// 合并扫描结果 + 手动游戏 + 本地配置（不过滤隐藏项）
    pub fn build_all(&self) -> Vec<Value> {
        let mut cache = self.detected.lock().unwrap();
        if cache.is_none() {
            *cache = Some(self.detect_games());
        }
        let detected = cache.clone().unwrap_or_default();
        drop(cache);
        games::build_all(self, &detected)
    }

    /// 最终列表：过滤隐藏项 + 首页排序
    pub fn build_games(&self) -> Vec<Value> {
        let hidden: HashSet<String> = self.store.get_hidden_games().into_iter().collect();
        let list: Vec<Value> = self
            .build_all()
            .into_iter()
            .filter(|g| !hidden.contains(&games::vstr(g, "id")))
            .collect();
        games::apply_home_order(list)
    }

    /// 刷新游戏列表；rescan=true 时才做全平台扫描（仅启动与「⟳ 刷新」按钮）
    pub fn refresh_cache(&self, rescan: bool) -> Vec<Value> {
        if rescan || self.detected.lock().unwrap().is_none() {
            let detected = self.detect_games();
            *self.detected.lock().unwrap() = Some(detected);
        }
        let list = self.build_games();
        *self.last_games.lock().unwrap() = list.clone();
        list
    }

    pub fn find_game(&self, id: &str) -> Option<Value> {
        self.last_games
            .lock()
            .unwrap()
            .iter()
            .find(|g| games::vstr(g, "id") == id)
            .cloned()
    }
}
