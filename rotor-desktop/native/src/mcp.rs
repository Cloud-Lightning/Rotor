use anyhow::Context;
use crossbeam_channel::{Receiver, Sender, unbounded};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Deserialize)]
pub struct McpRequest {
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

pub struct McpServer {
    port: u16,
    token: String,
    runtime_path: PathBuf,
    stop: Arc<AtomicBool>,
    rx: Receiver<(McpRequest, Sender<Value>)>,
    handle: Option<JoinHandle<()>>,
}

impl McpServer {
    pub fn start(runtime_path: PathBuf) -> anyhow::Result<Self> {
        let listener =
            TcpListener::bind("127.0.0.1:0").context("绑定本机回环端口 127.0.0.1:0 失败")?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;

        let token = generate_token(port);
        write_runtime_file(&runtime_path, port, &token)?;

        let (tx, rx) = unbounded::<(McpRequest, Sender<Value>)>();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let token_clone = token.clone();

        let handle = thread::Builder::new()
            .name("rotor-mcp".into())
            .spawn(move || serve_loop(listener, token_clone, stop_flag, tx))
            .context("启动 MCP 监听线程失败")?;

        Ok(Self {
            port,
            token,
            runtime_path,
            stop,
            rx,
            handle: Some(handle),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    #[cfg(test)]
    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn try_recv(&self) -> Option<(McpRequest, Sender<Value>)> {
        self.rx.try_recv().ok()
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(
            &format!("127.0.0.1:{}", self.port).parse().unwrap(),
            Duration::from_millis(80),
        );
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let _ = fs::remove_file(&self.runtime_path);
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn generate_token(port: u16) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let addr = (&port as *const u16) as usize;
    let mut hasher = Sha256::new();
    hasher.update(nanos.to_le_bytes());
    hasher.update(pid.to_le_bytes());
    hasher.update(port.to_le_bytes());
    hasher.update(addr.to_le_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(32);
    for b in &digest[..16] {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn write_runtime_file(path: &Path, port: u16, token: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let payload = json!({
        "port": port,
        "token": token,
        "pid": std::process::id(),
        "version": env!("CARGO_PKG_VERSION"),
    });
    if let Some(parent) = path.parent() {
        let tmp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(tmp.as_file(), &payload)?;
        tmp.persist(path)?;
    } else {
        fs::write(path, serde_json::to_vec_pretty(&payload)?)?;
    }
    Ok(())
}

fn serve_loop(
    listener: TcpListener,
    token: String,
    stop: Arc<AtomicBool>,
    tx: Sender<(McpRequest, Sender<Value>)>,
) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                handle_client(stream, &token, &tx);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(30));
            }
        }
    }
}

fn handle_client(
    mut stream: TcpStream,
    expected_token: &str,
    tx: &Sender<(McpRequest, Sender<Value>)>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let mut header_end = None;
    let mut content_len = 0usize;

    loop {
        if buf.len() >= 65536 {
            write_http(&mut stream, 413, &json!({"ok": false, "error": "请求体过大"}));
            return;
        }
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if header_end.is_none()
                    && let Some(pos) = find_subslice(&buf, b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let headers_text = String::from_utf8_lossy(&buf[..pos]);
                    for line in headers_text.lines().skip(1) {
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse::<usize>().unwrap_or(0).min(65536);
                        }
                    }
                }
                if let Some(end) = header_end
                    && buf.len() >= end + content_len
                {
                    break;
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                if header_end.is_some() {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return,
        }
    }

    let Some(body_start) = header_end else {
        write_http(&mut stream, 400, &json!({"ok": false, "error": "无效 HTTP 请求"}));
        return;
    };

    let head = String::from_utf8_lossy(&buf[..body_start - 4]);
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    if !method.eq_ignore_ascii_case("POST") || path != "/rpc" {
        write_http(&mut stream, 404, &json!({"ok": false, "error": "仅支持 POST /rpc"}));
        return;
    }

    let mut has_origin = false;
    let mut auth_ok = false;
    let expected_header = format!("Bearer {expected_token}");

    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("origin") {
                has_origin = true;
            } else if key.eq_ignore_ascii_case("authorization") && val == expected_header {
                auth_ok = true;
            }
        }
    }

    if has_origin {
        write_http(
            &mut stream,
            403,
            &json!({"ok": false, "error": "拒绝携带 Origin 的跨域请求"}),
        );
        return;
    }

    if !auth_ok {
        write_http(
            &mut stream,
            403,
            &json!({"ok": false, "error": "Token 校验失败"}),
        );
        return;
    }

    let body_end = (body_start + content_len).min(buf.len());
    let req: McpRequest = match serde_json::from_slice(&buf[body_start..body_end]) {
        Ok(v) => v,
        Err(e) => {
            write_http(
                &mut stream,
                400,
                &json!({"ok": false, "error": format!("JSON 解析失败: {e}")}),
            );
            return;
        }
    };

    let (resp_tx, resp_rx) = unbounded::<Value>();
    if tx.send((req, resp_tx)).is_err() {
        write_http(
            &mut stream,
            503,
            &json!({"ok": false, "error": "Rotor 主界面已关闭"}),
        );
        return;
    }

    match resp_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(val) => write_http(&mut stream, 200, &val),
        Err(_) => write_http(
            &mut stream,
            504,
            &json!({"ok": false, "error": "Rotor 主界面响应超时"}),
        ),
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn write_http(stream: &mut TcpStream, status: u16, body: &Value) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Error",
    };
    let json_bytes = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        json_bytes.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(&json_bytes);
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_post(port: u16, extra_headers: &str, body: &str) -> (u16, String) {
        let mut s = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        let req = format!(
            "POST /rpc HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{extra_headers}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        let code = resp
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .unwrap_or(0);
        (code, resp)
    }

    #[test]
    fn mcp_security_and_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let runtime_path = dir.path().join("mcp_runtime.json");
        let mut srv = McpServer::start(runtime_path.clone()).unwrap();
        assert!(runtime_path.exists());

        let port = srv.port();
        let token = srv.token().to_string();

        // 1. Missing Authorization -> 403
        let (code, _) = raw_post(port, "", r#"{"method":"get_status"}"#);
        assert_eq!(code, 403);

        // 2. Origin header present even with valid token -> 403
        let (code, _) = raw_post(
            port,
            &format!("Authorization: Bearer {token}\r\nOrigin: http://evil.com\r\n"),
            r#"{"method":"get_status"}"#,
        );
        assert_eq!(code, 403);

        // 3. Valid Bearer token roundtrip -> 200
        let h = thread::spawn(move || {
            raw_post(
                port,
                &format!("Authorization: Bearer {token}\r\n"),
                r#"{"method":"ping","params":{"x":1}}"#,
            )
        });

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let mut handled = false;
        while std::time::Instant::now() < deadline {
            if let Some((req, reply)) = srv.try_recv() {
                assert_eq!(req.method, "ping");
                assert_eq!(req.params["x"], 1);
                reply.send(json!({"ok": true, "pong": 1})).unwrap();
                handled = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(handled);
        let (code, body) = h.join().unwrap();
        assert_eq!(code, 200);
        assert!(body.contains("\"pong\":1"));

        // 4. Stop removes runtime file
        srv.stop();
        assert!(!runtime_path.exists());
    }
}
