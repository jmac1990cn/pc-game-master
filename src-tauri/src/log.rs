//! 诊断日志：追加写入 userData/logs/pc-game-master.log

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();
static LOG_LOCK: Mutex<()> = Mutex::new(());

pub fn init(user_data: &Path) {
    let dir = user_data.join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let _ = LOG_PATH.set(dir.join("pc-game-master.log"));
}

/// 写一行日志 `[时间] [tag] msg`；写盘失败静默忽略（日志永远不能影响主流程）
pub fn log(tag: &str, msg: &str) {
    let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    let line = format!("[{}] [{}] {}\n", ts, tag, msg);
    let _g = LOG_LOCK.lock();
    if let Some(p) = LOG_PATH.get() {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(p) {
            let _ = f.write_all(line.as_bytes());
        }
    }
}
