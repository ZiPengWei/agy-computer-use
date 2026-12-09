//! Pure-Rust zero-dependency loopback Chrome DevTools Protocol (CDP) bridge.
//!
//! Security boundaries:
//! - Loopback-only (`127.0.0.1`, `::1`, `localhost`, `ws://` / `http://`): remote hosts rejected.
//! - Attaching to an existing personal browser profile via `DevToolsActivePort` requires explicit
//!   consent (`grant_existing_profile=true`, explicit `port`/`ws_url`, or `COMPUTER_USE_ALLOW_CDP=1`).
//! - Unique-or-refuse window binding: when multiple pages match ambiguously, refuses with
//!   `[REFUSAL:cdp_not_bound]` and lists candidate pages instead of mutating the wrong tab.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::refusal::{refusal_err, RefusalCode};
use crate::types::WindowInfo;

const MAX_WS_FRAME_BYTES: usize = 32 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

const ALLOWED_CDP_METHODS: &[&str] = &[
    "Accessibility.getFullAXTree",
    "Browser.getVersion",
    "Browser.getWindowBounds",
    "Browser.getWindowForTarget",
    "DOM.describeNode",
    "DOM.focus",
    "DOM.getBoxModel",
    "DOM.getDocument",
    "DOM.querySelector",
    "DOM.resolveNode",
    "DOM.scrollIntoViewIfNeeded",
    "Input.dispatchKeyEvent",
    "Input.dispatchMouseEvent",
    "Input.insertText",
    "Page.captureScreenshot",
    "Page.enable",
    "Page.navigate",
    "Runtime.callFunctionOn",
    "Runtime.evaluate",
    "Target.getTargets",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpTargetInfo {
    pub id: String,
    #[serde(rename = "type", default)]
    pub target_type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(rename = "webSocketDebuggerUrl", default)]
    pub ws_url: String,
}

#[derive(Debug, Clone, Default)]
pub struct BrowserActionRequest<'a> {
    pub action: &'a str,
    pub window: Option<&'a WindowInfo>,
    pub same_pid_window_count: usize,
    pub port: Option<u16>,
    pub ws_url: Option<&'a str>,
    pub grant_existing_profile: bool,
    pub url_contains: Option<&'a str>,
    pub title_contains: Option<&'a str>,
    pub url: Option<&'a str>,
    pub selector: Option<&'a str>,
    pub text: Option<&'a str>,
    pub value: Option<&'a str>,
    pub expression: Option<&'a str>,
    pub allow_eval: bool,
    pub max_elements: usize,
}

// ---------------------------------------------------------------------------
// Strict loopback validation
// ---------------------------------------------------------------------------

pub fn validate_loopback_host(host: &str) -> Result<(), String> {
    match host.trim().to_ascii_lowercase().as_str() {
        "127.0.0.1" | "::1" | "[::1]" | "localhost" => Ok(()),
        other => Err(refusal_err(
            RefusalCode::CdpNotBound,
            format!("CDP endpoint host \"{other}\" is not a literal loopback address"),
            "Only local 127.0.0.1 / ::1 / localhost DevTools endpoints are allowed",
        )),
    }
}

pub fn validate_loopback_ws_url(url: &str) -> Result<(String, u16, String), String> {
    let trimmed = url.trim();
    let rest = trimmed.strip_prefix("ws://").ok_or_else(|| {
        refusal_err(
            RefusalCode::CdpNotBound,
            format!("CDP WebSocket URL must use plain loopback ws:// scheme: {trimmed}"),
            "Provide a local ws://127.0.0.1:<port>/devtools/... URL",
        )
    })?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port_str) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let close = after_bracket.find(']').ok_or_else(|| {
            refusal_err(
                RefusalCode::CdpNotBound,
                format!("Malformed IPv6 host in ws URL: {trimmed}"),
                "Use ws://[::1]:<port>/...",
            )
        })?;
        let h = &after_bracket[..close];
        let tail = &after_bracket[close + 1..];
        let p = tail.strip_prefix(':').ok_or_else(|| {
            refusal_err(
                RefusalCode::CdpNotBound,
                format!("Missing port in CDP ws URL: {trimmed}"),
                "Specify an explicit loopback port",
            )
        })?;
        (h, p)
    } else {
        authority.rsplit_once(':').ok_or_else(|| {
            refusal_err(
                RefusalCode::CdpNotBound,
                format!("Missing port in CDP ws URL: {trimmed}"),
                "Specify ws://127.0.0.1:<port>/...",
            )
        })?
    };

    validate_loopback_host(host)?;
    let port = port_str.parse::<u16>().map_err(|_| {
        refusal_err(
            RefusalCode::CdpNotBound,
            format!("Invalid port \"{port_str}\" in CDP ws URL"),
            "Use a valid TCP port 1..65535",
        )
    })?;
    if port == 0 {
        return Err(refusal_err(
            RefusalCode::CdpNotBound,
            "CDP port cannot be 0",
            "Specify a valid local debugging port",
        ));
    }
    Ok((host.to_string(), port, path.to_string()))
}

