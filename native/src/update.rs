//! 自动更新：启动后查询 GitHub 最新正式版 Release（/releases/latest 仅返回非预发布、非草稿版本）。
//!
//! 流程：
//! 1. 后台线程 GET `releases/latest`，比较 tag 版本号与当前 `CARGO_PKG_VERSION`；
//! 2. 发现更新时界面弹出提示，用户可「立即更新」或「打开发布页」或关闭；
//! 3. 立即更新：后台流式下载 `pc-game-master.exe` 到临时目录（带进度、可取消）；
//! 4. 下载完成后自动重启：用新下载的程序自身作为更新助手（`--apply-update <目标路径>`），
//!    旧进程退出后助手把自身覆盖到原程序路径并拉起程序，完成更新。
//!
//! 关闭提示 / 不更新不影响当前版本正常使用。

use serde_json::Value;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const RELEASES_API: &str = "https://api.github.com/repos/jmac1990cn/pc-game-master/releases/latest";
pub const RELEASES_PAGE: &str = "https://github.com/jmac1990cn/pc-game-master/releases/latest";

/// 可用的新版本信息（来自 GitHub Release）
#[derive(Clone, Debug)]
pub struct UpdateInfo {
    /// 纯版本号，如 `2.2.0`
    pub version: String,
    /// 原始 tag，如 `v2.2.0`
    pub tag: String,
    /// Release 说明（纯文本）
    pub notes: String,
    /// Release 页面（手动下载 / 查看说明）
    pub page_url: String,
    /// 可执行文件下载地址（没有资产时为空）
    pub asset_url: String,
    pub asset_name: String,
    pub asset_size: u64,
}

#[derive(Clone, Debug)]
pub enum UpdatePhase {
    /// 刚发现新版本，等待用户选择
    Prompt,
    /// 正在后台下载
    Downloading,
    /// 下载完成，到 `apply_at` 后自动重启并覆盖安装
    Ready { path: PathBuf, apply_at: Instant },
    /// 下载或安装失败
    Failed,
}

/// 更新提示弹窗的完整状态
pub struct UpdateState {
    pub info: UpdateInfo,
    pub phase: UpdatePhase,
    pub progress: std::sync::Arc<AtomicU64>,
    pub cancel: std::sync::Arc<AtomicBool>,
    pub error: String,
}

impl UpdateState {
    pub fn new(info: UpdateInfo) -> Self {
        UpdateState {
            info,
            phase: UpdatePhase::Prompt,
            progress: std::sync::Arc::new(AtomicU64::new(0)),
            cancel: std::sync::Arc::new(AtomicBool::new(false)),
            error: String::new(),
        }
    }
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// 解析版本号（允许 `v` 前缀；忽略 `-beta.1` / `+build` 之类的后缀），返回 (主, 次, 修订)
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let s = s.trim();
    let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
    let core = s.split(|c| c == '-' || c == '+').next()?.trim();
    if core.is_empty() {
        return None;
    }
    let mut parts = core.split('.');
    let a = parts.next()?.parse::<u64>().ok()?;
    let b = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let c = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((a, b, c))
}

/// 版本号 `latest` 是否高于 `current`（解析失败的版本一律视为不高于）
pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

