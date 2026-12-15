//! 主进程统一 HTTP 客户端（对应原 netfetch.js）。
//!
//! 原 Electron 版用 `net.fetch` 走 Chromium 网络栈来吃系统代理；Tauri 没有 Chromium 主进程网络栈，
//! 这里用 reqwest（rustls）并显式读取 Windows 系统代理（HKCU Internet Settings），
//! 同时保留环境变量代理（reqwest 默认支持）。下载图片时按文件头修正扩展名，
//! 探活（不落盘）时用 Range 只拿响应头。

#![allow(dead_code)]

use serde_json::Value;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct NetError {
    pub message: String,
    /// true = 没连上 / 超时（暂态）；false = 服务器明确答复了错误码
    pub network: bool,
}

#[derive(Debug, Clone)]
pub struct DownloadResult {
    pub ok: bool,
    pub status: Option<u16>,
    pub network: bool,
    pub path: Option<String>,
}

/// 从 Windows 注册表读取系统代理地址（返回 `http://host:port` 形式）。
/// 支持 `host:port`、`http=host:port;https=host:port` 两种常见写法；未启用返回 None。
pub fn read_system_proxy() -> Option<String> {
    let enabled = crate::registry::read_value(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings",
        "ProxyEnable",
    )?;
    if enabled.trim() != "1" {
        return None;
    }
    let server = crate::registry::read_value(
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings",
        "ProxyServer",
    )?;
    parse_proxy_server(&server)
}

/// 解析 ProxyServer 字段（纯函数，便于单测）
pub fn parse_proxy_server(server: &str) -> Option<String> {
    let raw = server.trim();
    if raw.is_empty() {
        return None;
    }
    let mut picked: Option<&str> = None;
    let mut socks: Option<&str> = None;
    for part in raw.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((proto, addr)) = part.split_once('=') {
            let p = proto.trim().to_ascii_lowercase();
            let addr = addr.trim();
            if addr.is_empty() {
                continue;
            }
            if p == "http" || p == "https" {
                if picked.is_none() {
                    picked = Some(addr);
                }
            } else if p == "socks" && socks.is_none() {
                socks = Some(addr);
            }
        } else {
            picked = Some(part);
            break;
        }
    }
    let host = picked.or(socks)?;
    if host.contains("://") {
        Some(host.to_string())
    } else {
        Some(format!("http://{}", host))
    }
}

/// 当前是否走系统代理 / 环境变量代理（界面展示「系统代理」还是「直连」）
pub fn using_system_proxy() -> bool {
    if read_system_proxy().is_some() {
        return true;
    }
    for k in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        if let Ok(v) = std::env::var(k) {
            if !v.trim().is_empty() {
                return true;
            }
        }
    }
    false
}

/// 界面显示用：与原版 `usingChromiumStack() ? 'chromium' : 'node'` 对应
pub fn network_label() -> &'static str {
    if using_system_proxy() {
        "chromium"
    } else {
        "node"
    }
}

fn build_client(timeout_ms: u64) -> Result<reqwest::blocking::Client, NetError> {
    let timeout = Duration::from_millis(timeout_ms.max(500));
    let mut b = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_millis(timeout_ms.clamp(1000, 10_000)))
        .user_agent("PC Game Master/1.0.5 (Tauri)");
    if let Some(proxy) = read_system_proxy() {
        if let Ok(p) = reqwest::Proxy::all(&proxy) {
            b = b.proxy(p);
        }
    }
    b.build().map_err(|e| NetError {
        message: format!("HTTP 客户端初始化失败：{}", e),
        network: true,
    })
}

/// 取 JSON（带超时 + 轻量重试），语义同 netfetch.getJson
pub fn get_json(
    url: &str,
    headers: &[(String, String)],
    timeout_ms: u64,
    tries: u32,
) -> Result<Value, NetError> {
    let tries = tries.max(1);
    let mut last_err: Option<NetError> = None;
    for i in 0..tries {
        let client = match build_client(timeout_ms) {
            Ok(c) => c,
            Err(e) => {
                last_err = Some(e);
                continue;
            }
        };
        let mut req = client.get(url);
        for (k, v) in headers {
            req = req.header(k.as_str(), v.as_str());
        }
        match req.send() {
            Ok(resp) => {
                let status = resp.status();
                if !status.is_success() {
                    last_err = Some(NetError {
                        message: format!("HTTP {}", status.as_u16()),
                        network: false,
                    });
                } else {
                    match resp.json::<Value>() {
                        Ok(v) => return Ok(v),
                        Err(e) => {
                            last_err = Some(NetError {
                                message: format!("响应解析失败：{}", e),
                                network: false,
                            });
                        }
                    }
                }
            }
            Err(e) => {
                last_err = Some(NetError {
                    message: format!("请求失败：{}", e),
                    network: true,
                });
            }
        }
        if i + 1 < tries {
            std::thread::sleep(Duration::from_millis(400 * (i as u64 + 1)));
        }
    }
    Err(last_err.unwrap_or(NetError {
        message: "请求失败".to_string(),
        network: true,
    }))
}