fn cdp_env_allowed() -> bool {
    std::env::var("COMPUTER_USE_ALLOW_CDP")
        .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Pure-Rust SHA-1 (RFC 3174) for RFC 6455 Sec-WebSocket-Accept handshake
// ---------------------------------------------------------------------------

pub fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x67452301;
    let mut h1: u32 = 0xEFCDAB89;
    let mut h2: u32 = 0x98BADCFE;
    let mut h3: u32 = 0x10325476;
    let mut h4: u32 = 0xC3D2E1F0;

    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

pub fn compute_ws_accept(sec_ws_key: &str) -> String {
    let mut input = String::with_capacity(sec_ws_key.len() + WS_GUID.len());
    input.push_str(sec_ws_key.trim());
    input.push_str(WS_GUID);
    B64.encode(sha1_digest(input.as_bytes()))
}

// ---------------------------------------------------------------------------
// Minimal Loopback HTTP + RFC 6455 WebSocket Client over TcpStream
// ---------------------------------------------------------------------------

fn connect_loopback(host: &str, port: u16) -> Result<TcpStream, String> {
    validate_loopback_host(host)?;
    let connect_host = if host == "::1" || host == "[::1]" {
        "::1"
    } else {
        "127.0.0.1"
    };
    let addr: SocketAddr = (connect_host, port)
        .to_socket_addrs()
        .map_err(|e| format!("Resolve loopback {connect_host}:{port} failed: {e}"))?
        .next()
        .ok_or_else(|| format!("No loopback socket address for {connect_host}:{port}"))?;
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
        .map_err(|e| format!("Failed to connect to local CDP {connect_host}:{port}: {e}"))?;
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

fn http_get_loopback(port: u16, path: &str) -> Result<String, String> {
    let mut stream = connect_loopback("127.0.0.1", port)?;
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("CDP HTTP write failed: {e}"))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("CDP HTTP read failed: {e}"))?;
    let txt = String::from_utf8_lossy(&raw);
    let (head, body) = txt
        .split_once("\r\n\r\n")
        .ok_or_else(|| "Malformed HTTP response from CDP endpoint".to_string())?;
    let status_line = head.lines().next().unwrap_or("");
    if !status_line.contains(" 200 ") {
        return Err(format!("CDP HTTP {path} returned: {status_line}"));
    }
    if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        Ok(decode_chunked_body(body))
    } else {
        Ok(body.to_string())
    }
}

fn decode_chunked_body(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some((size_hex, after)) = rest.split_once("\r\n") {
        let Ok(n) = usize::from_str_radix(size_hex.trim(), 16) else {
            break;
        };
        if n == 0 || after.len() < n {
            break;
        }
        out.push_str(&after[..n]);
        rest = after[n..].strip_prefix("\r\n").unwrap_or(&after[n..]);
    }
    out
}

pub fn encode_ws_client_frame(opcode: u8, payload: &[u8], mask_key: [u8; 4]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x80 | (opcode & 0x0F)); // FIN=1
    let len = payload.len();
    if len <= 125 {
        frame.push(0x80 | (len as u8));
    } else if len <= 65535 {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    frame.extend_from_slice(&mask_key);
    for (i, &b) in payload.iter().enumerate() {
        frame.push(b ^ mask_key[i % 4]);
    }
    frame
}