/// 从 GitHub Release JSON 解析出可更新信息；若并非更新的正式版返回 `Ok(None)`
pub fn parse_release(v: &Value, current: &str) -> Result<Option<UpdateInfo>, String> {
    if v.get("draft").and_then(|x| x.as_bool()).unwrap_or(false)
        || v.get("prerelease").and_then(|x| x.as_bool()).unwrap_or(false)
    {
        return Ok(None);
    }
    let tag = v.get("tag_name").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    if !is_newer(&tag, current) {
        return Ok(None);
    }
    let Some(latest) = parse_version(&tag) else {
        return Ok(None);
    };
    let version = format!("{}.{}.{}", latest.0, latest.1, latest.2);
    let notes = v.get("body").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let page_url = v
        .get("html_url")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(RELEASES_PAGE)
        .to_string();
    let mut asset_url = String::new();
    let mut asset_name = String::new();
    let mut asset_size = 0u64;
    if let Some(arr) = v.get("assets").and_then(|x| x.as_array()) {
        let pick = arr
            .iter()
            .find(|a| {
                a.get("name")
                    .and_then(|x| x.as_str())
                    .map(|n| n.eq_ignore_ascii_case("pc-game-master.exe"))
                    .unwrap_or(false)
            })
            .or_else(|| {
                arr.iter().find(|a| {
                    a.get("name")
                        .and_then(|x| x.as_str())
                        .map(|n| n.to_ascii_lowercase().ends_with(".exe"))
                        .unwrap_or(false)
                })
            });
        if let Some(a) = pick {
            asset_url = a
                .get("browser_download_url")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            asset_name = a.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
            asset_size = a.get("size").and_then(|x| x.as_u64()).unwrap_or(0);
        }
    }
    Ok(Some(UpdateInfo {
        version,
        tag,
        notes,
        page_url,
        asset_url,
        asset_name,
        asset_size,
    }))
}

/// 查询 GitHub 最新正式版 Release；有更新时返回 `Ok(Some(info))`
pub fn check_latest() -> Result<Option<UpdateInfo>, String> {
    let headers = [
        ("Accept".to_string(), "application/vnd.github+json".to_string()),
        ("X-GitHub-Api-Version".to_string(), "2022-11-28".to_string()),
    ];
    let v = crate::netfetch::get_json(RELEASES_API, &headers, 12_000, 2).map_err(|e| e.message)?;
    parse_release(&v, current_version())
}

pub fn update_dir() -> PathBuf {
    std::env::temp_dir().join("PCGameMasterUpdate")
}

pub fn download_target() -> PathBuf {
    update_dir().join("pc-game-master.exe")
}

fn build_client(url: &str) -> Result<reqwest::blocking::Client, String> {
    // 下载可能较慢（15MB 左右，GitHub 在部分网络下带宽很低），给足 30 分钟总超时；
    // 连接阶段 15 秒超时，用户可随时点「取消下载」中止。
    let mut b = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(1800))
        .user_agent(format!("PC Game Master/{}", current_version()));
    let local = url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost");
    if !local {
        if let Some(proxy) = crate::netfetch::read_system_proxy() {
            if let Ok(p) = reqwest::Proxy::all(&proxy) {
                b = b.proxy(p);
            }
        }
    }
    b.build().map_err(|e| format!("HTTP 客户端初始化失败：{}", e))
}

/// 流式下载更新包到 `dest`（先写 `.part` 临时文件，校验大小与 MZ 头后再改名）。
/// `progress` 记录已下载字节数；`cancel` 置 true 时中止并清理临时文件。
pub fn download_asset(
    url: &str,
    dest: &Path,
    expected_size: u64,
    progress: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if url.is_empty() {
        return Err("该版本没有可自动下载的安装包，请打开发布页手动下载".into());
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建更新目录失败：{}", e))?;
    }
    let part = dest.with_extension("exe.part");
    let _ = std::fs::remove_file(&part);
    let client = build_client(url)?;
    let mut resp = client
        .get(url)
        .send()
        .map_err(|e| format!("下载失败：{}", e))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("下载失败：HTTP {}", status.as_u16()));
    }
    let mut file = std::fs::File::create(&part).map_err(|e| format!("创建下载文件失败：{}", e))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut got: u64 = 0;
    progress.store(0, Ordering::Relaxed);
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = std::fs::remove_file(&part);
            return Err("已取消下载".into());
        }
        let n = match resp.read(&mut buf) {
            Ok(n) => n,
            Err(e) => {
                drop(file);
                let _ = std::fs::remove_file(&part);
                return Err(format!("下载中断：{}", e));
            }
        };
        if n == 0 {
            break;
        }
        if let Err(e) = file.write_all(&buf[..n]) {
            drop(file);
            let _ = std::fs::remove_file(&part);
            return Err(format!("写入更新文件失败：{}", e));
        }
        got += n as u64;
        progress.store(got, Ordering::Relaxed);
    }
    drop(file);
    if cancel.load(Ordering::Relaxed) {
        let _ = std::fs::remove_file(&part);
        return Err("已取消下载".into());
    }
    if got == 0 {
        let _ = std::fs::remove_file(&part);
        return Err("下载失败：文件为空".into());
    }
    if expected_size > 0 && got != expected_size {
        let _ = std::fs::remove_file(&part);
        return Err(format!("下载文件大小不符（{} / {} 字节）", got, expected_size));
    }
    // 确认是 Windows 可执行文件（避免把错误页 / 截断内容当成更新包）
    let mut head = [0u8; 2];
    let ok_head = std::fs::File::open(&part)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok()
        && &head == b"MZ";
    if !ok_head {
        let _ = std::fs::remove_file(&part);
        return Err("下载的文件不是有效的 Windows 程序".into());
    }
    let _ = std::fs::remove_file(dest);
    std::fs::rename(&part, dest).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        format!("保存更新文件失败：{}", e)
    })?;
    Ok(())
}