/// 按文件头猜真实图片格式（图床会用 .jpg 后缀返回 WebP/PNG）
pub fn sniff_image_ext(buf: &[u8]) -> Option<&'static str> {
    if buf.len() < 12 {
        return None;
    }
    if buf[0] == 0xFF && buf[1] == 0xD8 {
        return Some(".jpg");
    }
    if buf[0] == 0x89 && buf[1] == 0x50 && buf[2] == 0x4E && buf[3] == 0x47 {
        return Some(".png");
    }
    if &buf[0..4] == b"RIFF" && &buf[8..12] == b"WEBP" {
        return Some(".webp");
    }
    if &buf[0..3] == b"GIF" {
        return Some(".gif");
    }
    if &buf[0..2] == b"BM" {
        return Some(".bmp");
    }
    None
}

/// 下载文件到本地并区分失败原因；成功时按真实格式修正扩展名，返回最终路径
pub fn download_detail(url: &str, dest: &Path, timeout_ms: u64) -> DownloadResult {
    let client = match build_client(timeout_ms) {
        Ok(c) => c,
        Err(_) => {
            return DownloadResult { ok: false, status: None, network: true, path: None };
        }
    };
    let resp = match client.get(url).send() {
        Ok(r) => r,
        Err(_) => {
            return DownloadResult { ok: false, status: None, network: true, path: None };
        }
    };
    let status = resp.status().as_u16();
    if !resp.status().is_success() {
        return DownloadResult { ok: false, status: Some(status), network: false, path: None };
    }
    let buf = match resp.bytes() {
        Ok(b) => b,
        Err(_) => {
            return DownloadResult { ok: false, status: None, network: true, path: None };
        }
    };
    if buf.is_empty() {
        return DownloadResult { ok: false, status: Some(status), network: false, path: None };
    }
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::write(dest, &buf).is_err() {
        return DownloadResult { ok: false, status: Some(status), network: false, path: None };
    }
    let dest_str = dest.to_string_lossy().to_string();
    let mut out = dest_str.clone();
    if let Some(ext) = sniff_image_ext(&buf) {
        let cur = dest
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()))
            .unwrap_or_default();
        if cur != ext {
            let fixed = format!("{}{}", &dest_str[..dest_str.len().saturating_sub(cur.len())], ext);
            if std::fs::rename(dest, &fixed).is_ok() {
                out = fixed;
            } else {
                out = dest_str;
            }
        }
    }
    DownloadResult { ok: true, status: Some(status), network: false, path: Some(out) }
}

/// 下载到指定路径，成功返回 true
pub fn download_to(url: &str, dest: &Path, timeout_ms: u64) -> bool {
    download_detail(url, dest, timeout_ms).ok
}

/// 只探活不落盘：Range 只取 0-0 字节，拿到响应头即断开
pub fn probe_detail(url: &str, timeout_ms: u64) -> (bool, bool) {
    let client = match build_client(timeout_ms) {
        Ok(c) => c,
        Err(_) => return (false, true),
    };
    match client.get(url).header("Range", "bytes=0-0").send() {
        Ok(resp) => {
            let ok = resp.status().is_success();
            let len_zero = resp
                .headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.trim() == "0")
                .unwrap_or(false);
            (ok && !len_zero, false)
        }
        Err(_) => (false, true),
    }
}

/// 百分号编码任意字符串（用于 URL 查询参数，比 percent_encode_path 更严格）
pub fn url_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for &b in s.as_bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniff_image_headers() {
        assert_eq!(sniff_image_ext(&[0xFF, 0xD8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), Some(".jpg"));
        assert_eq!(sniff_image_ext(b"\x89PNG\r\n\x1a\n\0\0\0\0"), Some(".png"));
        assert_eq!(sniff_image_ext(b"RIFF\0\0\0\0WEBPxxxx"), Some(".webp"));
        assert_eq!(sniff_image_ext(b"GIF89axxxxxxx"), Some(".gif"));
        assert_eq!(sniff_image_ext(b"BMxxxxxxxxxx"), Some(".bmp"));
        assert_eq!(sniff_image_ext(b"short"), None);
        assert_eq!(sniff_image_ext(b"not an image at all"), None);
    }

    #[test]
    fn parse_proxy_variants() {
        assert_eq!(parse_proxy_server("127.0.0.1:7890").as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(
            parse_proxy_server("http=127.0.0.1:7890;https=127.0.0.1:7891;ftp=127.0.0.1:7892").as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            parse_proxy_server("https=proxy.local:8443;http=proxy.local:8080").as_deref(),
            Some("http://proxy.local:8443")
        );
        assert_eq!(parse_proxy_server("http://127.0.0.1:7890").as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(parse_proxy_server(""), None);
        assert_eq!(parse_proxy_server("http="), None);
    }

    #[test]
    fn url_encode_escapes_reserved() {
        assert_eq!(url_encode_component("a b/c:d=e&f"), "a%20b%2Fc%3Ad%3De%26f");
        assert_eq!(url_encode_component("中文"), "%E4%B8%AD%E6%96%87");
        assert_eq!(url_encode_component("A-z_0.9~"), "A-z_0.9~");
    }
}