pub fn decode_ws_frame<R: Read>(reader: &mut R) -> Result<(bool, u8, Vec<u8>), String> {
    let mut hdr = [0u8; 2];
    reader
        .read_exact(&mut hdr)
        .map_err(|e| format!("WebSocket header read failed: {e}"))?;
    let fin = (hdr[0] & 0x80) != 0;
    let opcode = hdr[0] & 0x0F;
    let masked = (hdr[1] & 0x80) != 0;
    let len7 = (hdr[1] & 0x7F) as u64;
    let payload_len: usize = if len7 <= 125 {
        len7 as usize
    } else if len7 == 126 {
        let mut ext = [0u8; 2];
        reader
            .read_exact(&mut ext)
            .map_err(|e| format!("WebSocket len16 read failed: {e}"))?;
        u16::from_be_bytes(ext) as usize
    } else {
        let mut ext = [0u8; 8];
        reader
            .read_exact(&mut ext)
            .map_err(|e| format!("WebSocket len64 read failed: {e}"))?;
        let n = u64::from_be_bytes(ext);
        if n > MAX_WS_FRAME_BYTES as u64 {
            return Err(format!("WebSocket frame exceeds {MAX_WS_FRAME_BYTES} byte cap"));
        }
        n as usize
    };
    if payload_len > MAX_WS_FRAME_BYTES {
        return Err(format!("WebSocket frame exceeds {MAX_WS_FRAME_BYTES} byte cap"));
    }
    let mask = if masked {
        let mut m = [0u8; 4];
        reader
            .read_exact(&mut m)
            .map_err(|e| format!("WebSocket mask read failed: {e}"))?;
        Some(m)
    } else {
        None
    };
    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        reader
            .read_exact(&mut payload)
            .map_err(|e| format!("WebSocket payload read failed: {e}"))?;
    }
    if let Some(m) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i % 4];
        }
    }
    Ok((fin, opcode, payload))
}

struct LoopbackWs {
    stream: TcpStream,
    next_id: u64,
}

impl LoopbackWs {
    fn connect(ws_url: &str) -> Result<Self, String> {
        let (host, port, path) = validate_loopback_ws_url(ws_url)?;
        let mut stream = connect_loopback(&host, port)?;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(1);
        let key_bytes = nanos.to_le_bytes();
        let ws_key = B64.encode(key_bytes);
        let expected_accept = compute_ws_accept(&ws_key);

        let handshake = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {host}:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(handshake.as_bytes())
            .map_err(|e| format!("CDP WebSocket handshake write failed: {e}"))?;

        let mut resp_bytes = Vec::with_capacity(512);
        let mut buf = [0u8; 1];
        while resp_bytes.len() < 8192 {
            stream
                .read_exact(&mut buf)
                .map_err(|e| format!("CDP WebSocket handshake read failed: {e}"))?;
            resp_bytes.push(buf[0]);
            if resp_bytes.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let resp_str = String::from_utf8_lossy(&resp_bytes);
        let first_line = resp_str.lines().next().unwrap_or("");
        if !first_line.contains(" 101 ") {
            return Err(format!("CDP WebSocket upgrade rejected: {first_line}"));
        }
        let accept_ok = resp_str.lines().any(|ln| {
            if let Some((k, v)) = ln.split_once(':') {
                k.trim().eq_ignore_ascii_case("sec-websocket-accept")
                    && v.trim() == expected_accept
            } else {
                false
            }
        });
        if !accept_ok {
            return Err("CDP WebSocket Sec-WebSocket-Accept verification failed".into());
        }

        Ok(Self { stream, next_id: 1 })
    }

    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let mask_seed = (self.next_id as u32).wrapping_mul(0x9E37_79B9) ^ 0xA5A5_5A5A;
        let frame = encode_ws_client_frame(0x1, text.as_bytes(), mask_seed.to_be_bytes());
        self.stream
            .write_all(&frame)
            .map_err(|e| format!("CDP WebSocket send failed: {e}"))
    }

    fn recv_text(&mut self) -> Result<String, String> {
        let mut msg = Vec::new();
        loop {
            let (fin, opcode, payload) = decode_ws_frame(&mut self.stream)?;
            match opcode {
                0x8 => return Err("CDP WebSocket closed by browser".into()),
                0x9 => {
                    // Ping -> reply with Pong
                    let pong = encode_ws_client_frame(0xA, &payload, [0x12, 0x34, 0x56, 0x78]);
                    let _ = self.stream.write_all(&pong);
                }
                0xA => {} // Pong ignored
                0x1 | 0x0 => {
                    msg.extend_from_slice(&payload);
                    if fin {
                        return String::from_utf8(msg)
                            .map_err(|e| format!("CDP frame invalid UTF-8: {e}"));
                    }
                }
                _ => {}
            }
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        if ALLOWED_CDP_METHODS.binary_search(&method).is_err() {
            return Err(refusal_err(
                RefusalCode::PolicyDenied,
                format!("CDP method \"{method}\" is outside the reviewed allowlist"),
                "Only safe semantic browser inspection and interaction CDP methods are permitted",
            ));
        }
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({
            "id": id,
            "method": method,
            "params": params
        });
        self.send_text(&req.to_string())?;

        for _ in 0..128 {
            let txt = self.recv_text()?;
            let val: Value = serde_json::from_str(&txt)
                .map_err(|e| format!("Invalid JSON from CDP: {e}"))?;
            if val.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(err) = val.get("error") {
                    return Err(format!("CDP {method} error: {err}"));
                }
                return Ok(val.get("result").cloned().unwrap_or_else(|| json!({})));
            }
        }
        Err(format!("Timed out waiting for CDP response to {method}"))
    }
}

