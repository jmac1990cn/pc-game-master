//! 本地成就推送接口：给 Xbox / Epic / 育碧 / GOG / 战网 / EA 等没有本地成就文件的平台用。
//!
//! 只监听 `127.0.0.1:39517`（被占用时顺延到 39518…39528），不对外网开放。协议：
//! - `GET /ping` → `{"ok":true,"app":"PC Game Master","version":"…"}`
//! - `POST /achievement`，JSON 请求体：
//! ```json
//! {
//!   "platform": "epic",          // steam | epic | xbox | ubisoft | battlenet | gog | ea | playstation | nintendo …
//!   "title": "成就名称",          // 必填
//!   "desc": "成就描述",           // 可选，非魔兽样式显示
//!   "game": "游戏名",             // 可选，决定截图文件夹名
//!   "percent": 12.5,             // 可选，全球解锁率
//!   "icon": "C:\\path\\icon.png", // 可选，本地图标文件路径
//!   "style": "xbox",             // 可选，覆盖设置里的样式；auto 表示按平台自动
//!   "label": "获得成就",          // 可选，小标题
//!   "position": "bottom-right",  // 可选，覆盖弹窗位置
//!   "scale": 1.0,                // 可选，0.5–2.5
//!   "screenshot": true           // 可选，是否自动截图
//! }
//! ```
//! 命令行等价入口：`pc-game-master.exe --ach-toast --platform epic --title "…" [--percent 10] [--game "…"]`

use crate::backend::Backend;
use crate::log::log;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{TcpStream, TcpListener};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const BASE_PORT: u16 = 39517;
const PORT_TRIES: u16 = 12;
const MAX_BODY: usize = 256 * 1024;
const MAX_HEADER: usize = 16 * 1024;

static ACTIVE_PORT: AtomicU16 = AtomicU16::new(0);

/// 实际监听的端口（0 表示未启动）
pub fn active_port() -> Option<u16> {
    match ACTIVE_PORT.load(Ordering::SeqCst) {
        0 => None,
        p => Some(p),
    }
}

/// 启动接口线程（只调用一次；端口占用时自动顺延）
pub fn start(backend: Arc<Backend>) {
    for off in 0..PORT_TRIES {
        let port = BASE_PORT + off;
        let Ok(listener) = TcpListener::bind(("127.0.0.1", port)) else {
            continue;
        };
        ACTIVE_PORT.store(port, Ordering::SeqCst);
        log(
            "bridge",
            &format!("本地成就推送接口已监听 http://127.0.0.1:{}/achievement", port),
        );
        let _ = std::thread::Builder::new()
            .name("ach-bridge".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    let b = backend.clone();
                    let _ = std::thread::Builder::new()
                        .name("ach-bridge-conn".into())
                        .spawn(move || handle_conn(stream, &b));
                }
            });
        return;
    }
    log(
        "bridge",
        &format!(
            "本地成就推送端口 {}-{} 全部被占用，外部平台推送不可用",
            BASE_PORT,
            BASE_PORT + PORT_TRIES - 1
        ),
    );
}

#[derive(Debug)]
struct Request {
    method: String,
    path: String,
    body: Vec<u8>,
}

fn handle_conn(mut stream: TcpStream, backend: &Backend) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
    let Some(req) = read_request(&mut stream) else {
        return;
    };
    let (status, body) = route(&req, backend);
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        _ => "Error",
    };
    let resp = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        status,
        reason,
        body.as_bytes().len(),
        body
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// 从任意读取器解析一个 HTTP 请求（请求行 + 头 + Content-Length 指定的请求体）
fn read_request<R: Read>(r: &mut R) -> Option<Request> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(p) = find_sub(&buf, b"\r\n\r\n") {
            break p;
        }
        if buf.len() > MAX_HEADER {
            return None;
        }
        let n = r.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split_whitespace();
    let method = first.next()?.to_string();
    let path = first.next()?.to_string();
    let mut content_len = 0usize;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse::<usize>().unwrap_or(0).min(MAX_BODY);
            }
        }
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < content_len {
        let n = r.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_len);
    Some(Request {
        method,
        path,
        body,
    })
}

