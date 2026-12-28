//! QR-code file share: a short-lived, token-gated HTTP server on the
//! LAN so a phone can download selected files by scanning a QR code
//! (the frontend renders the QR from [`QrShareInfo::url`]).
//!
//! Security model: the URL carries a 128-bit OS-entropy token, the
//! share expires after 10 minutes, only the exact files validated at
//! start are served (by index — request paths never reach the
//! filesystem, so traversal is impossible), and starting a new share
//! replaces (stops) the previous one. Plain HTTP on the LAN is a
//! deliberate trade-off for phone browsers; the token + expiry are
//! the access control, so the URL must be treated like a password
//! while live.

use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// How long a share stays downloadable.
const SHARE_TTL: Duration = Duration::from_secs(10 * 60);
/// Total size cap across all files in one share.
const MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// File-count cap for one share (keeps the landing page sane).
const MAX_FILES: usize = 100;
/// Request-head cap; anything larger is not a browser we serve.
const MAX_REQUEST_HEAD_BYTES: usize = 16 * 1024;

/// What the frontend needs to render the QR code and countdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct QrShareInfo {
    /// Full token URL to encode in the QR code.
    pub url: String,
    /// Unix seconds when the share stops working.
    pub expires_at_unix_s: u64,
    /// Number of files in the share.
    pub file_count: usize,
    /// Combined size of the shared files in bytes.
    pub total_bytes: u64,
}

#[derive(Debug, Clone)]
struct SharedFile {
    path: PathBuf,
    name: String,
    size: u64,
}

#[derive(Debug)]
struct ActiveShare {
    info: QrShareInfo,
    files: Arc<Vec<SharedFile>>,
    expires_at: Instant,
    stop: Arc<AtomicBool>,
}

/// The single active QR share (if any). Owned by the desktop bridge
/// state; all commands go through here.
#[derive(Debug, Default)]
pub(crate) struct QrShareState {
    active: Mutex<Option<ActiveShare>>,
}

impl QrShareState {
    /// Validates `paths`, binds an ephemeral LAN port, and starts
    /// serving. Any previous share is stopped first (only after the
    /// new one is ready, so a failed start keeps the old share).
    ///
    /// # Errors
    /// Human-readable reason: no files, a path that is not a regular
    /// file, caps exceeded, entropy or bind failure.
    pub(crate) fn start(&self, paths: &[String]) -> Result<QrShareInfo, String> {
        let (files, total_bytes) = validate_paths(paths, MAX_TOTAL_BYTES)?;
        let token = generate_token()?;
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))
            .map_err(|err| format!("could not open a LAN port for the QR share: {err}"))?;
        let port = listener
            .local_addr()
            .map_err(|err| format!("could not read the QR share port: {err}"))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|err| format!("could not configure the QR share listener: {err}"))?;
        let ip = driftpad_net::detect_local_lan_ipv4().unwrap_or(Ipv4Addr::LOCALHOST);
        let expires_at_unix_s = now_unix_s().saturating_add(SHARE_TTL.as_secs());
        let info = QrShareInfo {
            url: format!("http://{ip}:{port}/s/{token}"),
            expires_at_unix_s,
            file_count: files.len(),
            total_bytes,
        };
        let share = ActiveShare {
            info: info.clone(),
            files: Arc::new(files),
            expires_at: Instant::now() + SHARE_TTL,
            stop: Arc::new(AtomicBool::new(false)),
        };
        let files = Arc::clone(&share.files);
        let stop = Arc::clone(&share.stop);
        let expires_at = share.expires_at;
        // Swap in the new share, then stop the replaced one.
        let replaced = {
            let mut guard = self
                .active
                .lock()
                .map_err(|_| "QR share state is unavailable".to_owned())?;
            guard.replace(share)
        };
        if let Some(old) = replaced {
            old.stop.store(true, Ordering::Release);
        }
        std::thread::Builder::new()
            .name("driftpad-qr-share".to_owned())
            .spawn(move || accept_loop(listener, token, files, expires_at, stop))
            .map_err(|err| format!("could not start the QR share server: {err}"))?;
        Ok(info)
    }

    /// Stops the active share, if any. Returns whether one was live
    /// (an expired share counts as not live and is cleaned up).
    pub(crate) fn stop(&self) -> bool {
        let Ok(mut guard) = self.active.lock() else {
            return false;
        };
        match guard.take() {
            Some(share) => {
                share.stop.store(true, Ordering::Release);
                Instant::now() < share.expires_at
            }
            None => false,
        }
    }

    /// The live share's info, or `None` when none is running (an
    /// expired share is cleaned up and reported as `None`).
    pub(crate) fn status(&self) -> Option<QrShareInfo> {
        let mut guard = self.active.lock().ok()?;
        if guard
            .as_ref()
            .is_some_and(|share| Instant::now() >= share.expires_at)
        {
            if let Some(share) = guard.take() {
                share.stop.store(true, Ordering::Release);
            }
            return None;
        }
        guard.as_ref().map(|share| share.info.clone())
    }
}