// ---------------------------------------------------------------------------
// Port discovery & Unique-or-Refuse Window-to-CDP Target Binding
// ---------------------------------------------------------------------------

fn discover_pid_debug_port(pid: u32) -> Option<u16> {
    if pid == 0 {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/bin/ps")
            .args(["-p", &pid.to_string(), "-o", "command="])
            .output()
            .ok()?;
        let cmdline = String::from_utf8_lossy(&out.stdout);
        return extract_debug_port_from_cmdline(&cmdline);
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let script = format!(
            "(Get-CimInstance Win32_Process -Filter \"ProcessId={pid}\").CommandLine"
        );
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .creation_flags(crate::windows::CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let cmdline = String::from_utf8_lossy(&out.stdout);
        return extract_debug_port_from_cmdline(&cmdline);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

pub fn extract_debug_port_from_cmdline(cmdline: &str) -> Option<u16> {
    for tok in cmdline.split_whitespace() {
        if let Some(rest) = tok.strip_prefix("--remote-debugging-port=") {
            if let Ok(p) = rest.trim_matches('"').parse::<u16>() {
                if p > 0 {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn discover_devtools_active_ports(owner_hint: Option<&str>) -> Vec<u16> {
    let mut dirs: Vec<(PathBuf, &str)> = Vec::new();
    #[cfg(target_os = "macos")]
    if let Ok(home) = std::env::var("HOME") {
        let base = PathBuf::from(home).join("Library/Application Support");
        dirs.push((base.join("Google/Chrome"), "chrome"));
        dirs.push((base.join("Google/Chrome Beta"), "chrome"));
        dirs.push((base.join("Microsoft Edge"), "edge"));
        dirs.push((base.join("BraveSoftware/Brave-Browser"), "brave"));
        dirs.push((base.join("Arc/User Data"), "arc"));
        dirs.push((base.join("Chromium"), "chromium"));
    }
    #[cfg(target_os = "windows")]
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let base = PathBuf::from(local);
        dirs.push((base.join(r"Google\Chrome\User Data"), "chrome"));
        dirs.push((base.join(r"Microsoft\Edge\User Data"), "edge"));
        dirs.push((base.join(r"BraveSoftware\Brave-Browser\User Data"), "brave"));
        dirs.push((base.join(r"Chromium\User Data"), "chromium"));
    }

    let hint_lc = owner_hint.unwrap_or("").to_lowercase();
    if !hint_lc.is_empty() {
        dirs.sort_by_key(|(_, tag)| if hint_lc.contains(tag) { 0 } else { 1 });
    }

    let mut ports = Vec::new();
    for (dir, _) in dirs {
        let p = dir.join("DevToolsActivePort");
        if let Ok(txt) = fs::read_to_string(&p) {
            if let Some(first) = txt.lines().next() {
                if let Ok(port) = first.trim().parse::<u16>() {
                    if port > 0 && !ports.contains(&port) {
                        ports.push(port);
                    }
                }
            }
        }
    }
    ports
}

pub fn list_cdp_targets(port: u16) -> Result<Vec<CdpTargetInfo>, String> {
    let body = http_get_loopback(port, "/json/list")?;
    let all: Vec<CdpTargetInfo> =
        serde_json::from_str(&body).map_err(|e| format!("Parse CDP /json/list failed: {e}"))?;
    Ok(all
        .into_iter()
        .filter(|t| {
            matches!(t.target_type.as_str(), "page" | "app" | "webview")
                && !t.ws_url.is_empty()
                && !t.url.starts_with("devtools://")
        })
        .collect())
}

/// Unique-or-refuse matching between a native OS window and local CDP targets.
pub fn select_bound_target(
    targets: &[CdpTargetInfo],
    window: Option<&WindowInfo>,
    same_pid_window_count: usize,
    url_contains: Option<&str>,
    title_contains: Option<&str>,
) -> Result<CdpTargetInfo, String> {
    if targets.is_empty() {
        return Err(refusal_err(
            RefusalCode::CdpNotBound,
            "No inspectable CDP page targets found on the local DevTools port",
            "Open a page tab or check that the browser/Electron app has remote debugging enabled",
        ));
    }

    let url_q = url_contains.map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty());
    let title_q = title_contains.map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty());

    let mut filtered: Vec<CdpTargetInfo> = targets
        .iter()
        .filter(|t| {
            let u_ok = url_q
                .as_ref()
                .map(|q| t.url.to_lowercase().contains(q))
                .unwrap_or(true);
            let t_ok = title_q
                .as_ref()
                .map(|q| t.title.to_lowercase().contains(q))
                .unwrap_or(true);
            u_ok && t_ok
        })
        .cloned()
        .collect();

    if filtered.len() == 1 {
        return Ok(filtered.remove(0));
    }
    if filtered.is_empty() {
        return Err(refusal_err(
            RefusalCode::CdpNotBound,
            format!(
                "No CDP page matched filters (url_contains={url_contains:?}, title_contains={title_contains:?})"
            ),
            "Call desktop_browser(action='targets') to list available pages",
        ));
    }

    // Try matching native window title (e.g. "GitHub - Google Chrome" starts with page title "GitHub").
    if let Some(win) = window {
        let wt = win.title.trim().to_lowercase();
        if !wt.is_empty() {
            let title_matches: Vec<CdpTargetInfo> = filtered
                .iter()
                .filter(|t| {
                    let pt = t.title.trim().to_lowercase();
                    !pt.is_empty() && (wt == pt || wt.starts_with(&pt) || pt.starts_with(&wt))
                })
                .cloned()
                .collect();
            if title_matches.len() == 1 {
                return Ok(title_matches[0].clone());
            }
        }
        // Single native window + single non-blank target -> safe unambiguous fallback.
        if same_pid_window_count <= 1 {
            let non_blank: Vec<CdpTargetInfo> = filtered
                .iter()
                .filter(|t| !t.url.starts_with("about:") && !t.url.starts_with("chrome://newtab"))
                .cloned()
                .collect();
            if non_blank.len() == 1 {
                return Ok(non_blank[0].clone());
            }
        }
    }

    let candidates: Vec<String> = filtered
        .iter()
        .take(6)
        .map(|t| format!("\"{}\" ({})", t.title, t.url))
        .collect();
    Err(refusal_err(
        RefusalCode::CdpNotBound,
        format!(
            "Ambiguous CDP target binding ({} candidate pages for {} native windows): {}",
            filtered.len(),
            same_pid_window_count.max(1),
            candidates.join(" | ")
        ),
        "Pass url_contains or title_contains to bind a single exact tab before mutating",
    ))
}

fn resolve_port_or_ws(req: &BrowserActionRequest<'_>) -> Result<(Option<u16>, Option<String>), String> {
    if let Some(ws) = req.ws_url.map(str::trim).filter(|s| !s.is_empty()) {
        validate_loopback_ws_url(ws)?;
        return Ok((None, Some(ws.to_string())));
    }
    if let Some(p) = req.port {
        return Ok((Some(p), None));
    }

    // Check explicit --remote-debugging-port on the resolved native app PID first.
    if let Some(win) = req.window {
        if let Some(p) = discover_pid_debug_port(win.pid) {
            return Ok((Some(p), None));
        }
    }

    // Attaching to an existing personal profile's DevToolsActivePort requires explicit opt-in.
    if !req.grant_existing_profile && !cdp_env_allowed() {
        return Err(refusal_err(
            RefusalCode::CdpNotBound,
            "No explicit CDP port provided and attaching to an existing browser profile requires explicit opt-in",
            "Pass port=9222, grant_existing_profile=true, or set COMPUTER_USE_ALLOW_CDP=1",
        ));
    }

    let owner_hint = req.window.map(|w| w.owner.as_str());
    for p in discover_devtools_active_ports(owner_hint) {
        if http_get_loopback(p, "/json/version").is_ok() {
            return Ok((Some(p), None));
        }
    }
    // Check default local port 9222 when opted in.
    if http_get_loopback(9222, "/json/version").is_ok() {
        return Ok((Some(9222), None));
    }

    Err(refusal_err(
        RefusalCode::CdpNotBound,
        "No local Chromium/Electron DevTools debugging port discovered on 127.0.0.1",
        "Start browser/Electron with --remote-debugging-port=9222 or pass explicit port/ws_url",
    ))
}

/// Execute a semantic browser action over loopback CDP.
pub fn execute_browser_action(req: &BrowserActionRequest<'_>) -> Result<Value, String> {
    let act = req.action.trim().to_lowercase();
    let (port_opt, ws_opt) = resolve_port_or_ws(req)?;

    if act == "targets" || act == "status" {
        if let Some(ws) = ws_opt {
            return Ok(json!({
                "ok": true,
                "ws_url": ws,
                "targets": []
            }));
        }
        let port = port_opt.unwrap();
        let targets = list_cdp_targets(port)?;
        let bound = select_bound_target(
            &targets,
            req.window,
            req.same_pid_window_count,
            req.url_contains,
            req.title_contains,
        )
        .ok();
        return Ok(json!({
            "ok": true,
            "port": port,
            "count": targets.len(),
            "bound_target": bound,
            "targets": targets
        }));
    }

    let (ws_url, bound_meta) = if let Some(ws) = ws_opt {
        (ws, None)
    } else {
        let port = port_opt.unwrap();
        let targets = list_cdp_targets(port)?;
        let chosen = select_bound_target(
            &targets,
            req.window,
            req.same_pid_window_count,
            req.url_contains,
            req.title_contains,
        )?;
        let u = chosen.ws_url.clone();
        (u, Some(chosen))
    };

    let mut ws = LoopbackWs::connect(&ws_url)?;

    match act.as_str() {
        "navigate" => {
            let target_url = req
                .url
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("desktop_browser action='navigate' requires 'url'")?;
            let _ = ws.call("Page.enable", json!({}));
            let res = ws.call("Page.navigate", json!({ "url": target_url }))?;
            Ok(json!({
                "ok": true,
                "action": "navigate",
                "url": target_url,
                "target": bound_meta,
                "result": res
            }))
        }
        "inspect" => {
            let max_el = req.max_elements.clamp(1, 200);
            let js = format!(
                r#"(() => {{
  const sel = 'a,button,input,textarea,select,[role="button"],[role="link"],[role="tab"],[role="menuitem"],[role="checkbox"],[contenteditable="true"]';
  const nodes = Array.from(document.querySelectorAll(sel));
  const out = [];
  for (const el of nodes) {{
    if (out.length >= {max_el}) break;
    const r = el.getBoundingClientRect();
    if (r.width < 4 || r.height < 4) continue;
    const st = window.getComputedStyle(el);
    if (st.visibility === 'hidden' || st.display === 'none' || st.opacity === '0') continue;
    const label = (el.getAttribute('aria-label') || el.innerText || el.getAttribute('placeholder') || el.getAttribute('title') || el.getAttribute('name') || '').replace(/\s+/g, ' ').trim().slice(0, 100);
    const val = (typeof el.value === 'string' ? el.value : '').slice(0, 100);
    let css = el.tagName.toLowerCase();
    if (el.id) css += '#' + CSS.escape(el.id);
    else if (el.getAttribute('name')) css += '[name="' + el.getAttribute('name').replace(/"/g, '\\"') + '"]';
    else if (el.getAttribute('data-testid')) css += '[data-testid="' + el.getAttribute('data-testid').replace(/"/g, '\\"') + '"]';
    out.push({{
      index: out.length + 1,
      tag: el.tagName.toLowerCase(),
      role: el.getAttribute('role') || el.tagName.toLowerCase(),
      label,
      value: val,
      selector: css,
      rect: {{ x: Math.round(r.x), y: Math.round(r.y), width: Math.round(r.width), height: Math.round(r.height) }}
    }});
  }}
  return JSON.stringify({{ title: document.title, url: location.href, count: out.length, elements: out }});
}})()"#
            );
            let res = ws.call(
                "Runtime.evaluate",
                json!({ "expression": js, "returnByValue": true }),
            )?;
            let raw_str = res
                .pointer("/result/value")
                .and_then(Value::as_str)
                .unwrap_or("{}");
            let parsed: Value = serde_json::from_str(raw_str).unwrap_or_else(|_| json!({}));
            Ok(json!({
                "ok": true,
                "action": "inspect",
                "target": bound_meta,
                "page": parsed
            }))
        }
        "click" => {
            let sel_json = serde_json::to_string(&req.selector.unwrap_or("")).unwrap_or_else(|_| "\"\"".into());
            let txt_json = serde_json::to_string(&req.text.unwrap_or("")).unwrap_or_else(|_| "\"\"".into());
            if req.selector.unwrap_or("").trim().is_empty() && req.text.unwrap_or("").trim().is_empty() {
                return Err("desktop_browser action='click' requires 'selector' or 'text'".into());
            }
            let js = format!(
                r#"(() => {{
  const sel = {sel_json};
  const q = {txt_json}.trim().toLowerCase();
  let el = sel ? document.querySelector(sel) : null;
  if (!el && q) {{
    const pool = Array.from(document.querySelectorAll('button,a,[role="button"],[role="tab"],[role="menuitem"],input[type="submit"],input[type="button"],label,span,div'));
    el = pool.find(n => {{
      const r = n.getBoundingClientRect();
      if (r.width < 4 || r.height < 4) return false;
      const t = (n.getAttribute('aria-label') || n.innerText || n.value || '').replace(/\s+/g, ' ').trim().toLowerCase();
      return t === q || (t.length <= 80 && t.includes(q));
    }}) || null;
  }}
  if (!el) return JSON.stringify({{ ok: false, error: 'Element not found' }});
  el.scrollIntoView({{ block: 'center', inline: 'center' }});
  const r = el.getBoundingClientRect();
  el.focus && el.focus();
  el.click();
  return JSON.stringify({{
    ok: true,
    tag: el.tagName.toLowerCase(),
    label: (el.getAttribute('aria-label') || el.innerText || el.value || '').replace(/\s+/g, ' ').trim().slice(0, 80),
    center: {{ x: Math.round(r.x + r.width / 2), y: Math.round(r.y + r.height / 2) }}
  }});
}})()"#
            );
            let res = ws.call(
                "Runtime.evaluate",
                json!({ "expression": js, "returnByValue": true }),
            )?;
            let raw_str = res
                .pointer("/result/value")
                .and_then(Value::as_str)
                .unwrap_or("{}");
            let parsed: Value = serde_json::from_str(raw_str).unwrap_or_else(|_| json!({}));
            if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
                return Err(refusal_err(
                    RefusalCode::TargetNotFound,
                    format!(
                        "CDP click target not found (selector={:?}, text={:?})",
                        req.selector, req.text
                    ),
                    "Call desktop_browser(action='inspect') to check live DOM selectors and labels",
                ));
            }
            Ok(json!({
                "ok": true,
                "action": "click",
                "target": bound_meta,
                "clicked": parsed
            }))
        }
        "set_value" | "fill" => {
            let val = req
                .value
                .ok_or("desktop_browser action='set_value' requires 'value'")?;
            if req.selector.unwrap_or("").trim().is_empty() && req.text.unwrap_or("").trim().is_empty() {
                return Err("desktop_browser action='set_value' requires 'selector' or 'text'".into());
            }
            let sel_json = serde_json::to_string(&req.selector.unwrap_or("")).unwrap_or_else(|_| "\"\"".into());
            let txt_json = serde_json::to_string(&req.text.unwrap_or("")).unwrap_or_else(|_| "\"\"".into());
            let val_json = serde_json::to_string(val).unwrap_or_else(|_| "\"\"".into());
            let js = format!(
                r#"(() => {{
  const sel = {sel_json};
  const q = {txt_json}.trim().toLowerCase();
  const nextVal = {val_json};
  let el = sel ? document.querySelector(sel) : null;
  if (!el && q) {{
    const inputs = Array.from(document.querySelectorAll('input,textarea,select,[contenteditable="true"]'));
    el = inputs.find(n => {{
      const meta = [n.getAttribute('aria-label'), n.getAttribute('placeholder'), n.getAttribute('name'), n.id].filter(Boolean).join(' ').toLowerCase();
      return meta.includes(q);
    }}) || null;
  }}
  if (!el) return JSON.stringify({{ ok: false, error: 'Input element not found' }});
  el.scrollIntoView({{ block: 'center', inline: 'center' }});
  el.focus();
  if (el.isContentEditable) {{
    el.textContent = nextVal;
  }} else {{
    const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    const desc = Object.getOwnPropertyDescriptor(proto, 'value');
    if (desc && desc.set) desc.set.call(el, nextVal);
    else el.value = nextVal;
  }}
  el.dispatchEvent(new Event('input', {{ bubbles: true }}));
  el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  const readback = el.isContentEditable ? (el.textContent || '') : (el.value || '');
  return JSON.stringify({{ ok: true, readback, verified: readback === nextVal }});
}})()"#
            );
            let res = ws.call(
                "Runtime.evaluate",
                json!({ "expression": js, "returnByValue": true }),
            )?;
            let raw_str = res
                .pointer("/result/value")
                .and_then(Value::as_str)
                .unwrap_or("{}");
            let parsed: Value = serde_json::from_str(raw_str).unwrap_or_else(|_| json!({}));
            if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
                return Err(refusal_err(
                    RefusalCode::TargetNotFound,
                    format!(
                        "CDP input target not found (selector={:?}, text={:?})",
                        req.selector, req.text
                    ),
                    "Call desktop_browser(action='inspect') to find the exact input selector",
                ));
            }
            Ok(json!({
                "ok": true,
                "action": "set_value",
                "target": bound_meta,
                "result": parsed
            }))
        }
        "eval" => {
            if !req.allow_eval {
                return Err(refusal_err(
                    RefusalCode::PolicyDenied,
                    "desktop_browser action='eval' requires explicit allow_eval=true",
                    "Prefer structured actions ('inspect', 'click', 'set_value', 'navigate') or pass allow_eval=true",
                ));
            }
            let expr = req
                .expression
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("desktop_browser action='eval' requires 'expression'")?;
            let res = ws.call(
                "Runtime.evaluate",
                json!({ "expression": expr, "returnByValue": true, "awaitPromise": true }),
            )?;
            Ok(json!({
                "ok": true,
                "action": "eval",
                "target": bound_meta,
                "result": res
            }))
        }
        other => Err(format!(
            "Unsupported desktop_browser action: {other} (expected targets, inspect, navigate, click, set_value, eval)"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Bounds;
    use std::io::Cursor;

    #[test]
    fn loopback_validation_allows_local_and_blocks_remote() {
        assert!(validate_loopback_ws_url("ws://127.0.0.1:9222/devtools/page/1").is_ok());
        assert!(validate_loopback_ws_url("ws://localhost:9222/devtools/browser/abc").is_ok());
        assert!(validate_loopback_ws_url("ws://[::1]:9222/devtools/page/2").is_ok());

        // Remote IP, hostname, or wss must be refused
        assert!(validate_loopback_ws_url("wss://127.0.0.1:9222/devtools/page/1").is_err());
        assert!(validate_loopback_ws_url("ws://192.168.1.10:9222/devtools/page/1").is_err());
        assert!(validate_loopback_ws_url("ws://example.com:9222/devtools/page/1").is_err());
    }

    #[test]
    fn rfc6455_sha1_accept_and_frame_roundtrip() {
        // RFC 6455 Section 1.3 canonical test vector
        let accept = compute_ws_accept("dGhlIHNhbXBsZSBub25jZQ==");
        assert_eq!(accept, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");

        // Small frame (<126 bytes)
        let encoded = encode_ws_client_frame(0x1, b"hello cdp", [0x11, 0x22, 0x33, 0x44]);
        let mut cursor = Cursor::new(encoded);
        let (fin, op, payload) = decode_ws_frame(&mut cursor).unwrap();
        assert!(fin);
        assert_eq!(op, 0x1);
        assert_eq!(payload, b"hello cdp");

        // Medium frame (126..65535 bytes)
        let big = vec![b'A'; 4096];
        let enc_big = encode_ws_client_frame(0x1, &big, [0xAA, 0xBB, 0xCC, 0xDD]);
        let mut cursor2 = Cursor::new(enc_big);
        let (fin2, op2, pay2) = decode_ws_frame(&mut cursor2).unwrap();
        assert!(fin2);
        assert_eq!(op2, 0x1);
        assert_eq!(pay2, big);
    }

    #[test]
    fn unique_or_refuse_window_binding_rejects_ambiguous_multi_window_targets() {
        let targets = vec![
            CdpTargetInfo {
                id: "1".into(),
                target_type: "page".into(),
                title: "Docs".into(),
                url: "https://example.com/docs".into(),
                ws_url: "ws://127.0.0.1:9222/devtools/page/1".into(),
            },
            CdpTargetInfo {
                id: "2".into(),
                target_type: "page".into(),
                title: "Settings".into(),
                url: "https://example.com/settings".into(),
                ws_url: "ws://127.0.0.1:9222/devtools/page/2".into(),
            },
        ];
        let win = WindowInfo {
            window_id: 1,
            owner: "Google Chrome".into(),
            pid: 99,
            title: "Other Window".into(),
            layer: 0,
            bounds: Bounds::default(),
            z_index: 0,
            occluded: false,
        };
        let err = select_bound_target(&targets, Some(&win), 2, None, None).unwrap_err();
        assert!(err.contains("[REFUSAL:cdp_not_bound]"), "got: {err}");

        // Exact title match resolves unambiguously
        let mut win_docs = win.clone();
        win_docs.title = "Docs - Google Chrome".into();
        let chosen = select_bound_target(&targets, Some(&win_docs), 2, None, None).unwrap();
        assert_eq!(chosen.id, "1");

        // Explicit url_contains resolves unambiguously
        let chosen2 = select_bound_target(&targets, Some(&win), 2, Some("/settings"), None).unwrap();
        assert_eq!(chosen2.id, "2");
    }
}