fn route(req: &Request, backend: &Backend) -> (u16, String) {
    let path = req.path.split('?').next().unwrap_or("");
    if req.method == "GET" && path == "/ping" {
        return (
            200,
            json!({
                "ok": true,
                "app": "PC Game Master",
                "version": env!("CARGO_PKG_VERSION")
            })
            .to_string(),
        );
    }
    if req.method == "POST" && path == "/achievement" {
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return (400, json!({ "ok": false, "message": "请求体不是合法 JSON" }).to_string());
        };
        return match backend.external_achievement(&v) {
            Ok(()) => (200, json!({ "ok": true }).to_string()),
            Err(e) => (400, json!({ "ok": false, "message": e }).to_string()),
        };
    }
    (
        404,
        json!({ "ok": false, "message": "未知接口，请使用 GET /ping 或 POST /achievement" }).to_string(),
    )
}

/// 向正在运行的管家推送一条成就（命令行与测试用）；返回响应 JSON
pub fn send_local(body: &str) -> Option<Value> {
    let body = body.as_bytes();
    for off in 0..PORT_TRIES {
        let port = BASE_PORT + off;
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) else {
            continue;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
        let req = format!(
            "POST /achievement HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            port,
            body.len()
        );
        if stream.write_all(req.as_bytes()).is_err() || stream.write_all(body).is_err() {
            continue;
        }
        let _ = stream.flush();
        let mut resp = Vec::new();
        let mut chunk = [0u8; 2048];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    resp.extend_from_slice(&chunk[..n]);
                    if resp.len() > 64 * 1024 {
                        break;
                    }
                }
            }
        }
        let text = String::from_utf8_lossy(&resp);
        if let Some(p) = text.find("\r\n\r\n") {
            if let Ok(v) = serde_json::from_str::<Value>(&text[p + 4..]) {
                return Some(v);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn parses_http_request_with_body() {
        let body = r#"{"platform":"epic","title":"测试成就","percent":10}"#;
        let raw = format!(
            "POST /achievement HTTP/1.1\r\nHost: 127.0.0.1:39517\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        let req = read_request(&mut Cursor::new(raw.as_bytes())).unwrap();
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/achievement");
        assert_eq!(String::from_utf8(req.body.clone()).unwrap(), body);
    }

    #[test]
    fn parses_ping_request() {
        let raw = "GET /ping HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        let req = read_request(&mut Cursor::new(raw.as_bytes())).unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/ping");
        assert!(req.body.is_empty());
    }

    #[test]
    #[ignore = "真机诊断：启动本地成就接口并推送一条成就（会弹一次弹窗）"]
    fn real_machine_bridge_roundtrip() {
        let (_be, _rx) = crate::backend::Backend::new();
        let port = active_port().expect("本地成就接口未启动");
        // GET /ping
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(800)).unwrap();
        s.write_all(b"GET /ping HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.contains("\"ok\":true"), "ping 响应异常: {}", resp);
        // POST /achievement
        let payload = json!({
            "platform": "epic",
            "title": "接口测试成就",
            "desc": "来自本地接口的测试推送",
            "game": "接口测试游戏",
            "percent": 33.3,
            "style": "xbox",
            "screenshot": false
        });
        let r = send_local(&payload.to_string()).expect("接口无响应");
        assert_eq!(r.get("ok").and_then(|v| v.as_bool()), Some(true), "推送失败: {}", r);
        // 缺 title 应报错
        let bad = send_local(&json!({"platform": "xbox"}).to_string()).expect("接口无响应");
        assert_eq!(bad.get("ok").and_then(|v| v.as_bool()), Some(false));
        std::thread::sleep(Duration::from_millis(800));
    }

    #[test]
    fn rejects_truncated_request() {
        let raw = b"GET /ping HTTP/1.1\r\nHost: 127";
        assert!(read_request(&mut Cursor::new(raw.as_slice())).is_none());
    }
}