/// 程序所在目录是否可写（用探测文件检查，提前发现权限不足）
pub fn can_write_dir(target: &Path) -> bool {
    let Some(dir) = target.parent() else {
        return false;
    };
    let probe = dir.join(format!(".pcgm-update-probe-{}", std::process::id()));
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// 启动更新助手：新下载的程序以 `--apply-update <目标路径>` 方式运行，
/// 等待旧进程退出后覆盖目标程序并重新启动它。
#[cfg(windows)]
pub fn spawn_apply(new_exe: &Path, target: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let mut cmd = std::process::Command::new(new_exe);
    cmd.arg("--apply-update")
        .arg(target.to_string_lossy().to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("启动更新助手失败：{}", e))
}

#[cfg(not(windows))]
pub fn spawn_apply(new_exe: &Path, target: &Path) -> Result<(), String> {
    std::process::Command::new(new_exe)
        .arg("--apply-update")
        .arg(target.to_string_lossy().to_string())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("启动更新助手失败：{}", e))
}

/// 更新助手主流程：等待旧进程释放文件 → 用自身覆盖目标程序 → 拉起目标程序。
/// 覆盖失败（如权限不足）时仍会重新拉起原程序，保证不会把用户的程序弄丢。
pub fn run_apply_update(target: &str) -> ! {
    let dir = update_dir();
    let _ = std::fs::create_dir_all(&dir);
    let log_file = dir.join("update.log");
    let write_log = |msg: &str| {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&log_file) {
            let _ = writeln!(
                f,
                "[{}] {}",
                chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
                msg
            );
        }
    };
    let target = PathBuf::from(target);
    let me = std::env::current_exe().unwrap_or_default();
    write_log(&format!(
        "更新助手启动：{} -> {} (pid={})",
        me.display(),
        target.display(),
        std::process::id()
    ));
    // 给旧进程一点时间退出并释放可执行文件；随后重试覆盖（旧进程未退出时会因文件占用失败）
    std::thread::sleep(Duration::from_millis(300));
    let mut copied = false;
    let mut last_err = String::new();
    for i in 0..120 {
        if me.as_os_str().is_empty() {
            last_err = "找不到当前程序路径".into();
            break;
        }
        match std::fs::copy(&me, &target) {
            Ok(n) => {
                copied = true;
                write_log(&format!("已覆盖目标程序（{} 字节，第 {} 次尝试）", n, i + 1));
                break;
            }
            Err(e) => {
                last_err = e.to_string();
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }
    if !copied {
        write_log(&format!("覆盖目标程序失败：{}；将重新启动原程序", last_err));
    }
    match std::process::Command::new(&target).spawn() {
        Ok(_) => write_log("已重新启动目标程序"),
        Err(e) => write_log(&format!("重新启动目标程序失败：{}", e)),
    }
    std::process::exit(if copied { 0 } else { 1 });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare() {
        assert!(is_newer("v2.2.0", "2.1.4"));
        assert!(is_newer("2.10.0", "2.9.9"));
        assert!(!is_newer("v2.1.4", "2.1.4"));
        assert!(!is_newer("2.1.3", "2.1.4"));
        assert!(!is_newer("not-a-version", "2.1.4"));
        assert_eq!(parse_version("v2.1.4-beta.1"), Some((2, 1, 4)));
        assert_eq!(parse_version("2.2"), Some((2, 2, 0)));
        assert_eq!(parse_version("2.2.0+build7"), Some((2, 2, 0)));
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn release_parsing() {
        let v = serde_json::json!({
            "tag_name": "v9.9.9",
            "prerelease": false,
            "draft": false,
            "body": "notes here",
            "html_url": "https://github.com/jmac1990cn/pc-game-master/releases/tag/v9.9.9",
            "assets": [
                {"name": "readme.txt", "browser_download_url": "https://example/readme", "size": 10},
                {"name": "pc-game-master.exe", "browser_download_url": "https://example/dl", "size": 123}
            ]
        });
        let info = parse_release(&v, "2.1.4").unwrap().unwrap();
        assert_eq!(info.version, "9.9.9");
        assert_eq!(info.asset_url, "https://example/dl");
        assert_eq!(info.asset_name, "pc-game-master.exe");
        assert_eq!(info.asset_size, 123);
        assert_eq!(info.notes, "notes here");

        // 预发布版不提示
        let pre = serde_json::json!({"tag_name": "v9.9.9", "prerelease": true, "draft": false, "assets": []});
        assert!(parse_release(&pre, "2.1.4").unwrap().is_none());
        // 草稿不提示
        let draft = serde_json::json!({"tag_name": "v9.9.9", "prerelease": false, "draft": true, "assets": []});
        assert!(parse_release(&draft, "2.1.4").unwrap().is_none());
        // 同版本 / 旧版本不提示
        let same = serde_json::json!({"tag_name": "v2.1.4", "prerelease": false, "draft": false, "assets": []});
        assert!(parse_release(&same, "2.1.4").unwrap().is_none());
        let old = serde_json::json!({"tag_name": "v2.1.0", "prerelease": false, "draft": false, "assets": []});
        assert!(parse_release(&old, "2.1.4").unwrap().is_none());
        // 没有 exe 资产时仍返回更新信息，仅 asset_url 为空
        let noasset = serde_json::json!({"tag_name": "v2.2.0", "prerelease": false, "draft": false, "assets": []});
        let info = parse_release(&noasset, "2.1.4").unwrap().unwrap();
        assert!(info.asset_url.is_empty());
        assert_eq!(info.page_url, RELEASES_PAGE);
    }

    fn serve_once(body: Vec<u8>) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = [0u8; 1024];
                let _ = stream.read(&mut req);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        (format!("http://{}/pc-game-master.exe", addr), handle)
    }

    #[test]
    fn download_local_http() {
        let body: Vec<u8> = b"MZ\x90\x00pcgm-test-update-body".to_vec();
        let dir = std::env::temp_dir().join(format!("pcgm-update-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dest = dir.join("pc-game-master.exe");
        let progress = AtomicU64::new(0);
        let cancel = AtomicBool::new(false);

        // 正常下载：写入进度、校验大小与 MZ 头后改名为目标文件
        let (url, h) = serve_once(body.clone());
        let res = download_asset(&url, &dest, body.len() as u64, &progress, &cancel);
        h.join().unwrap();
        assert!(res.is_ok(), "download failed: {:?}", res);
        assert_eq!(progress.load(Ordering::Relaxed), body.len() as u64);
        assert_eq!(std::fs::read(&dest).unwrap(), body);

        // 大小不符：报错并清理临时/目标文件
        let dest2 = dir.join("bad.exe");
        let (url2, h2) = serve_once(body.clone());
        let progress2 = AtomicU64::new(0);
        let cancel2 = AtomicBool::new(false);
        let res2 = download_asset(&url2, &dest2, body.len() as u64 + 10, &progress2, &cancel2);
        h2.join().unwrap();
        assert!(res2.is_err());
        assert!(!dest2.exists());
        assert!(!dest.with_extension("exe.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