fn now_unix_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// 128 bits of OS entropy as 32 lowercase hex chars.
fn generate_token() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|err| format!("could not generate a secure share token: {err}"))?;
    let mut token = String::with_capacity(32);
    for byte in bytes {
        let _ = write!(token, "{byte:02x}");
    }
    Ok(token)
}

/// Validates the requested paths into the fixed serve list: every
/// path must exist and be a regular file (symlinks are resolved and
/// the target is what gets served), count/total caps apply.
fn validate_paths(
    paths: &[String],
    max_total_bytes: u64,
) -> Result<(Vec<SharedFile>, u64), String> {
    if paths.is_empty() {
        return Err("Choose at least one file to share.".to_owned());
    }
    if paths.len() > MAX_FILES {
        return Err(format!("Share at most {MAX_FILES} files at a time."));
    }
    let mut files = Vec::with_capacity(paths.len());
    let mut total_bytes: u64 = 0;
    for raw in paths {
        let path = Path::new(raw);
        let canonical = path
            .canonicalize()
            .map_err(|_| format!("File not found: {raw}"))?;
        let metadata =
            std::fs::metadata(&canonical).map_err(|_| format!("File not found: {raw}"))?;
        if !metadata.is_file() {
            return Err(format!("Only files can be shared, not folders: {raw}"));
        }
        total_bytes = total_bytes.saturating_add(metadata.len());
        if total_bytes > max_total_bytes {
            return Err(format!(
                "Shared files total more than {} GiB; share fewer or smaller files.",
                max_total_bytes / (1024 * 1024 * 1024)
            ));
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "file".to_owned());
        files.push(SharedFile {
            path: canonical,
            name,
            size: metadata.len(),
        });
    }
    Ok((files, total_bytes))
}

/// Constant-time equality for token comparison (length difference is
/// folded in, no early exit on content mismatch).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = (a.len() ^ b.len()) as u8;
    // Lengths are folded above; compare over the longer length with
    // wrapping reads so timing does not reveal the match prefix.
    let len = a.len().max(b.len());
    for i in 0..len {
        let x = if a.is_empty() { 0 } else { a[i % a.len()] };
        let y = if b.is_empty() { 0 } else { b[i % b.len()] };
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Debug, PartialEq, Eq)]
enum Route<'a> {
    Landing { token: &'a str },
    File { token: &'a str, index: usize },
}

/// Parses `/s/<token>` and `/s/<token>/f/<index>` (query stripped).
/// Anything else — extra segments, `..`, non-numeric index — is not
/// a route and 404s.
fn parse_route(target: &str) -> Option<Route<'_>> {
    let path = target.split(['?', '#']).next()?;
    let mut segments = path.split('/');
    if segments.next() != Some("") || segments.next() != Some("s") {
        return None;
    }
    let token = segments.next().filter(|t| !t.is_empty())?;
    match (segments.next(), segments.next(), segments.next()) {
        (None, None, None) => Some(Route::Landing { token }),
        (Some("f"), Some(index), None) => {
            if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            index
                .parse::<usize>()
                .ok()
                .map(|index| Route::File { token, index })
        }
        _ => None,
    }
}

fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Phone-friendly download page listing the shared files.
fn landing_html(token: &str, files: &[SharedFile]) -> String {
    let mut items = String::new();
    for (index, file) in files.iter().enumerate() {
        let _ = write!(
            items,
            "<li><a href=\"/s/{token}/f/{index}\" download>{}</a><span>{}</span></li>",
            html_escape(&file.name),
            human_size(file.size),
        );
    }
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>DriftPad file share</title><style>\
         body{{font-family:system-ui,sans-serif;margin:0;padding:24px;background:#f6f7f9;color:#111}}\
         main{{max-width:560px;margin:0 auto}}h1{{font-size:20px}}\
         p{{color:#555;font-size:14px}}ul{{list-style:none;padding:0}}\
         li{{display:flex;justify-content:space-between;gap:16px;background:#fff;\
         border:1px solid #e2e4e8;border-radius:12px;padding:14px 16px;margin:10px 0}}\
         a{{color:#0b5fff;text-decoration:none;font-weight:600;word-break:break-all}}\
         span{{color:#777;white-space:nowrap;font-size:14px}}</style></head>\
         <body><main><h1>DriftPad file share</h1>\
         <p>Tap a file to download it. This link expires soon.</p>\
         <ul>{items}</ul></main></body></html>"
    )
}

/// `Content-Disposition` with an ASCII fallback plus RFC 5987
/// UTF-8 filename, so non-ASCII names survive phone browsers.
fn content_disposition(name: &str) -> String {
    let fallback: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_graphic() && ch != '"' && ch != '\\' {
                ch
            } else if ch == ' ' {
                ' '
            } else {
                '_'
            }
        })
        .collect();
    let fallback = if fallback.trim().is_empty() {
        "file".to_owned()
    } else {
        fallback
    };
    let mut encoded = String::new();
    for byte in name.bytes() {
        // RFC 5987 attr-char set stays literal; the rest is %XX.
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
            )
        {
            encoded.push(byte as char);
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

fn accept_loop(
    listener: TcpListener,
    token: String,
    files: Arc<Vec<SharedFile>>,
    expires_at: Instant,
    stop: Arc<AtomicBool>,
) {
    let token = Arc::new(token);
    while !stop.load(Ordering::Acquire) && Instant::now() < expires_at {
        match listener.accept() {
            Ok((stream, _)) => {
                let token = Arc::clone(&token);
                let files = Arc::clone(&files);
                let stop = Arc::clone(&stop);
                let _ = std::thread::Builder::new()
                    .name("driftpad-qr-share-conn".to_owned())
                    .spawn(move || handle_connection(stream, &token, &files, expires_at, &stop));
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => {
                // Transient accept errors (e.g. fd pressure) must not
                // kill the share; back off briefly and retry.
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    // Listener drops here: the port closes on stop/expiry.
}

fn handle_connection(
    mut stream: TcpStream,
    token: &str,
    files: &[SharedFile],
    expires_at: Instant,
    stop: &AtomicBool,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_nodelay(true);
    let Some((method, target)) = read_request_head(&mut stream) else {
        return;
    };
    if method != "GET" {
        respond_text(&mut stream, "405 Method Not Allowed", "Method not allowed");
        return;
    }
    let live = !stop.load(Ordering::Acquire) && Instant::now() < expires_at;
    let route = parse_route(&target);
    let authorized = live
        && match &route {
            Some(Route::Landing { token: given } | Route::File { token: given, .. }) => {
                constant_time_eq(given.as_bytes(), token.as_bytes())
            }
            None => false,
        };
    if !authorized {
        respond_text(&mut stream, "404 Not Found", "Not found");
        return;
    }
    match route {
        Some(Route::Landing { .. }) => {
            let body = landing_html(token, files);
            respond(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                None,
                body.as_bytes(),
            );
        }
        Some(Route::File { index, .. }) => {
            let Some(file) = files.get(index) else {
                respond_text(&mut stream, "404 Not Found", "Not found");
                return;
            };
            serve_file(&mut stream, file);
        }
        None => respond_text(&mut stream, "404 Not Found", "Not found"),
    }
}

/// Reads one request head (up to the blank line) and returns
/// `(method, target)`. One request per connection; the response
/// carries `Connection: close`.
fn read_request_head(stream: &mut TcpStream) -> Option<(String, String)> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.windows(2).any(|w| w == b"\n\n") {
            break;
        }
        if buf.len() >= MAX_REQUEST_HEAD_BYTES {
            return None;
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => return None,
        }
    }
    let head = String::from_utf8_lossy(&buf);
    let mut parts = head.lines().next()?.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    Some((method, target))
}

fn write_headers(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    disposition: Option<&str>,
    content_length: u64,
) -> bool {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\n\
         Content-Length: {content_length}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\n\
         Connection: close\r\n"
    );
    if let Some(disposition) = disposition {
        let _ = write!(head, "Content-Disposition: {disposition}\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).is_ok()
}

fn respond(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    disposition: Option<&str>,
    body: &[u8],
) {
    if write_headers(stream, status, content_type, disposition, body.len() as u64) {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn respond_text(stream: &mut TcpStream, status: &str, body: &str) {
    respond(
        stream,
        status,
        "text/plain; charset=utf-8",
        None,
        body.as_bytes(),
    );
}

fn serve_file(stream: &mut TcpStream, file: &SharedFile) {
    let Ok(mut handle) = std::fs::File::open(&file.path) else {
        respond_text(stream, "404 Not Found", "Not found");
        return;
    };
    // Length from the opened file (not the start-time size) so the
    // header matches what is streamed even if it changed since.
    let size = handle.metadata().map_or(file.size, |m| m.len());
    let disposition = content_disposition(&file.name);
    if !write_headers(
        stream,
        "200 OK",
        "application/octet-stream",
        Some(&disposition),
        size,
    ) {
        return;
    }
    // Stream exactly `size` bytes; a file that grows mid-download
    // cannot overrun the declared length.
    let _ = std::io::copy(&mut Read::by_ref(&mut handle).take(size), stream);
    let _ = stream.flush();
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{
        QrShareState, Route, SharedFile, constant_time_eq, content_disposition, generate_token,
        html_escape, landing_html, parse_route, validate_paths,
    };
    use std::io::{Read, Write};
    use std::path::PathBuf;

    fn temp_file(tag: &str, name: &str, contents: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("driftpad-qr-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn token_is_128_bit_hex_and_unique() {
        let a = generate_token().unwrap();
        let b = generate_token().unwrap();
        assert_eq!(a.len(), 32);
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_ne!(a, b);
    }

    #[test]
    fn constant_time_eq_matches_only_identical() {
        assert!(constant_time_eq(b"abc123", b"abc123"));
        assert!(!constant_time_eq(b"abc123", b"abc124"));
        assert!(!constant_time_eq(b"abc", b"abc123"));
        assert!(!constant_time_eq(b"", b"x"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn routes_parse_and_traversal_is_not_a_route() {
        assert_eq!(parse_route("/s/tok"), Some(Route::Landing { token: "tok" }));
        assert_eq!(
            parse_route("/s/tok/f/2?x=1"),
            Some(Route::File {
                token: "tok",
                index: 2
            })
        );
        for bad in [
            "/",
            "/s/",
            "/s/tok/f/",
            "/s/tok/f/-1",
            "/s/tok/f/..",
            "/s/tok/f/0/../../etc/passwd",
            "/s/tok/extra",
            "/etc/passwd",
            "s/tok",
        ] {
            assert_eq!(parse_route(bad), None, "{bad}");
        }
    }

    #[test]
    fn validate_paths_rejects_empty_dirs_missing_and_over_cap() {
        assert!(validate_paths(&[], 1024).is_err());
        let dir = std::env::temp_dir();
        assert!(validate_paths(&[dir.to_string_lossy().into_owned()], 1024).is_err());
        assert!(validate_paths(&["/definitely/not/here.bin".to_owned()], 1024).is_err());
        let path = temp_file("cap", "big.bin", &[0u8; 64]);
        let raw = path.to_string_lossy().into_owned();
        assert!(validate_paths(std::slice::from_ref(&raw), 32).is_err());
        let (files, total) = validate_paths(&[raw], 1024).unwrap();
        assert_eq!(total, 64);
        assert_eq!(files[0].name, "big.bin");
        assert_eq!(files[0].size, 64);
    }

    #[test]
    fn landing_html_escapes_names_and_links_by_index() {
        let files = vec![SharedFile {
            path: PathBuf::from("/tmp/x"),
            name: "<script>\"a\"&'b'.txt".to_owned(),
            size: 2048,
        }];
        let html = landing_html("tok123", &files);
        assert!(html.contains("&lt;script&gt;&quot;a&quot;&amp;&#39;b&#39;.txt"));
        assert!(!html.contains("<script>\"a\""));
        assert!(html.contains("href=\"/s/tok123/f/0\""));
        assert!(html.contains("2.0 KiB"));
        assert_eq!(html_escape("a<b>&\"'"), "a&lt;b&gt;&amp;&quot;&#39;");
    }

    #[test]
    fn content_disposition_sanitizes_and_encodes() {
        let header = content_disposition("résumé \"final\".pdf");
        assert!(header.starts_with("attachment; filename=\"r_sum_ _final_.pdf\""));
        assert!(header.contains("filename*=UTF-8''r%C3%A9sum%C3%A9%20%22final%22.pdf"));
        assert!(!header.contains('\n'));
    }

    fn http_get(url_path: &str, port: u16) -> String {
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .write_all(format!("GET {url_path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn share_serves_landing_and_file_then_stops() {
        let path = temp_file("serve", "hello.txt", b"hello qr");
        let state = QrShareState::default();
        assert!(state.status().is_none());
        assert!(!state.stop());

        let info = state.start(&[path.to_string_lossy().into_owned()]).unwrap();
        assert_eq!(info.file_count, 1);
        assert_eq!(info.total_bytes, 8);
        assert!(info.expires_at_unix_s > super::now_unix_s());
        assert_eq!(state.status(), Some(info.clone()));

        // http://<ip>:<port>/s/<token>
        let after_scheme = info.url.strip_prefix("http://").unwrap();
        let (authority, share_path) = after_scheme.split_once('/').unwrap();
        let port: u16 = authority.rsplit(':').next().unwrap().parse().unwrap();
        let share_path = format!("/{share_path}");

        let landing = http_get(&share_path, port);
        assert!(landing.starts_with("HTTP/1.1 200"), "{landing}");
        assert!(landing.contains("hello.txt"));
        assert!(landing.contains("X-Content-Type-Options: nosniff"));
        assert!(landing.contains("Cache-Control: no-store"));

        let file = http_get(&format!("{share_path}/f/0"), port);
        assert!(file.starts_with("HTTP/1.1 200"), "{file}");
        assert!(file.contains("Content-Disposition: attachment; filename=\"hello.txt\""));
        assert!(file.ends_with("hello qr"));

        // Wrong token and out-of-range index both 404.
        let wrong = http_get("/s/00000000000000000000000000000000", port);
        assert!(wrong.starts_with("HTTP/1.1 404"), "{wrong}");
        let missing = http_get(&format!("{share_path}/f/9"), port);
        assert!(missing.starts_with("HTTP/1.1 404"), "{missing}");

        assert!(state.stop());
        assert!(state.status().is_none());
        assert!(!state.stop());
    }

    #[test]
    fn starting_a_new_share_replaces_the_old_one() {
        let first = temp_file("replace-a", "a.txt", b"a");
        let second = temp_file("replace-b", "b.txt", b"bb");
        let state = QrShareState::default();
        let info_a = state
            .start(&[first.to_string_lossy().into_owned()])
            .unwrap();
        let info_b = state
            .start(&[second.to_string_lossy().into_owned()])
            .unwrap();
        assert_ne!(info_a.url, info_b.url);
        assert_eq!(state.status(), Some(info_b));
        assert!(state.stop());
    }
}
