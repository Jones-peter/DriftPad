//! QR-code file share: a short-lived, token-gated HTTP server on the
//! LAN so a phone can download selected files (and optionally upload
//! files back) by scanning a QR code; the frontend renders the QR
//! from [`QrShareInfo::url`].
//!
//! Security model, in layers: the URL carries a 128-bit OS-entropy
//! token (constant-time compared), the share expires (Settings,
//! clamped to 1..=60 minutes), an optional 4-8 digit PIN can gate
//! entry (5 wrong tries lock that IP out for the share's lifetime),
//! and by default each visiting device must be approved on this
//! computer before it gets a session. Sessions are random 128-bit
//! ids in an HttpOnly cookie, bound server-side to the visitor's
//! IP and User-Agent hash, and die when the share stops/expires/is
//! replaced. Only the exact files validated at start are served, by
//! index — request paths never reach the filesystem, so traversal
//! is impossible. Uploads (when allowed) are streamed to
//! `Downloads/Driftpad/qr-uploads` under a sanitized, de-duplicated
//! name with per-file and total caps. Plain HTTP on the LAN is a
//! deliberate trade-off for phone browsers; the token, PIN and
//! approval together are the access control, so the URL must be
//! treated like a password while live.
//!
//! Approval is all-or-nothing for the picked files: an approved
//! session can download them and, when the share allows it, upload
//! files back. Lifecycle events go to the `on_event` audit callback
//! (never the token, PIN, or file contents).
//!
//! A share can instead point at one item shared by another
//! connected system (remote QR): this computer still generates the
//! QR and approves the visitor, and only on the first approved
//! download does it fetch the file (owner-prepared `.zip` for a
//! folder) from the owner into a per-share temp cache, then serve
//! it to the phone. Uploads on a remote share land on this
//! computer, never on the owner. The cache is removed when the
//! share stops, expires, or is replaced.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// Default share lifetime when options do not say otherwise.
const DEFAULT_SHARE_TTL: Duration = Duration::from_secs(10 * 60);
/// Total size cap across all files in one share.
pub(crate) const MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// File-count cap for one share (keeps the landing page sane).
const MAX_FILES: usize = 100;
/// Request-head cap; anything larger is not a browser we serve.
const MAX_REQUEST_HEAD_BYTES: usize = 16 * 1024;
/// Wrong PIN tries per IP before that IP is locked for the share.
const MAX_PIN_ATTEMPTS: u32 = 5;
/// Per-file upload cap.
const MAX_UPLOAD_FILE_BYTES: u64 = 1024 * 1024 * 1024;
/// Total received-bytes cap across one share's uploads.
const MAX_UPLOAD_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// PIN form body cap (a PIN is at most 8 digits).
const MAX_PIN_BODY_BYTES: u64 = 4096;
/// Session cookie name (path-scoped to one share's token).
const SESSION_COOKIE: &str = "driftpad_qr_session";

/// One live approved QR session, for the host UI. `id` is a short
/// opaque handle for `revoke_qr_session` — deliberately NOT the
/// session cookie value, so listing sessions never leaks a usable
/// credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct QrSessionInfo {
    pub id: String,
    pub device: String,
    pub browser: String,
    pub ip: String,
    /// Unix seconds when this session was approved/issued.
    pub approved_at_unix_s: u64,
}

/// What the frontend needs to render the QR code and countdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct QrShareInfo {
    /// Full token URL to encode in the QR code.
    pub url: String,
    /// Unix seconds when the share stops working.
    pub expires_at_unix_s: u64,
    /// Number of files in the share (folders count expanded).
    pub file_count: usize,
    /// Combined size of the shared files in bytes.
    pub total_bytes: u64,
    /// The PIN visitors must enter, when one is set (shown next to
    /// the QR code so the user can tell the visitor).
    pub pin: Option<String>,
    /// Whether each visiting device needs approval on this computer.
    pub require_approval: bool,
    /// Whether approved visitors may upload files back.
    pub allow_upload: bool,
    /// Names of files received via upload so far (live).
    pub received_files: Vec<String>,
    /// Owner system label for a remote-item share (`None` for a
    /// share of this computer's own picked files).
    pub source_name: Option<String>,
    /// Same label as `source_name`, under the owner naming the
    /// Transfers UI uses.
    pub owner_name: Option<String>,
    /// Live approved sessions (for display + revoke).
    pub sessions: Vec<QrSessionInfo>,
}

/// One device waiting for the user to approve/deny its QR visit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct QrPendingRequest {
    /// Id to pass to `respond_qr_share_request`.
    pub id: u64,
    /// Friendly device label from the User-Agent (e.g. `iPhone`).
    pub device: String,
    /// Friendly browser label from the User-Agent (e.g. `Safari`).
    pub browser: String,
    /// Visitor IP address on the LAN.
    pub ip: String,
    /// Unix seconds when the device asked.
    pub requested_at_unix_s: u64,
}

/// Audit-worthy QR lifecycle event for the `on_event` callback.
/// Carries device/IP/counts only — never the token, PIN, or file
/// names/contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QrAuditEvent {
    ShareStarted { file_count: usize },
    ApprovalGranted { device: String, ip: String },
    Denied { device: String, ip: String },
    Revoked { device: String, ip: String },
    ShareStopped,
    ShareExpired,
}

/// How a share runs; built by the Tauri command from Settings plus
/// the per-share choices. Internal: the Tauri contract is the
/// command signatures in `lib.rs`.
pub(crate) struct QrShareOptions {
    /// How long the share stays live.
    pub ttl: Duration,
    /// PIN visitors must enter (`None` = no PIN gate).
    pub pin: Option<String>,
    /// Approve each visiting device before it can download.
    pub approval_required: bool,
    /// Let approved visitors upload files back.
    pub allow_upload: bool,
    /// Where uploads land; `None` = `Downloads/Driftpad/qr-uploads`
    /// (temp dir fallback). Tests point this at a temp folder.
    pub upload_dir: Option<PathBuf>,
    /// Called when a new approval request appears (the command
    /// supplies one that opens the approval window).
    pub on_pending: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Audit callback for lifecycle events (see [`QrAuditEvent`]).
    pub on_event: Option<Arc<dyn Fn(QrAuditEvent) + Send + Sync>>,
    /// Owner system label for a remote-item share.
    pub source_name: Option<String>,
    /// Temp cache for fetched remote files; `None` = a per-share
    /// folder under the OS temp dir. Removed on stop/expiry.
    /// Tests point this at a temp folder.
    pub cache_dir: Option<PathBuf>,
}

impl std::fmt::Debug for QrShareOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QrShareOptions")
            .field("ttl", &self.ttl)
            .field("pin", &self.pin.as_ref().map(|_| "<set>"))
            .field("approval_required", &self.approval_required)
            .field("allow_upload", &self.allow_upload)
            .field("upload_dir", &self.upload_dir)
            .field("on_pending", &self.on_pending.is_some())
            .field("on_event", &self.on_event.is_some())
            .field("source_name", &self.source_name)
            .field("cache_dir", &self.cache_dir)
            .finish()
    }
}

impl Default for QrShareOptions {
    fn default() -> Self {
        Self {
            ttl: DEFAULT_SHARE_TTL,
            pin: None,
            approval_required: true,
            allow_upload: true,
            upload_dir: None,
            on_pending: None,
            on_event: None,
            source_name: None,
            cache_dir: None,
        }
    }
}

/// A user-chosen PIN must be 4-8 digits.
///
/// # Errors
/// Human-readable reason when the PIN shape is wrong.
pub(crate) fn validate_pin(pin: &str) -> Result<(), String> {
    if (4..=8).contains(&pin.len()) && pin.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err("PIN must be 4 to 8 digits.".to_owned())
    }
}

/// Fills `bytes` with OS entropy via `ring`'s `SystemRandom` — the
/// same CSPRNG the rustls ring provider in `driftpad-net` uses for
/// pairing nonces/codes, and already linked into this binary via
/// rustls/quinn, so token/PIN entropy adds no new native
/// dependency (or load-time DLL entrypoint) to the desktop binary.
fn fill_random(bytes: &mut [u8]) -> Result<(), ()> {
    use ring::rand::{SecureRandom, SystemRandom};
    SystemRandom::new().fill(bytes).map_err(|_| ())
}

/// Generates a random 6-digit PIN (leading zeros kept).
///
/// # Errors
/// Entropy failure.
pub(crate) fn generate_pin() -> Result<String, String> {
    loop {
        let mut bytes = [0u8; 4];
        fill_random(&mut bytes).map_err(|()| "could not generate a share PIN".to_owned())?;
        let value = u32::from_le_bytes(bytes);
        // Rejection-sample to avoid modulo bias.
        if value < 4_294_000_000 {
            return Ok(format!("{:06}", value % 1_000_000));
        }
    }
}

/// Fetches one remote shared item into `dest_dir` (blocking; runs
/// on a connection thread after PIN + approval) and returns the
/// fetched file's path plus its real saved name (a folder arrives
/// as the owner's `<folder>.zip`). Errors are shown to the phone
/// as-is, so they must be plain and safe (no paths/tokens).
pub(crate) type QrRemoteFetch =
    Arc<dyn Fn(&Path) -> Result<(PathBuf, String), String> + Send + Sync>;

#[derive(Clone)]
enum QrFileSource {
    /// A file on this computer, validated at start.
    Local(PathBuf),
    /// An item on another connected system, fetched on first
    /// approved download and cached for the share's lifetime.
    Remote(QrRemoteFetch),
}

impl std::fmt::Debug for QrFileSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local(path) => f.debug_tuple("Local").field(path).finish(),
            Self::Remote(_) => f.write_str("Remote(..)"),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SharedFile {
    /// Display name; folder files keep `folder/sub/file.txt` form.
    name: String,
    /// Size in bytes; `0` = unknown until fetched (remote folder).
    size: u64,
    source: QrFileSource,
}

impl SharedFile {
    pub(crate) fn local(path: PathBuf, name: String, size: u64) -> Self {
        Self {
            name,
            size,
            source: QrFileSource::Local(path),
        }
    }

    pub(crate) fn remote(name: String, size: u64, fetch: QrRemoteFetch) -> Self {
        Self {
            name,
            size,
            source: QrFileSource::Remote(fetch),
        }
    }

    fn is_remote(&self) -> bool {
        matches!(self.source, QrFileSource::Remote(_))
    }
}

/// Server-side session, bound to the visitor it was issued to.
#[derive(Debug, Clone)]
struct Session {
    ip: String,
    ua_hash: u64,
    /// Short opaque handle shown to the host for revoke; never
    /// the cookie value itself.
    public_id: String,
    device: String,
    browser: String,
    approved_at_unix_s: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RequestState {
    Pending,
    /// Approved; `session_id` is filled when the visitor's next
    /// status poll collects its cookie.
    Approved {
        session_id: Option<String>,
    },
}

#[derive(Debug, Clone)]
struct VisitorRequest {
    id: u64,
    device: String,
    browser: String,
    ip: String,
    ua_hash: u64,
    requested_at_unix_s: u64,
    state: RequestState,
}

#[derive(Debug, Default)]
struct RuntimeInner {
    sessions: HashMap<String, Session>,
    requests: Vec<VisitorRequest>,
    /// `(ip, ua_hash)` pairs the user denied: no new request from
    /// them for the rest of this share.
    denied: HashSet<(String, u64)>,
    pin_failures: HashMap<String, u32>,
    pin_locked: HashSet<String>,
    received_files: Vec<String>,
    /// Bytes received plus in-flight reservations.
    received_bytes: u64,
    next_request_id: u64,
    /// Fetched remote files by index: `(cache path, saved name)`.
    remote_cache: HashMap<usize, (PathBuf, String)>,
}

/// Everything the connection threads need for one share.
struct ShareRuntime {
    token: String,
    files: Vec<SharedFile>,
    expires_at: Instant,
    expires_at_unix_s: u64,
    stop: AtomicBool,
    pin: Option<String>,
    approval_required: bool,
    allow_upload: bool,
    upload_dir: PathBuf,
    on_pending: Option<Arc<dyn Fn() + Send + Sync>>,
    on_event: Option<Arc<dyn Fn(QrAuditEvent) + Send + Sync>>,
    source_name: Option<String>,
    /// Per-share temp cache for fetched remote files.
    cache_dir: PathBuf,
    /// Serializes remote fetches so two phones (or a retry) never
    /// fetch the same item twice at once.
    fetch_lock: Mutex<()>,
    /// Set once the terminal audit event (stopped/expired) has
    /// fired, so stop/expiry/replace paths cannot double-fire.
    terminal_sent: AtomicBool,
    inner: Mutex<RuntimeInner>,
}

impl std::fmt::Debug for ShareRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShareRuntime")
            .field("files", &self.files.len())
            .field("expires_at_unix_s", &self.expires_at_unix_s)
            .field("requires_pin", &self.pin.is_some())
            .field("approval_required", &self.approval_required)
            .field("allow_upload", &self.allow_upload)
            .finish_non_exhaustive()
    }
}

impl ShareRuntime {
    fn is_live(&self) -> bool {
        !self.stop.load(Ordering::Acquire) && Instant::now() < self.expires_at
    }

    fn emit(&self, event: QrAuditEvent) {
        if let Some(on_event) = &self.on_event {
            on_event(event);
        }
    }

    /// Terminal transition (stopped by host/replaced, or
    /// expired): audit exactly once. Sessions die with the
    /// runtime either way.
    fn finish_terminal(&self, expired: bool) {
        if self.terminal_sent.swap(true, Ordering::AcqRel) {
            return;
        }
        // Best effort: a download still streaming from the cache
        // may keep a file busy (Windows); the OS temp cleaner gets
        // any remainder.
        let _ = std::fs::remove_dir_all(&self.cache_dir);
        self.emit(if expired {
            QrAuditEvent::ShareExpired
        } else {
            QrAuditEvent::ShareStopped
        });
    }
}

#[derive(Debug)]
struct ActiveShare {
    url: String,
    total_bytes: u64,
    runtime: Arc<ShareRuntime>,
}

impl ActiveShare {
    fn info(&self) -> QrShareInfo {
        let (received_files, sessions) = self
            .runtime
            .inner
            .lock()
            .map(|inner| {
                let mut sessions: Vec<QrSessionInfo> = inner
                    .sessions
                    .values()
                    .map(|session| QrSessionInfo {
                        id: session.public_id.clone(),
                        device: session.device.clone(),
                        browser: session.browser.clone(),
                        ip: session.ip.clone(),
                        approved_at_unix_s: session.approved_at_unix_s,
                    })
                    .collect();
                sessions.sort_by_key(|session| session.approved_at_unix_s);
                (inner.received_files.clone(), sessions)
            })
            .unwrap_or_default();
        QrShareInfo {
            url: self.url.clone(),
            expires_at_unix_s: self.runtime.expires_at_unix_s,
            file_count: self.runtime.files.len(),
            total_bytes: self.total_bytes,
            pin: self.runtime.pin.clone(),
            require_approval: self.runtime.approval_required,
            allow_upload: self.runtime.allow_upload,
            received_files,
            source_name: self.runtime.source_name.clone(),
            owner_name: self.runtime.source_name.clone(),
            sessions,
        }
    }
}

/// The single active QR share (if any). Owned by the desktop bridge
/// state; all commands go through here.
#[derive(Debug, Default)]
pub(crate) struct QrShareState {
    active: Mutex<Option<ActiveShare>>,
}

impl QrShareState {
    /// Validates `paths` (files and/or folders, expanded
    /// recursively), binds an ephemeral LAN port, and starts
    /// serving with `options`. Any previous share is stopped first
    /// (only after the new one is ready, so a failed start keeps
    /// the old share).
    ///
    /// # Errors
    /// Human-readable reason: no files, a missing path, an empty
    /// folder, caps exceeded, a bad PIN, entropy or bind failure.
    pub(crate) fn start(
        &self,
        paths: &[String],
        options: QrShareOptions,
    ) -> Result<QrShareInfo, String> {
        let (files, total_bytes) = validate_paths(paths, MAX_TOTAL_BYTES)?;
        self.start_files(files, total_bytes, options)
    }

    /// Starts a share over already-resolved `files` (local picked
    /// files, or one remote item fetched lazily on first approved
    /// download). Same replacement/expiry/approval rules as
    /// [`Self::start`].
    ///
    /// # Errors
    /// Human-readable reason: no files, caps exceeded, a bad PIN,
    /// entropy or bind failure.
    pub(crate) fn start_files(
        &self,
        files: Vec<SharedFile>,
        total_bytes: u64,
        options: QrShareOptions,
    ) -> Result<QrShareInfo, String> {
        if let Some(pin) = &options.pin {
            validate_pin(pin)?;
        }
        if files.is_empty() {
            return Err("Choose at least one file or folder to share.".to_owned());
        }
        if files.len() > MAX_FILES {
            return Err(format!("Share at most {MAX_FILES} files at a time."));
        }
        if total_bytes > MAX_TOTAL_BYTES {
            return Err(format!(
                "Shared files total more than {} GiB; share fewer or smaller files.",
                MAX_TOTAL_BYTES / (1024 * 1024 * 1024)
            ));
        }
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
        let ttl = options.ttl;
        let runtime = Arc::new(ShareRuntime {
            token,
            files,
            expires_at: Instant::now() + ttl,
            expires_at_unix_s: now_unix_s().saturating_add(ttl.as_secs()),
            stop: AtomicBool::new(false),
            pin: options.pin,
            approval_required: options.approval_required,
            allow_upload: options.allow_upload,
            upload_dir: options.upload_dir.unwrap_or_else(default_upload_dir),
            on_pending: options.on_pending,
            on_event: options.on_event,
            source_name: options.source_name,
            cache_dir: options.cache_dir.unwrap_or_else(|| {
                std::env::temp_dir().join(format!(
                    "driftpad-qr-cache-{}",
                    generate_token().unwrap_or_default()
                ))
            }),
            fetch_lock: Mutex::new(()),
            terminal_sent: AtomicBool::new(false),
            inner: Mutex::new(RuntimeInner::default()),
        });
        let share = ActiveShare {
            url: format!("http://{ip}:{port}/s/{}", runtime.token),
            total_bytes,
            runtime: Arc::clone(&runtime),
        };
        let info = share.info();
        // Swap in the new share, then stop the replaced one.
        let replaced = {
            let mut guard = self
                .active
                .lock()
                .map_err(|_| "QR share state is unavailable".to_owned())?;
            guard.replace(share)
        };
        if let Some(old) = replaced {
            old.runtime.stop.store(true, Ordering::Release);
            old.runtime.finish_terminal(false);
        }
        runtime.emit(QrAuditEvent::ShareStarted {
            file_count: runtime.files.len(),
        });
        std::thread::Builder::new()
            .name("driftpad-qr-share".to_owned())
            .spawn(move || accept_loop(listener, &runtime))
            .map_err(|err| format!("could not start the QR share server: {err}"))?;
        Ok(info)
    }

    /// Stops the active share, if any. Returns whether one was live
    /// (an expired share counts as not live and is cleaned up).
    pub(crate) fn stop(&self) -> bool {
        let Ok(mut guard) = self.active.lock() else {
            return false;
        };
        let taken = guard.take();
        drop(guard);
        match taken {
            Some(share) => {
                let live = share.runtime.is_live();
                let expired = Instant::now() >= share.runtime.expires_at;
                share.runtime.stop.store(true, Ordering::Release);
                share.runtime.finish_terminal(expired);
                live
            }
            None => false,
        }
    }

    /// The live share's info (with live received files/sessions),
    /// or `None` when none is running (an expired share is cleaned
    /// up and reported as `None`).
    pub(crate) fn status(&self) -> Option<QrShareInfo> {
        let mut guard = self.active.lock().ok()?;
        if guard.as_ref().is_some_and(|s| !s.runtime.is_live()) {
            if let Some(share) = guard.take() {
                let expired = Instant::now() >= share.runtime.expires_at;
                share.runtime.stop.store(true, Ordering::Release);
                drop(guard);
                share.runtime.finish_terminal(expired);
            }
            return None;
        }
        guard.as_ref().map(ActiveShare::info)
    }

    /// Devices waiting for approval on the live share.
    pub(crate) fn pending_requests(&self) -> Vec<QrPendingRequest> {
        let Some(runtime) = self.live_runtime() else {
            return Vec::new();
        };
        let Ok(inner) = runtime.inner.lock() else {
            return Vec::new();
        };
        inner
            .requests
            .iter()
            .filter(|r| r.state == RequestState::Pending)
            .map(|r| QrPendingRequest {
                id: r.id,
                device: r.device.clone(),
                browser: r.browser.clone(),
                ip: r.ip.clone(),
                requested_at_unix_s: r.requested_at_unix_s,
            })
            .collect()
    }

    /// Approves or denies one pending request. Approval is
    /// all-or-nothing for the picked files. Denied devices get no
    /// new request for the rest of the share. Returns whether a
    /// pending request with `id` was found.
    pub(crate) fn respond(&self, id: u64, approve: bool) -> bool {
        let Some(runtime) = self.live_runtime() else {
            return false;
        };
        let event = {
            let Ok(mut inner) = runtime.inner.lock() else {
                return false;
            };
            let Some(index) = inner
                .requests
                .iter()
                .position(|r| r.id == id && r.state == RequestState::Pending)
            else {
                return false;
            };
            if approve {
                let event = QrAuditEvent::ApprovalGranted {
                    device: inner.requests[index].device.clone(),
                    ip: inner.requests[index].ip.clone(),
                };
                inner.requests[index].state = RequestState::Approved { session_id: None };
                event
            } else {
                let request = inner.requests.remove(index);
                let event = QrAuditEvent::Denied {
                    device: request.device.clone(),
                    ip: request.ip.clone(),
                };
                inner.denied.insert((request.ip, request.ua_hash));
                event
            }
        };
        runtime.emit(event);
        true
    }

    /// Revokes one live session by its opaque host-facing id
    /// ([`QrSessionInfo::id`]): the session and its approval
    /// request are removed, so the device must ask and be
    /// approved again (it is NOT denied permanently).
    /// Returns whether such a session existed.
    pub(crate) fn revoke_session(&self, id: &str) -> bool {
        let Some(runtime) = self.live_runtime() else {
            return false;
        };
        let revoked = {
            let Ok(mut inner) = runtime.inner.lock() else {
                return false;
            };
            let Some(session_id) = inner
                .sessions
                .iter()
                .find(|(_, session)| session.public_id == id)
                .map(|(session_id, _)| session_id.clone())
            else {
                return false;
            };
            let session = inner.sessions.remove(&session_id);
            inner.requests.retain(|request| {
                !matches!(
                    &request.state,
                    RequestState::Approved {
                        session_id: Some(existing),
                    } if existing == &session_id
                )
            });
            session
        };
        if let Some(session) = revoked {
            runtime.emit(QrAuditEvent::Revoked {
                device: session.device,
                ip: session.ip,
            });
            true
        } else {
            false
        }
    }

    /// The live share's runtime, cleaning up an expired share.
    fn live_runtime(&self) -> Option<Arc<ShareRuntime>> {
        let mut guard = self.active.lock().ok()?;
        if guard.as_ref().is_some_and(|s| !s.runtime.is_live()) {
            if let Some(share) = guard.take() {
                let expired = Instant::now() >= share.runtime.expires_at;
                share.runtime.stop.store(true, Ordering::Release);
                drop(guard);
                share.runtime.finish_terminal(expired);
            }
            return None;
        }
        guard.as_ref().map(|s| Arc::clone(&s.runtime))
    }
}

/// Where uploads land: `Downloads/Driftpad/qr-uploads`, temp
/// fallback when no Downloads folder is known.
fn default_upload_dir() -> PathBuf {
    dirs::download_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Driftpad")
        .join("qr-uploads")
}

fn now_unix_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// 128 bits of OS entropy as 32 lowercase hex chars (share token
/// and session ids).
fn generate_token() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    fill_random(&mut bytes).map_err(|()| "could not generate a secure share token".to_owned())?;
    let mut token = String::with_capacity(32);
    for byte in bytes {
        let _ = write!(token, "{byte:02x}");
    }
    Ok(token)
}

/// Validates the requested paths into the fixed serve list: files
/// are served as-is (symlinks resolved, the target is served);
/// folders expand recursively to their files with
/// `folder/sub/file.txt` display names, skipping symlinks inside.
/// Count/total caps apply across the expanded list.
fn validate_paths(
    paths: &[String],
    max_total_bytes: u64,
) -> Result<(Vec<SharedFile>, u64), String> {
    if paths.is_empty() {
        return Err("Choose at least one file or folder to share.".to_owned());
    }
    let mut files = Vec::new();
    let mut total_bytes: u64 = 0;
    for raw in paths {
        let path = Path::new(raw);
        let canonical = path
            .canonicalize()
            .map_err(|_| format!("Not found: {raw}"))?;
        let metadata = std::fs::metadata(&canonical).map_err(|_| format!("Not found: {raw}"))?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "file".to_owned());
        if metadata.is_file() {
            push_shared_file(
                &mut files,
                &mut total_bytes,
                max_total_bytes,
                canonical,
                name,
                metadata.len(),
            )?;
        } else if metadata.is_dir() {
            let before = files.len();
            collect_folder(
                &canonical,
                &name,
                &mut files,
                &mut total_bytes,
                max_total_bytes,
            )?;
            if files.len() == before {
                return Err(format!("Folder is empty: {raw}"));
            }
        } else {
            return Err(format!("Only files and folders can be shared: {raw}"));
        }
    }
    Ok((files, total_bytes))
}

fn push_shared_file(
    files: &mut Vec<SharedFile>,
    total_bytes: &mut u64,
    max_total_bytes: u64,
    path: PathBuf,
    name: String,
    size: u64,
) -> Result<(), String> {
    if files.len() >= MAX_FILES {
        return Err(format!("Share at most {MAX_FILES} files at a time."));
    }
    *total_bytes = total_bytes.saturating_add(size);
    if *total_bytes > max_total_bytes {
        return Err(format!(
            "Shared files total more than {} GiB; share fewer or smaller files.",
            max_total_bytes / (1024 * 1024 * 1024)
        ));
    }
    files.push(SharedFile::local(path, name, size));
    Ok(())
}

/// Recursive folder expansion. Entries are visited in name order
/// for a stable listing; symlinks inside the folder are skipped
/// (never followed out of the shared tree).
fn collect_folder(
    dir: &Path,
    display_prefix: &str,
    files: &mut Vec<SharedFile>,
    total_bytes: &mut u64,
    max_total_bytes: u64,
) -> Result<(), String> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|err| format!("Could not read folder {}: {err}", dir.display()))?
        .collect::<Result<_, _>>()
        .map_err(|err| format!("Could not read folder {}: {err}", dir.display()))?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let file_type = entry
            .file_type()
            .map_err(|err| format!("Could not read {}: {err}", entry.path().display()))?;
        if file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let display = format!("{display_prefix}/{name}");
        if file_type.is_dir() {
            collect_folder(&entry.path(), &display, files, total_bytes, max_total_bytes)?;
        } else if file_type.is_file() {
            let size = entry
                .metadata()
                .map_err(|err| format!("Could not read {}: {err}", entry.path().display()))?
                .len();
            push_shared_file(
                files,
                total_bytes,
                max_total_bytes,
                entry.path(),
                display,
                size,
            )?;
        }
    }
    Ok(())
}

/// Constant-time equality for token/PIN comparison (length
/// difference is folded in, no early exit on content mismatch).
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

/// FNV-1a hash of the User-Agent, for session/denial binding.
fn ua_hash(user_agent: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in user_agent.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Friendly `(device, browser)` labels from a User-Agent string.
fn parse_user_agent(user_agent: &str) -> (String, String) {
    let device = if user_agent.contains("iPhone") {
        "iPhone"
    } else if user_agent.contains("iPad") {
        "iPad"
    } else if user_agent.contains("Android") {
        "Android"
    } else if user_agent.contains("Windows") {
        "Windows"
    } else if user_agent.contains("Macintosh") || user_agent.contains("Mac OS") {
        "Mac"
    } else if user_agent.contains("Linux") {
        "Linux"
    } else {
        "Unknown device"
    };
    let browser = if user_agent.contains("Edg/") || user_agent.contains("EdgiOS") {
        "Edge"
    } else if user_agent.contains("Firefox/") || user_agent.contains("FxiOS") {
        "Firefox"
    } else if user_agent.contains("Chrome/") || user_agent.contains("CriOS") {
        "Chrome"
    } else if user_agent.contains("Safari/") {
        "Safari"
    } else {
        "Unknown browser"
    };
    (device.to_owned(), browser.to_owned())
}

#[derive(Debug, PartialEq, Eq)]
enum Route<'a> {
    Landing { token: &'a str },
    File { token: &'a str, index: usize },
    Pin { token: &'a str },
    Status { token: &'a str },
    Upload { token: &'a str },
}

impl Route<'_> {
    fn token(&self) -> &str {
        match self {
            Route::Landing { token }
            | Route::File { token, .. }
            | Route::Pin { token }
            | Route::Status { token }
            | Route::Upload { token } => token,
        }
    }

    fn method(&self) -> &'static str {
        match self {
            Route::Landing { .. } | Route::File { .. } | Route::Status { .. } => "GET",
            Route::Pin { .. } | Route::Upload { .. } => "POST",
        }
    }
}

/// Parses `/s/<token>` plus `/f/<index>`, `/pin`, `/status`,
/// `/upload` (query stripped). Anything else — extra segments,
/// `..`, non-numeric index — is not a route and 404s.
fn parse_route(target: &str) -> Option<Route<'_>> {
    let path = target.split(['?', '#']).next()?;
    let mut segments = path.split('/');
    if segments.next() != Some("") || segments.next() != Some("s") {
        return None;
    }
    let token = segments.next().filter(|t| !t.is_empty())?;
    match (segments.next(), segments.next(), segments.next()) {
        (None, None, None) => Some(Route::Landing { token }),
        (Some("pin"), None, None) => Some(Route::Pin { token }),
        (Some("status"), None, None) => Some(Route::Status { token }),
        (Some("upload"), None, None) => Some(Route::Upload { token }),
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

/// Query parameter lookup with percent-decoding (`+` = space).
fn query_param(target: &str, key: &str) -> Option<String> {
    let query = target.split_once('?')?.1.split('#').next()?;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && percent_decode(k) == key
        {
            return Some(percent_decode(v));
        }
    }
    None
}

/// Percent-decodes a form/query component; invalid escapes stay
/// literal, invalid UTF-8 is lossy (names get sanitized later).
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = |b: u8| -> Option<u8> {
                    match b {
                        b'0'..=b'9' => Some(b - b'0'),
                        b'a'..=b'f' => Some(b - b'a' + 10),
                        b'A'..=b'F' => Some(b - b'A' + 10),
                        _ => None,
                    }
                };
                if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Upload filename sanitation: basename only, no path separators,
/// control or Windows-reserved characters, no leading/trailing
/// dots or spaces, bounded length. Never empty.
fn sanitize_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = base
        .chars()
        .filter(|ch| !ch.is_control() && !matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').trim();
    if trimmed.is_empty() {
        return "file".to_owned();
    }
    if trimmed.chars().count() <= 180 {
        return trimmed.to_owned();
    }
    // Keep the extension when truncating a very long name.
    let (stem, ext) = match trimmed.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.chars().count() <= 16 => {
            (stem.to_owned(), format!(".{ext}"))
        }
        _ => (trimmed.to_owned(), String::new()),
    };
    let keep = 180usize.saturating_sub(ext.chars().count());
    let stem: String = stem.chars().take(keep).collect();
    format!("{}{ext}", stem.trim_end())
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

/// Inline DriftPad D mark + cursor-robot mascot (no external
/// resources ever leave this page).
const LOGO_SVG: &str = r##"<svg width="44" height="44" viewBox="0 0 48 48" aria-hidden="true"><rect x="2" y="2" width="44" height="44" rx="12" fill="#0066ff"/><path fill-rule="evenodd" fill="#fff" d="M15 11h9a13 13 0 0 1 0 26h-9z M20.5 16.5v15H24a7.5 7.5 0 0 0 0-15z"/></svg>"##;
const MASCOT_SVG: &str = r##"<svg width="72" height="72" viewBox="0 0 96 96" aria-hidden="true"><line x1="48" y1="10" x2="48" y2="22" stroke="#0066ff" stroke-width="4" stroke-linecap="round"/><circle cx="48" cy="8" r="5" fill="#1a74ff"/><rect x="20" y="22" width="56" height="44" rx="14" fill="#fff" stroke="#0066ff" stroke-width="4"/><circle cx="38" cy="42" r="5" fill="#0b2a5b"/><circle cx="58" cy="42" r="5" fill="#0b2a5b"/><path d="M38 56q10 7 20 0" fill="none" stroke="#0066ff" stroke-width="4" stroke-linecap="round"/><path d="M62 62l18 18-8 1-4 8z" fill="#1a74ff" stroke="#0066ff" stroke-width="3" stroke-linejoin="round"/></svg>"##;

/// Shared page shell: compact clean light DriftPad look matching
/// the desktop Transfers file area — blue `#0066ff` accent,
/// neutral hairline borders only (no coloured borders),
/// mobile-first and responsive. `body` is trusted markup built
/// by this module (visitor-controlled strings are escaped first).
fn page_shell(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{title}</title><style>\
         *{{box-sizing:border-box}}body{{font-family:system-ui,-apple-system,'Segoe UI',sans-serif;margin:0;padding:18px 14px 40px;background:#f6f8fb;color:#101828}}\
         main{{max-width:640px;margin:0 auto}}header{{display:flex;align-items:center;gap:10px;margin:4px 0 2px}}\
         header .mark{{width:34px;height:34px;flex:none}}header .mark svg{{width:34px;height:34px;display:block}}\
         h1{{font-size:19px;margin:0;letter-spacing:-.02em}}h2{{font-size:15px;margin:20px 0 8px;letter-spacing:-.01em}}\
         .sub{{color:#667085;font-size:13.5px;margin:3px 0 14px;line-height:1.45}}\
         .card{{background:#fff;border:1px solid #e3e8ef;border-radius:12px;padding:14px 16px;margin:10px 0}}\
         .btn{{display:inline-block;background:#0066ff;color:#fff;border:0;border-radius:8px;padding:8px 14px;font-size:14px;font-weight:600;text-decoration:none;cursor:pointer;white-space:nowrap}}\
         .btn:active{{background:#0052d6}}.btn.ghost{{background:#eef4ff;color:#0066ff}}\
         .crumbs{{display:flex;align-items:center;flex-wrap:wrap;gap:4px;margin:14px 0 10px;font-size:13.5px}}\
         .crumbs a{{color:#0066ff;text-decoration:none;font-weight:600;padding:4px 6px;border-radius:6px}}\
         .crumbs a:active{{background:#eef4ff}}.crumbs .sep{{color:#98a2b3}}.crumbs .here{{color:#101828;font-weight:650;padding:4px 6px}}\
         .search{{width:100%;padding:10px 12px;border:1px solid #e3e8ef;border-radius:10px;font-size:15px;background:#fff;color:#101828;margin:0 0 10px}}\
         .search:focus{{outline:2px solid #0066ff;outline-offset:1px;border-color:#e3e8ef}}\
         .list{{background:#fff;border:1px solid #e3e8ef;border-radius:12px;overflow:hidden}}\
         .row{{display:flex;align-items:center;gap:12px;padding:12px 14px;border-top:1px solid #eef1f5;text-decoration:none;color:inherit}}\
         .row:first-child{{border-top:0}}a.row:active{{background:#f6f8fb}}\
         .glyph{{width:36px;height:36px;flex:none;border-radius:9px;background:#eef4ff;display:flex;align-items:center;justify-content:center}}\
         .meta{{flex:1;min-width:0}}.name{{font-weight:600;font-size:14.5px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}}\
         .size{{color:#667085;font-size:12.5px;margin-top:1px}}.chev{{color:#98a2b3;font-size:18px;flex:none}}\
         .empty{{padding:26px 16px;text-align:center;color:#667085;font-size:14px}}\
         input[type=file]{{width:100%;margin:8px 0;font-size:14px}}\
         input.pin{{font-size:26px;letter-spacing:8px;text-align:center;width:100%;padding:12px;border:1px solid #e3e8ef;border-radius:12px;margin:10px 0}}\
         input.pin:focus{{outline:2px solid #0066ff;outline-offset:1px}}\
         .err{{color:#b42318;font-size:14px}}.center{{text-align:center;padding:18px 0}}\
         .spin{{width:36px;height:36px;border:4px solid #e3e8ef;border-top-color:#0066ff;border-radius:50%;margin:16px auto;animation:s 1s linear infinite}}\
         @keyframes s{{to{{transform:rotate(360deg)}}}}ul{{list-style:none;padding:0;margin:8px 0}}\
         li{{font-size:14px;padding:4px 0;word-break:break-all}}.note{{color:#667085;font-size:12.5px;margin-top:16px;line-height:1.5}}\
         @media(min-width:560px){{body{{padding:28px 20px 48px}}}}\
         </style></head><body><main>\
         <header><span class=\"mark\">{LOGO_SVG}</span><h1>DriftPad file share</h1></header>{body}</main></body></html>"
    )
}

/// One folder level of the share, like the desktop Transfers
/// file area: immediate sub-folders (with file count + total
/// size) and the files directly in `dir`. Pure and testable;
/// `dir` is a display path (`photos/sub`, `""` = share root).
#[derive(Debug, Default, PartialEq, Eq)]
struct BrowseLevel {
    folders: Vec<(String, usize, u64)>,
    files: Vec<(usize, String, u64, bool)>,
}

/// Normalizes a visitor-supplied browse dir: trims slashes and
/// rejects `.`/`..`/empty segments (never a traversal — display
/// names are only matched against the shared list anyway).
fn normalize_browse_dir(raw: &str) -> String {
    let parts: Vec<&str> = raw
        .split('/')
        .filter(|part| !part.is_empty() && *part != "." && *part != "..")
        .collect();
    parts.join("/")
}

fn browse_level(files: &[SharedFile], dir: &str) -> BrowseLevel {
    let prefix = if dir.is_empty() {
        String::new()
    } else {
        format!("{dir}/")
    };
    let mut level = BrowseLevel::default();
    for (index, file) in files.iter().enumerate() {
        let Some(rest) = file.name.strip_prefix(&prefix) else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }
        match rest.split_once('/') {
            Some((folder, _)) if !folder.is_empty() => {
                if let Some(entry) = level.folders.iter_mut().find(|(name, _, _)| name == folder) {
                    entry.1 += 1;
                    entry.2 = entry.2.saturating_add(file.size);
                } else {
                    level.folders.push((folder.to_owned(), 1, file.size));
                }
            }
            _ => level
                .files
                .push((index, rest.to_owned(), file.size, file.is_remote())),
        }
    }
    level.folders.sort_by_key(|a| a.0.to_lowercase());
    level.files.sort_by_key(|a| a.1.to_lowercase());
    level
}

/// Percent-encodes a query value (dir names may carry spaces,
/// `&`, non-ASCII, …).
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

const FOLDER_GLYPH: &str = r##"<svg width="20" height="20" viewBox="0 0 24 24" aria-hidden="true"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" fill="#0066ff" opacity=".9"/></svg>"##;
const FILE_GLYPH: &str = r##"<svg width="20" height="20" viewBox="0 0 24 24" aria-hidden="true"><path d="M7 3h7l5 5v11a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z" fill="#fff" stroke="#0066ff" stroke-width="1.8"/><path d="M14 3v5h5" fill="none" stroke="#0066ff" stroke-width="1.8"/></svg>"##;

/// Approved visitor page: browsable shared files (folders open
/// in place with breadcrumbs/back, like the desktop Transfers
/// file area) plus, when allowed, the upload section. The
/// file/upload routes re-check the session server-side; this
/// page is never the only check, and PIN + approval happen
/// before it is ever rendered.
fn landing_html(
    token: &str,
    files: &[SharedFile],
    allow_upload: bool,
    expires_at_unix_s: u64,
    source_name: Option<&str>,
    dir: &str,
) -> String {
    let dir = normalize_browse_dir(dir);
    let level = browse_level(files, &dir);
    let mut sections = String::new();
    let intro = match source_name {
        Some(owner) => format!(
            "Shared from {}. Open a folder to browse it, tap Download to save a file to this device.",
            html_escape(owner)
        ),
        None => {
            "Open a folder to browse it, tap Download to save a file to this device.".to_owned()
        }
    };
    let _ = write!(sections, "<p class=\"sub\">{intro}</p>");
    // Breadcrumbs: Shared files / photos / sub (+ Back).
    sections.push_str("<nav class=\"crumbs\" aria-label=\"Folder\">");
    if dir.is_empty() {
        sections.push_str("<span class=\"here\">Shared files</span>");
    } else {
        let _ = write!(sections, "<a href=\"/s/{token}\">Shared files</a>");
        let mut acc = String::new();
        let parts: Vec<&str> = dir.split('/').collect();
        for (i, part) in parts.iter().enumerate() {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(part);
            sections.push_str("<span class=\"sep\">/</span>");
            if i + 1 == parts.len() {
                let _ = write!(
                    sections,
                    "<span class=\"here\">{}</span>",
                    html_escape(part)
                );
            } else {
                let _ = write!(
                    sections,
                    "<a href=\"/s/{token}?dir={}\">{}</a>",
                    percent_encode(&acc),
                    html_escape(part)
                );
            }
        }
        let parent = dir.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        let back = if parent.is_empty() {
            format!("/s/{token}")
        } else {
            format!("/s/{token}?dir={}", percent_encode(parent))
        };
        let _ = write!(
            sections,
            "<span style=\"flex:1\"></span><a href=\"{back}\">&#8592; Back</a>"
        );
    }
    sections.push_str("</nav>");
    sections.push_str(
        "<input class=\"search\" id=\"dp-search\" type=\"search\" placeholder=\"Search this folder\" aria-label=\"Search this folder\">",
    );
    sections.push_str("<div class=\"list\" id=\"dp-list\">");
    if level.folders.is_empty() && level.files.is_empty() {
        sections
            .push_str("<div class=\"empty\">Nothing here. Go back to see the shared files.</div>");
    }
    for (folder, count, size) in &level.folders {
        let child = if dir.is_empty() {
            folder.clone()
        } else {
            format!("{dir}/{folder}")
        };
        let _ = write!(
            sections,
            "<a class=\"row\" data-name=\"{}\" href=\"/s/{token}?dir={}\">\
             <span class=\"glyph\">{FOLDER_GLYPH}</span>\
             <span class=\"meta\"><span class=\"name\">{}</span>\
             <div class=\"size\">Folder &middot; {} file(s) &middot; {}</div></span>\
             <span class=\"chev\">&#8250;</span></a>",
            html_escape(&folder.to_lowercase()),
            percent_encode(&child),
            html_escape(folder),
            count,
            human_size(*size),
        );
    }
    for (index, name, size, remote) in &level.files {
        let _ = write!(
            sections,
            "<div class=\"row\" data-name=\"{}\">\
             <span class=\"glyph\">{FILE_GLYPH}</span>\
             <span class=\"meta\"><span class=\"name\">{}</span>\
             <div class=\"size\">{}</div></span>\
             <a class=\"btn\" href=\"/s/{token}/f/{index}\" download>Download</a></div>",
            html_escape(&name.to_lowercase()),
            html_escape(name),
            if *remote && *size == 0 {
                "Prepared when you download".to_owned()
            } else {
                human_size(*size)
            },
        );
    }
    sections.push_str("</div>");
    sections.push_str(
        "<script>document.getElementById('dp-search').addEventListener('input',function(){\
         var q=this.value.toLowerCase();\
         document.querySelectorAll('#dp-list .row').forEach(function(r){\
         r.style.display=r.getAttribute('data-name').indexOf(q)>=0?'':'none';});});</script>",
    );
    if allow_upload {
        sections.push_str(&UPLOAD_SECTION.replace("__TOKEN__", token));
    }
    let remaining_min = expires_at_unix_s
        .saturating_sub(now_unix_s())
        .div_ceil(60)
        .max(1);
    let body = format!(
        "{sections}<p class=\"note\">This link expires in about {remaining_min} minute(s). \
         Shared directly from a DriftPad computer on your network.</p>"
    );
    page_shell("DriftPad file share", &body)
}

const UPLOAD_SECTION: &str = r#"<h2>Send files to this computer</h2><div class="card">
<input type="file" id="up-files" multiple>
<button class="btn" id="up-btn" type="button">Upload</button>
<ul id="up-list"></ul></div>
<script>
var token="__TOKEN__";
document.getElementById("up-btn").addEventListener("click",function(){
  var input=document.getElementById("up-files"),list=document.getElementById("up-list");
  var files=Array.prototype.slice.call(input.files||[]);
  if(!files.length){return;}
  var btn=this;btn.disabled=true;
  function next(i){
    if(i>=files.length){btn.disabled=false;input.value="";return;}
    var f=files[i],li=document.createElement("li");
    li.textContent=f.name+" — 0%";list.appendChild(li);
    var xhr=new XMLHttpRequest();
    xhr.open("POST","/s/"+token+"/upload?name="+encodeURIComponent(f.name));
    xhr.upload.onprogress=function(e){
      if(e.lengthComputable){li.textContent=f.name+" — "+Math.round(e.loaded*100/e.total)+"%";}
    };
    xhr.onload=function(){
      li.textContent=f.name+(xhr.status===200?" — sent ✓":" — failed ("+xhr.status+")");
      next(i+1);
    };
    xhr.onerror=function(){li.textContent=f.name+" — failed";next(i+1);};
    xhr.send(f);
  }
  next(0);
});
</script>"#;

/// PIN entry page. `error` shows one generic message (never says
/// how close the guess was).
fn pin_html(token: &str, error: bool) -> String {
    let error_html = if error {
        "<p class=\"err\">That PIN was not correct. Try again.</p>"
    } else {
        ""
    };
    let body = format!(
        "<div class=\"card center\">{MASCOT_SVG}\
         <p class=\"sub\">Enter the PIN shown on the DriftPad computer.</p>{error_html}\
         <form method=\"post\" action=\"/s/{token}/pin\">\
         <input class=\"pin\" name=\"pin\" inputmode=\"numeric\" autocomplete=\"one-time-code\" \
         pattern=\"[0-9]{{4,8}}\" maxlength=\"8\" required autofocus aria-label=\"PIN\">\
         <button class=\"btn\" type=\"submit\">Continue</button></form></div>"
    );
    page_shell("DriftPad file share — PIN", &body)
}

/// Waiting-for-approval page; polls `/status` every 2 seconds and
/// moves to the files page once approved (the status response
/// carries the session cookie).
fn waiting_html(token: &str) -> String {
    let script = WAITING_SCRIPT.replace("__TOKEN__", token);
    let body = format!(
        "<div class=\"card center\">{MASCOT_SVG}\
         <p class=\"sub\" id=\"wait-msg\">Waiting for approval on the DriftPad computer…</p>\
         <div class=\"spin\"></div></div>{script}"
    );
    page_shell("DriftPad file share — waiting", &body)
}

const WAITING_SCRIPT: &str = r#"<script>
var token="__TOKEN__";
function poll(){
  fetch("/s/"+token+"/status",{credentials:"same-origin"})
    .then(function(r){return r.json();})
    .then(function(d){
      if(d.state==="approved"){location.href="/s/"+token;return;}
      if(d.state==="denied"){location.reload();return;}
      if(d.state==="expired"){
        document.getElementById("wait-msg").textContent="This share has expired.";
        return;
      }
      setTimeout(poll,2000);
    })
    .catch(function(){setTimeout(poll,2000);});
}
setTimeout(poll,2000);
</script>"#;

/// Simple message page (denied / locked out).
fn message_html(heading: &str, text: &str) -> String {
    let body = format!(
        "<div class=\"card center\">{MASCOT_SVG}<h2>{}</h2><p class=\"sub\">{}</p></div>",
        html_escape(heading),
        html_escape(text),
    );
    page_shell("DriftPad file share", &body)
}

/// `Content-Disposition` with an ASCII fallback plus RFC 5987
/// UTF-8 filename, so non-ASCII names survive phone browsers.
/// Folder display names download under their base name.
fn content_disposition(name: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    let fallback: String = base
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
    for byte in base.bytes() {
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

fn accept_loop(listener: TcpListener, runtime: &Arc<ShareRuntime>) {
    while runtime.is_live() {
        match listener.accept() {
            Ok((stream, _)) => {
                let runtime = Arc::clone(runtime);
                let _ = std::thread::Builder::new()
                    .name("driftpad-qr-share-conn".to_owned())
                    .spawn(move || handle_connection(stream, &runtime));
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
    // Expiry (not host stop) is audited even if nobody polls
    // status again.
    runtime.finish_terminal(Instant::now() >= runtime.expires_at);
}

/// One parsed request head plus any body bytes already read.
struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    leftover: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Who is visiting, for session binding and the approval prompt.
struct Visitor {
    ip: String,
    ua_hash: u64,
    device: String,
    browser: String,
}

/// Outcome of admitting a visitor past the PIN gate.
enum Admit {
    /// Issue/re-issue this session cookie and show the files page.
    Session { session_id: String },
    /// Waiting on approval; `created` = a new request appeared
    /// (fire the approval-window callback).
    Pending { created: bool },
    /// The user denied this device earlier in this share.
    Denied,
}

fn handle_connection(mut stream: TcpStream, runtime: &ShareRuntime) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_nodelay(true);
    let ip = stream
        .peer_addr()
        .map(|addr| addr.ip().to_string())
        .unwrap_or_else(|_| "unknown".to_owned());
    let Some(request) = read_request_head(&mut stream) else {
        return;
    };
    let Some(route) = parse_route(&request.target) else {
        respond_text(&mut stream, "404 Not Found", "Not found");
        return;
    };
    // Token first (constant-time): a wrong token learns nothing,
    // not even which methods/routes exist.
    if !constant_time_eq(route.token().as_bytes(), runtime.token.as_bytes()) {
        respond_text(&mut stream, "404 Not Found", "Not found");
        return;
    }
    if request.method != route.method() {
        respond_text(&mut stream, "405 Method Not Allowed", "Method not allowed");
        return;
    }
    if !runtime.is_live() {
        // The waiting page polls status; tell it plainly. Every
        // other route just 404s once the share is over.
        if matches!(route, Route::Status { .. }) {
            respond_json(&mut stream, "200 OK", "{\"state\":\"expired\"}", None);
        } else {
            respond_text(&mut stream, "404 Not Found", "Not found");
        }
        return;
    }
    let user_agent = request.header("user-agent").unwrap_or_default();
    let (device, browser) = parse_user_agent(user_agent);
    let visitor = Visitor {
        ip,
        ua_hash: ua_hash(user_agent),
        device,
        browser,
    };
    match route {
        Route::Landing { .. } => handle_landing(&mut stream, runtime, &request, &visitor),
        Route::Pin { .. } => handle_pin(&mut stream, runtime, request, &visitor),
        Route::Status { .. } => handle_status(&mut stream, runtime, &request, &visitor),
        Route::File { index, .. } => {
            if !has_valid_session(runtime, &request, &visitor) {
                respond_text(&mut stream, "401 Unauthorized", "Session required");
                return;
            }
            if index >= runtime.files.len() {
                respond_text(&mut stream, "404 Not Found", "Not found");
                return;
            }
            match resolve_file(runtime, index) {
                Ok((path, name, size)) => serve_file(&mut stream, &path, &name, size),
                Err(message) => {
                    // Owner offline / unshared / fetch failed: a
                    // clean page, and a later retry can succeed
                    // (failures are never cached).
                    let body = message_html("Download unavailable", &message);
                    respond_html(&mut stream, "503 Service Unavailable", &body, None);
                }
            }
        }
        Route::Upload { .. } => handle_upload(&mut stream, runtime, request, &visitor),
    }
}

fn handle_landing(
    stream: &mut TcpStream,
    runtime: &ShareRuntime,
    request: &Request,
    visitor: &Visitor,
) {
    if has_valid_session(runtime, request, visitor) {
        let dir = query_param(&request.target, "dir").unwrap_or_default();
        respond_files_page(stream, runtime, None, &dir);
        return;
    }
    if is_denied(runtime, visitor) {
        respond_denied(stream);
        return;
    }
    if runtime.pin.is_some() {
        respond_html(stream, "200 OK", &pin_html(&runtime.token, false), None);
        return;
    }
    admit_and_respond(stream, runtime, visitor);
}

fn handle_pin(stream: &mut TcpStream, runtime: &ShareRuntime, request: Request, visitor: &Visitor) {
    let Some(expected) = &runtime.pin else {
        // No PIN gate on this share; the landing flow admits.
        admit_and_respond(stream, runtime, visitor);
        return;
    };
    if has_valid_session(runtime, &request, visitor) {
        respond_redirect(stream, runtime, None);
        return;
    }
    if is_denied(runtime, visitor) {
        respond_denied(stream);
        return;
    }
    if is_pin_locked(runtime, visitor) {
        respond_pin_locked(stream);
        return;
    }
    let Some(body) = read_small_body(stream, &request, MAX_PIN_BODY_BYTES) else {
        return; // read_small_body already responded
    };
    let given = String::from_utf8_lossy(&body)
        .split('&')
        .find_map(|pair| pair.strip_prefix("pin="))
        .map(percent_decode)
        .unwrap_or_default();
    if constant_time_eq(given.as_bytes(), expected.as_bytes()) {
        if let Ok(mut inner) = runtime.inner.lock() {
            inner.pin_failures.remove(&visitor.ip);
        }
        admit_and_respond(stream, runtime, visitor);
        return;
    }
    // Wrong PIN: one generic error; the 5th failure locks this IP
    // for the rest of the share.
    let locked = runtime.inner.lock().is_ok_and(|mut inner| {
        let failures = inner.pin_failures.entry(visitor.ip.clone()).or_insert(0);
        *failures += 1;
        if *failures >= MAX_PIN_ATTEMPTS {
            inner.pin_locked.insert(visitor.ip.clone());
            true
        } else {
            false
        }
    });
    if locked {
        respond_pin_locked(stream);
    } else {
        respond_html(
            stream,
            "401 Unauthorized",
            &pin_html(&runtime.token, true),
            None,
        );
    }
}

fn handle_status(
    stream: &mut TcpStream,
    runtime: &ShareRuntime,
    request: &Request,
    visitor: &Visitor,
) {
    if has_valid_session(runtime, request, visitor) {
        respond_json(stream, "200 OK", "{\"state\":\"approved\"}", None);
        return;
    }
    if is_denied(runtime, visitor) {
        respond_json(stream, "200 OK", "{\"state\":\"denied\"}", None);
        return;
    }
    // An approved request collects its session cookie here.
    match collect_approved_session(runtime, visitor) {
        Some(session_id) => {
            let cookie = session_cookie(runtime, &session_id);
            respond_json(stream, "200 OK", "{\"state\":\"approved\"}", Some(&cookie));
        }
        None => respond_json(stream, "200 OK", "{\"state\":\"pending\"}", None),
    }
}

/// Admits a visitor who is past the PIN gate (or has none) and
/// renders the right page: files + cookie, waiting, or denied.
fn admit_and_respond(stream: &mut TcpStream, runtime: &ShareRuntime, visitor: &Visitor) {
    match admit(runtime, visitor) {
        Admit::Session { session_id } => {
            let cookie = session_cookie(runtime, &session_id);
            respond_files_page(stream, runtime, Some(&cookie), "");
        }
        Admit::Pending { created } => {
            if created && let Some(on_pending) = &runtime.on_pending {
                on_pending();
            }
            respond_html(stream, "200 OK", &waiting_html(&runtime.token), None);
        }
        Admit::Denied => respond_denied(stream),
    }
}

/// Core admission: denied pairs stay out; an existing request is
/// reused (dedupe by IP + UA); approval shares create a pending
/// request, open shares issue a session immediately.
fn admit(runtime: &ShareRuntime, visitor: &Visitor) -> Admit {
    let Ok(mut inner) = runtime.inner.lock() else {
        return Admit::Denied;
    };
    if inner
        .denied
        .contains(&(visitor.ip.clone(), visitor.ua_hash))
    {
        return Admit::Denied;
    }
    if let Some(index) = inner
        .requests
        .iter()
        .position(|r| r.ip == visitor.ip && r.ua_hash == visitor.ua_hash)
    {
        return match &inner.requests[index].state {
            RequestState::Pending => Admit::Pending { created: false },
            RequestState::Approved { .. } => match issue_session(&mut inner, index, visitor) {
                Some(session_id) => Admit::Session { session_id },
                None => Admit::Denied,
            },
        };
    }
    if runtime.approval_required {
        inner.next_request_id += 1;
        let id = inner.next_request_id;
        inner.requests.push(VisitorRequest {
            id,
            device: visitor.device.clone(),
            browser: visitor.browser.clone(),
            ip: visitor.ip.clone(),
            ua_hash: visitor.ua_hash,
            requested_at_unix_s: now_unix_s(),
            state: RequestState::Pending,
        });
        Admit::Pending { created: true }
    } else {
        // Approval off: issue a session immediately.
        match new_session(&mut inner, visitor) {
            Some(session_id) => Admit::Session { session_id },
            None => Admit::Denied,
        }
    }
}

/// If this visitor's request was approved, returns its session id
/// (creating the session on first collect).
fn collect_approved_session(runtime: &ShareRuntime, visitor: &Visitor) -> Option<String> {
    let mut inner = runtime.inner.lock().ok()?;
    let index = inner.requests.iter().position(|r| {
        r.ip == visitor.ip
            && r.ua_hash == visitor.ua_hash
            && matches!(r.state, RequestState::Approved { .. })
    })?;
    issue_session(&mut inner, index, visitor)
}

/// Returns the approved request's session, binding it on first
/// use; a stored session that no longer exists (or is bound
/// elsewhere) is replaced.
fn issue_session(inner: &mut RuntimeInner, index: usize, visitor: &Visitor) -> Option<String> {
    let RequestState::Approved {
        session_id: existing,
    } = &inner.requests[index].state
    else {
        return None;
    };
    if let Some(existing) = existing
        && session_valid(inner, existing, &visitor.ip, visitor.ua_hash)
    {
        return Some(existing.clone());
    }
    let session_id = new_session(inner, visitor)?;
    inner.requests[index].state = RequestState::Approved {
        session_id: Some(session_id.clone()),
    };
    Some(session_id)
}

fn new_session(inner: &mut RuntimeInner, visitor: &Visitor) -> Option<String> {
    let session_id = generate_token().ok()?;
    // Short opaque host-facing id (revoke handle), unique among
    // live sessions; unrelated to the cookie value.
    let public_id = loop {
        let candidate = generate_token().ok()?[..8].to_owned();
        if !inner
            .sessions
            .values()
            .any(|session| session.public_id == candidate)
        {
            break candidate;
        }
    };
    inner.sessions.insert(
        session_id.clone(),
        Session {
            ip: visitor.ip.clone(),
            ua_hash: visitor.ua_hash,
            public_id,
            device: visitor.device.clone(),
            browser: visitor.browser.clone(),
            approved_at_unix_s: now_unix_s(),
        },
    );
    Some(session_id)
}

/// A session is valid only for the IP + UA it was issued to;
/// forged or foreign cookies simply do not resolve.
fn session_valid(inner: &RuntimeInner, session_id: &str, ip: &str, ua_hash: u64) -> bool {
    inner
        .sessions
        .get(session_id)
        .is_some_and(|s| s.ip == ip && s.ua_hash == ua_hash)
}

/// Whether the request's cookie resolves to a session bound to
/// this IP + UA.
fn has_valid_session(runtime: &ShareRuntime, request: &Request, visitor: &Visitor) -> bool {
    let Some(session_id) = cookie_value(request, SESSION_COOKIE) else {
        return false;
    };
    runtime
        .inner
        .lock()
        .is_ok_and(|inner| session_valid(&inner, &session_id, &visitor.ip, visitor.ua_hash))
}

fn cookie_value(request: &Request, name: &str) -> Option<String> {
    let header = request.header("cookie")?;
    for part in header.split(';') {
        if let Some((key, value)) = part.trim().split_once('=')
            && key == name
            && !value.is_empty()
        {
            return Some(value.to_owned());
        }
    }
    None
}

fn is_denied(runtime: &ShareRuntime, visitor: &Visitor) -> bool {
    runtime.inner.lock().is_ok_and(|inner| {
        inner
            .denied
            .contains(&(visitor.ip.clone(), visitor.ua_hash))
    })
}

fn is_pin_locked(runtime: &ShareRuntime, visitor: &Visitor) -> bool {
    runtime
        .inner
        .lock()
        .is_ok_and(|inner| inner.pin_locked.contains(&visitor.ip))
}

fn session_cookie(runtime: &ShareRuntime, session_id: &str) -> String {
    let max_age = runtime
        .expires_at_unix_s
        .saturating_sub(now_unix_s())
        .max(1);
    format!(
        "{SESSION_COOKIE}={session_id}; HttpOnly; SameSite=Strict; \
         Path=/s/{}; Max-Age={max_age}",
        runtime.token
    )
}

fn respond_files_page(
    stream: &mut TcpStream,
    runtime: &ShareRuntime,
    cookie: Option<&str>,
    dir: &str,
) {
    let body = landing_html(
        &runtime.token,
        &runtime.files,
        runtime.allow_upload,
        runtime.expires_at_unix_s,
        runtime.source_name.as_deref(),
        dir,
    );
    respond_html(stream, "200 OK", &body, cookie);
}

fn respond_denied(stream: &mut TcpStream) {
    let body = message_html(
        "Request declined",
        "The DriftPad computer declined this device for this share.",
    );
    respond_html(stream, "403 Forbidden", &body, None);
}

fn respond_pin_locked(stream: &mut TcpStream) {
    let body = message_html(
        "Too many PIN attempts",
        "This device is locked out of this share. Ask for a new QR code.",
    );
    respond_html(stream, "429 Too Many Requests", &body, None);
}

fn respond_redirect(stream: &mut TcpStream, runtime: &ShareRuntime, cookie: Option<&str>) {
    let location = format!("Location: /s/{}", runtime.token);
    let mut extra = vec![location.as_str()];
    let cookie_header;
    if let Some(cookie) = cookie {
        cookie_header = format!("Set-Cookie: {cookie}");
        extra.push(&cookie_header);
    }
    respond(
        stream,
        "303 See Other",
        "text/plain; charset=utf-8",
        None,
        &extra,
        b"",
    );
}

/// Upload endpoint: raw file body, streamed to disk. Requires an
/// approved session, an explicit Content-Length (chunked is
/// refused with 411), and respects per-file/total caps.
fn handle_upload(
    stream: &mut TcpStream,
    runtime: &ShareRuntime,
    request: Request,
    visitor: &Visitor,
) {
    if !runtime.allow_upload {
        respond_text(
            stream,
            "403 Forbidden",
            "Uploads are turned off for this share",
        );
        return;
    }
    if !has_valid_session(runtime, &request, visitor) {
        respond_text(stream, "401 Unauthorized", "Session required");
        return;
    }
    if request.header("transfer-encoding").is_some() {
        respond_text(stream, "411 Length Required", "Content-Length required");
        return;
    }
    let Some(length) = request
        .header("content-length")
        .and_then(|v| v.trim().parse::<u64>().ok())
    else {
        respond_text(stream, "411 Length Required", "Content-Length required");
        return;
    };
    if length > MAX_UPLOAD_FILE_BYTES {
        respond_text(stream, "413 Payload Too Large", "File is too large");
        return;
    }
    // Reserve against the total cap before streaming so concurrent
    // uploads cannot overshoot it; rolled back on any failure.
    let reserved = runtime.inner.lock().is_ok_and(|mut inner| {
        if inner.received_bytes.saturating_add(length) > MAX_UPLOAD_TOTAL_BYTES {
            false
        } else {
            inner.received_bytes += length;
            true
        }
    });
    if !reserved {
        respond_text(
            stream,
            "413 Payload Too Large",
            "Upload limit reached for this share",
        );
        return;
    }
    let rollback = |runtime: &ShareRuntime| {
        if let Ok(mut inner) = runtime.inner.lock() {
            inner.received_bytes = inner.received_bytes.saturating_sub(length);
        }
    };
    let raw_name = query_param(&request.target, "name").unwrap_or_default();
    let name = sanitize_filename(&raw_name);
    if let Err(err) = std::fs::create_dir_all(&runtime.upload_dir) {
        rollback(runtime);
        respond_text(
            stream,
            "500 Internal Server Error",
            &format!("Could not save upload: {err}"),
        );
        return;
    }
    let (mut file, saved_name, saved_path) = match create_unique_file(&runtime.upload_dir, &name) {
        Ok(created) => created,
        Err(err) => {
            rollback(runtime);
            respond_text(
                stream,
                "500 Internal Server Error",
                &format!("Could not save upload: {err}"),
            );
            return;
        }
    };
    if request
        .header("expect")
        .is_some_and(|v| v.eq_ignore_ascii_case("100-continue"))
    {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        let _ = stream.flush();
    }
    // Slow phone uploads must not trip the head-read timeout.
    let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
    let streamed = stream_body_to_file(stream, &request.leftover, length, &mut file);
    match streamed {
        Ok(()) => {
            drop(file);
            if let Ok(mut inner) = runtime.inner.lock() {
                inner.received_files.push(saved_name.clone());
            }
            let body = serde_json::json!({ "ok": true, "name": saved_name }).to_string();
            respond_json(stream, "200 OK", &body, None);
        }
        Err(_) => {
            drop(file);
            let _ = std::fs::remove_file(&saved_path);
            rollback(runtime);
            respond_text(stream, "400 Bad Request", "Upload did not complete");
        }
    }
}

/// Creates `name` in `dir`, or `stem (1).ext`, `stem (2).ext`, …
/// — uploads never overwrite an existing file.
fn create_unique_file(dir: &Path, name: &str) -> std::io::Result<(std::fs::File, String, PathBuf)> {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_owned(), format!(".{ext}")),
        _ => (name.to_owned(), String::new()),
    };
    for attempt in 0..10_000u32 {
        let candidate = if attempt == 0 {
            name.to_owned()
        } else {
            format!("{stem} ({attempt}){ext}")
        };
        let path = dir.join(&candidate);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((file, candidate, path)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "too many files with this name",
    ))
}

/// Streams exactly `length` body bytes (leftover first) to `file`
/// without buffering the whole upload.
fn stream_body_to_file(
    stream: &mut TcpStream,
    leftover: &[u8],
    length: u64,
    file: &mut std::fs::File,
) -> std::io::Result<()> {
    let mut remaining = length;
    let first = leftover.len().min(remaining as usize);
    file.write_all(&leftover[..first])?;
    remaining -= first as u64;
    let mut chunk = [0u8; 64 * 1024];
    while remaining > 0 {
        let want = chunk.len().min(remaining as usize);
        let read = stream.read(&mut chunk[..want])?;
        if read == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "upload body ended early",
            ));
        }
        file.write_all(&chunk[..read])?;
        remaining -= read as u64;
    }
    file.flush()
}

/// Reads a small form body (PIN). Responds itself and returns
/// `None` on a missing/oversized/incomplete body.
fn read_small_body(stream: &mut TcpStream, request: &Request, cap: u64) -> Option<Vec<u8>> {
    if request.header("transfer-encoding").is_some() {
        respond_text(stream, "411 Length Required", "Content-Length required");
        return None;
    }
    let Some(length) = request
        .header("content-length")
        .and_then(|v| v.trim().parse::<u64>().ok())
    else {
        respond_text(stream, "411 Length Required", "Content-Length required");
        return None;
    };
    if length > cap {
        respond_text(stream, "413 Payload Too Large", "Request too large");
        return None;
    }
    if request
        .header("expect")
        .is_some_and(|v| v.eq_ignore_ascii_case("100-continue"))
    {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        let _ = stream.flush();
    }
    let mut body = Vec::with_capacity(length as usize);
    let first = request.leftover.len().min(length as usize);
    body.extend_from_slice(&request.leftover[..first]);
    let mut chunk = [0u8; 1024];
    while (body.len() as u64) < length {
        let want = chunk.len().min((length - body.len() as u64) as usize);
        match stream.read(&mut chunk[..want]) {
            Ok(0) | Err(_) => {
                respond_text(stream, "400 Bad Request", "Incomplete request");
                return None;
            }
            Ok(read) => body.extend_from_slice(&chunk[..read]),
        }
    }
    Some(body)
}

/// Reads one request head (up to the blank line) plus any body
/// bytes that arrived with it. One request per connection; the
/// response carries `Connection: close`.
fn read_request_head(stream: &mut TcpStream) -> Option<Request> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(end) = find_head_end(&buf) {
            break end;
        }
        if buf.len() >= MAX_REQUEST_HEAD_BYTES {
            return None;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => return None,
        }
    };
    let leftover = buf.split_off(head_end);
    let head = String::from_utf8_lossy(&buf);
    let mut lines = head.lines();
    let mut parts = lines.next()?.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let headers = lines
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            Some((name.trim().to_owned(), value.trim().to_owned()))
        })
        .collect();
    Some(Request {
        method,
        target,
        headers,
        leftover,
    })
}

/// Index just past the blank line ending the head, if present.
fn find_head_end(buf: &[u8]) -> Option<usize> {
    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
        return Some(pos + 4);
    }
    buf.windows(2).position(|w| w == b"\n\n").map(|pos| pos + 2)
}

fn write_headers(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    disposition: Option<&str>,
    extra: &[&str],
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
    for line in extra {
        let _ = write!(head, "{line}\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).is_ok()
}

fn respond(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    disposition: Option<&str>,
    extra: &[&str],
    body: &[u8],
) {
    if write_headers(
        stream,
        status,
        content_type,
        disposition,
        extra,
        body.len() as u64,
    ) {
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
        &[],
        body.as_bytes(),
    );
}

fn respond_html(stream: &mut TcpStream, status: &str, body: &str, cookie: Option<&str>) {
    match cookie {
        Some(cookie) => {
            let header = format!("Set-Cookie: {cookie}");
            respond(
                stream,
                status,
                "text/html; charset=utf-8",
                None,
                &[&header],
                body.as_bytes(),
            );
        }
        None => respond(
            stream,
            status,
            "text/html; charset=utf-8",
            None,
            &[],
            body.as_bytes(),
        ),
    }
}

fn respond_json(stream: &mut TcpStream, status: &str, body: &str, cookie: Option<&str>) {
    match cookie {
        Some(cookie) => {
            let header = format!("Set-Cookie: {cookie}");
            respond(
                stream,
                status,
                "application/json",
                None,
                &[&header],
                body.as_bytes(),
            );
        }
        None => respond(
            stream,
            status,
            "application/json",
            None,
            &[],
            body.as_bytes(),
        ),
    }
}

/// Resolves one share index to a servable local file:
/// `(path, download name, size hint)`. Remote items are fetched
/// from their owner on first use (serialized, then cached for the
/// share's lifetime); a fetch failure is returned for a clean
/// error page and is not cached, so a retry after the owner
/// reconnects can succeed.
fn resolve_file(runtime: &ShareRuntime, index: usize) -> Result<(PathBuf, String, u64), String> {
    let file = &runtime.files[index];
    let fetch = match &file.source {
        QrFileSource::Local(path) => return Ok((path.clone(), file.name.clone(), file.size)),
        QrFileSource::Remote(fetch) => Arc::clone(fetch),
    };
    let cached = |runtime: &ShareRuntime| {
        runtime
            .inner
            .lock()
            .ok()
            .and_then(|inner| inner.remote_cache.get(&index).cloned())
    };
    if let Some((path, name)) = cached(runtime) {
        let size = std::fs::metadata(&path).map_or(file.size, |m| m.len());
        return Ok((path, name, size));
    }
    let _fetch_guard = runtime
        .fetch_lock
        .lock()
        .map_err(|_| "Download is unavailable right now. Try again.".to_owned())?;
    if let Some((path, name)) = cached(runtime) {
        let size = std::fs::metadata(&path).map_or(file.size, |m| m.len());
        return Ok((path, name, size));
    }
    if !runtime.is_live() {
        return Err("This share has expired. Ask for a new QR code.".to_owned());
    }
    std::fs::create_dir_all(&runtime.cache_dir)
        .map_err(|err| format!("Could not prepare the download: {err}"))?;
    let (path, name) = fetch(&runtime.cache_dir)?;
    // The fetch is internal plumbing, but never serve outside the
    // per-share cache whatever it returned.
    let canonical_cache = runtime
        .cache_dir
        .canonicalize()
        .map_err(|err| format!("Could not prepare the download: {err}"))?;
    let canonical_path = path
        .canonicalize()
        .map_err(|_| "The sharing system sent no file. Try again.".to_owned())?;
    if !canonical_path.starts_with(&canonical_cache) {
        return Err("The sharing system sent an invalid file.".to_owned());
    }
    let size = std::fs::metadata(&canonical_path).map_or(0, |m| m.len());
    if size > MAX_TOTAL_BYTES {
        let _ = std::fs::remove_file(&canonical_path);
        return Err(format!(
            "That item is larger than the {} GiB QR share limit.",
            MAX_TOTAL_BYTES / (1024 * 1024 * 1024)
        ));
    }
    if !runtime.is_live() {
        let _ = std::fs::remove_dir_all(&runtime.cache_dir);
        return Err("This share has expired. Ask for a new QR code.".to_owned());
    }
    if let Ok(mut inner) = runtime.inner.lock() {
        inner
            .remote_cache
            .insert(index, (canonical_path.clone(), name.clone()));
    }
    Ok((canonical_path, name, size))
}

fn serve_file(stream: &mut TcpStream, path: &Path, name: &str, size_hint: u64) {
    let Ok(mut handle) = std::fs::File::open(path) else {
        respond_text(stream, "404 Not Found", "Not found");
        return;
    };
    // Length from the opened file (not the start-time size) so the
    // header matches what is streamed even if it changed since.
    let size = handle.metadata().map_or(size_hint, |m| m.len());
    let disposition = content_disposition(name);
    if !write_headers(
        stream,
        "200 OK",
        "application/octet-stream",
        Some(&disposition),
        &[],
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
        QrAuditEvent, QrShareOptions, QrShareState, Route, RuntimeInner, Session, SharedFile,
        browse_level, constant_time_eq, content_disposition, generate_pin, generate_token,
        html_escape, landing_html, normalize_browse_dir, parse_route, parse_user_agent,
        sanitize_filename, session_valid, ua_hash, validate_paths, validate_pin,
    };
    use std::io::{Read, Write};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    const IPHONE_UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) \
        AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1";

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("driftpad-qr-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn temp_file(tag: &str, name: &str, contents: &[u8]) -> PathBuf {
        let path = temp_dir(tag).join(name);
        std::fs::write(&path, contents).unwrap();
        path
    }

    /// Open share (no PIN, no approval) unless overridden.
    fn options(tag: &str) -> QrShareOptions {
        QrShareOptions {
            ttl: Duration::from_secs(60),
            pin: None,
            approval_required: false,
            allow_upload: true,
            upload_dir: Some(temp_dir(&format!("{tag}-uploads"))),
            on_pending: None,
            on_event: None,
            source_name: None,
            cache_dir: None,
        }
    }

    /// `(port, /s/<token>)` from a share info URL.
    fn port_and_path(url: &str) -> (u16, String) {
        let after_scheme = url.strip_prefix("http://").unwrap();
        let (authority, share_path) = after_scheme.split_once('/').unwrap();
        let port: u16 = authority.rsplit(':').next().unwrap().parse().unwrap();
        (port, format!("/{share_path}"))
    }

    fn http(port: u16, request: &str) -> String {
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    fn http_get(port: u16, path: &str, cookie: Option<&str>, ua: &str) -> String {
        let cookie = cookie.map_or(String::new(), |c| format!("Cookie: {c}\r\n"));
        http(
            port,
            &format!("GET {path} HTTP/1.1\r\nHost: x\r\nUser-Agent: {ua}\r\n{cookie}\r\n"),
        )
    }

    /// The `name=value` pair from a response's Set-Cookie header.
    fn session_cookie(response: &str) -> String {
        response
            .lines()
            .find_map(|line| line.strip_prefix("Set-Cookie: "))
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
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
    fn pin_validation_and_generation() {
        assert!(validate_pin("1234").is_ok());
        assert!(validate_pin("12345678").is_ok());
        for bad in ["", "123", "123456789", "12a4", "12 4"] {
            assert!(validate_pin(bad).is_err(), "{bad}");
        }
        let pin = generate_pin().unwrap();
        assert_eq!(pin.len(), 6);
        assert!(pin.bytes().all(|b| b.is_ascii_digit()));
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
        assert_eq!(parse_route("/s/tok/pin"), Some(Route::Pin { token: "tok" }));
        assert_eq!(
            parse_route("/s/tok/status"),
            Some(Route::Status { token: "tok" })
        );
        assert_eq!(
            parse_route("/s/tok/upload?name=a.txt"),
            Some(Route::Upload { token: "tok" })
        );
        for bad in [
            "/",
            "/s/",
            "/s/tok/f/",
            "/s/tok/f/-1",
            "/s/tok/f/..",
            "/s/tok/f/0/../../etc/passwd",
            "/s/tok/extra",
            "/s/tok/pin/extra",
            "/s/tok/input",
            "/etc/passwd",
            "s/tok",
        ] {
            assert_eq!(parse_route(bad), None, "{bad}");
        }
    }

    #[test]
    fn user_agent_labels() {
        assert_eq!(
            parse_user_agent(IPHONE_UA),
            ("iPhone".to_owned(), "Safari".to_owned())
        );
        assert_eq!(
            parse_user_agent(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                 Chrome/120.0 Safari/537.36 Edg/120.0"
            ),
            ("Windows".to_owned(), "Edge".to_owned())
        );
        assert_eq!(
            parse_user_agent("Mozilla/5.0 (Linux; Android 14) Chrome/120.0 Mobile Safari/537.36"),
            ("Android".to_owned(), "Chrome".to_owned())
        );
        assert_eq!(
            parse_user_agent(
                "Mozilla/5.0 (X11; Linux x86_64; rv:121.0) Gecko/20100101 Firefox/121.0"
            ),
            ("Linux".to_owned(), "Firefox".to_owned())
        );
        assert_eq!(
            parse_user_agent("curl/8.0"),
            ("Unknown device".to_owned(), "Unknown browser".to_owned())
        );
    }

    #[test]
    fn sanitize_filename_strips_paths_and_reserved_chars() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("..\\..\\evil.exe"), "evil.exe");
        assert_eq!(sanitize_filename("a<b>:c\"d|e?f*g.txt"), "abcdefg.txt");
        assert_eq!(sanitize_filename("..."), "file");
        assert_eq!(sanitize_filename(""), "file");
        assert_eq!(sanitize_filename(" report .pdf "), "report .pdf");
        assert_eq!(sanitize_filename("résumé.pdf"), "résumé.pdf");
    }

    #[test]
    fn validate_paths_rejects_empty_missing_empty_folder_and_over_cap() {
        assert!(validate_paths(&[], 1024).is_err());
        assert!(validate_paths(&["/definitely/not/here.bin".to_owned()], 1024).is_err());
        let empty = temp_dir("empty-folder");
        assert!(validate_paths(&[empty.to_string_lossy().into_owned()], 1024).is_err());
        let path = temp_file("cap", "big.bin", &[0u8; 64]);
        let raw = path.to_string_lossy().into_owned();
        assert!(validate_paths(std::slice::from_ref(&raw), 32).is_err());
        let (files, total) = validate_paths(&[raw], 1024).unwrap();
        assert_eq!(total, 64);
        assert_eq!(files[0].name, "big.bin");
        assert_eq!(files[0].size, 64);
    }

    #[test]
    fn folder_expands_recursively_with_relative_names() {
        let root = temp_dir("folder");
        let folder = root.join("photos");
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::write(folder.join("a.txt"), b"aa").unwrap();
        std::fs::write(folder.join("sub/b.txt"), b"bbb").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", folder.join("link.txt")).unwrap();
        let (files, total) =
            validate_paths(&[folder.to_string_lossy().into_owned()], 1024).unwrap();
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["photos/a.txt", "photos/sub/b.txt"]);
        assert_eq!(total, 5);
    }

    #[test]
    fn landing_html_escapes_names_links_by_index_and_gates_upload() {
        let files = vec![SharedFile::local(
            PathBuf::from("/tmp/x"),
            "<script>\"a\"&'b'.txt".to_owned(),
            2048,
        )];
        let html = landing_html("tok123", &files, true, super::now_unix_s() + 600, None, "");
        assert!(html.contains("&lt;script&gt;&quot;a&quot;&amp;&#39;b&#39;.txt"));
        assert!(!html.contains("<script>\"a\""));
        assert!(html.contains("href=\"/s/tok123/f/0\""));
        assert!(html.contains("2.0 KiB"));
        assert!(html.contains("Send files to this computer"));
        let no_upload = landing_html("tok123", &files, false, super::now_unix_s() + 600, None, "");
        assert!(!no_upload.contains("Send files to this computer"));
        assert_eq!(html_escape("a<b>&\"'"), "a&lt;b&gt;&amp;&quot;&#39;");
    }

    #[test]
    fn browse_level_groups_folders_and_breadcrumbs_navigate() {
        let files = vec![
            SharedFile::local(PathBuf::from("/tmp/a"), "photos/a.txt".to_owned(), 2),
            SharedFile::local(PathBuf::from("/tmp/b"), "photos/sub/b.txt".to_owned(), 3),
            SharedFile::local(PathBuf::from("/tmp/c"), "notes.txt".to_owned(), 5),
        ];
        let root = browse_level(&files, "");
        assert_eq!(root.folders, [("photos".to_owned(), 2, 5)]);
        assert_eq!(root.files.len(), 1);
        assert_eq!(root.files[0].1, "notes.txt");
        let photos = browse_level(&files, "photos");
        assert_eq!(photos.folders, [("sub".to_owned(), 1, 3)]);
        assert_eq!(photos.files[0].1, "a.txt");
        assert_eq!(photos.files[0].0, 0, "download index stays global");
        // Traversal-ish dirs normalize away; unknown dirs are empty.
        assert_eq!(normalize_browse_dir("../photos//sub/"), "photos/sub");
        assert!(browse_level(&files, "nope").files.is_empty());
        let page = landing_html(
            "tok123",
            &files,
            true,
            super::now_unix_s() + 600,
            None,
            "photos/sub",
        );
        assert!(page.contains("Shared files"), "breadcrumb root");
        assert!(page.contains("?dir=photos"), "breadcrumb parent link");
        assert!(page.contains("Back"), "back link");
        assert!(page.contains("href=\"/s/tok123/f/1\""), "file download");
        assert!(!page.contains("notes.txt"), "other levels hidden");
    }

    #[test]
    fn content_disposition_sanitizes_and_encodes() {
        let header = content_disposition("résumé \"final\".pdf");
        assert!(header.starts_with("attachment; filename=\"r_sum_ _final_.pdf\""));
        assert!(header.contains("filename*=UTF-8''r%C3%A9sum%C3%A9%20%22final%22.pdf"));
        assert!(!header.contains('\n'));
        // Folder files download under their base name.
        assert!(content_disposition("photos/sub/b.txt").contains("filename=\"b.txt\""));
    }

    #[test]
    fn session_is_bound_to_ip_and_user_agent() {
        let mut inner = RuntimeInner::default();
        inner.sessions.insert(
            "abc".to_owned(),
            Session {
                ip: "192.168.1.9".to_owned(),
                ua_hash: ua_hash(IPHONE_UA),
                public_id: "abcd1234".to_owned(),
                device: "iPhone".to_owned(),
                browser: "Safari".to_owned(),
                approved_at_unix_s: 1,
            },
        );
        assert!(session_valid(
            &inner,
            "abc",
            "192.168.1.9",
            ua_hash(IPHONE_UA)
        ));
        // Same cookie from another IP or browser: not a session.
        assert!(!session_valid(
            &inner,
            "abc",
            "192.168.1.10",
            ua_hash(IPHONE_UA)
        ));
        assert!(!session_valid(
            &inner,
            "abc",
            "192.168.1.9",
            ua_hash("other")
        ));
        assert!(!session_valid(
            &inner,
            "forged",
            "192.168.1.9",
            ua_hash(IPHONE_UA)
        ));
    }

    #[test]
    fn open_share_serves_landing_and_file_then_stops() {
        let path = temp_file("serve", "hello.txt", b"hello qr");
        let state = QrShareState::default();
        assert!(state.status().is_none());
        assert!(!state.stop());

        let info = state
            .start(&[path.to_string_lossy().into_owned()], options("serve"))
            .unwrap();
        assert_eq!(info.file_count, 1);
        assert_eq!(info.total_bytes, 8);
        assert!(info.pin.is_none());
        assert!(!info.require_approval && info.allow_upload);
        assert!(info.received_files.is_empty());
        assert!(info.sessions.is_empty());
        assert!(info.expires_at_unix_s > super::now_unix_s());
        assert_eq!(state.status(), Some(info.clone()));

        let (port, share_path) = port_and_path(&info.url);
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        assert!(landing.starts_with("HTTP/1.1 200"), "{landing}");
        assert!(landing.contains("hello.txt"));
        assert!(landing.contains("X-Content-Type-Options: nosniff"));
        assert!(landing.contains("Cache-Control: no-store"));
        assert!(landing.contains("HttpOnly"));
        assert!(landing.contains("SameSite=Strict"));
        let cookie = session_cookie(&landing);

        let file = http_get(port, &format!("{share_path}/f/0"), Some(&cookie), IPHONE_UA);
        assert!(file.starts_with("HTTP/1.1 200"), "{file}");
        assert!(file.contains("Content-Disposition: attachment; filename=\"hello.txt\""));
        assert!(file.ends_with("hello qr"));

        // No cookie, a forged cookie, and the same cookie under a
        // different User-Agent all fail to download.
        for attempt in [
            http_get(port, &format!("{share_path}/f/0"), None, IPHONE_UA),
            http_get(
                port,
                &format!("{share_path}/f/0"),
                Some("driftpad_qr_session=forged"),
                IPHONE_UA,
            ),
            http_get(
                port,
                &format!("{share_path}/f/0"),
                Some(&cookie),
                "curl/8.0",
            ),
        ] {
            assert!(attempt.starts_with("HTTP/1.1 401"), "{attempt}");
            assert!(!attempt.ends_with("hello qr"));
        }

        // Wrong token and out-of-range index both 404.
        let wrong = http_get(port, "/s/00000000000000000000000000000000", None, IPHONE_UA);
        assert!(wrong.starts_with("HTTP/1.1 404"), "{wrong}");
        let missing = http_get(port, &format!("{share_path}/f/9"), Some(&cookie), IPHONE_UA);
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
            .start(
                &[first.to_string_lossy().into_owned()],
                options("replace-a"),
            )
            .unwrap();
        let info_b = state
            .start(
                &[second.to_string_lossy().into_owned()],
                options("replace-b"),
            )
            .unwrap();
        assert_ne!(info_a.url, info_b.url);
        assert_eq!(state.status(), Some(info_b));
        assert!(state.stop());
    }

    fn post_pin(port: u16, share_path: &str, pin: &str) -> String {
        let body = format!("pin={pin}");
        http(
            port,
            &format!(
                "POST {share_path}/pin HTTP/1.1\r\nHost: x\r\nUser-Agent: {IPHONE_UA}\r\n\
                 Content-Type: application/x-www-form-urlencoded\r\n\
                 Content-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        )
    }

    #[test]
    fn pin_gate_wrong_then_right() {
        let path = temp_file("pin", "secret.txt", b"pin data");
        let state = QrShareState::default();
        let mut opts = options("pin");
        opts.pin = Some("2468".to_owned());
        let info = state
            .start(&[path.to_string_lossy().into_owned()], opts)
            .unwrap();
        assert!(info.pin.is_some());
        assert_eq!(info.pin.as_deref(), Some("2468"));
        let (port, share_path) = port_and_path(&info.url);

        // Landing shows the PIN page, not the files.
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        assert!(landing.contains("Enter the PIN"), "{landing}");
        assert!(!landing.contains("secret.txt"));
        // Downloads need a session even with the token.
        let direct = http_get(port, &format!("{share_path}/f/0"), None, IPHONE_UA);
        assert!(direct.starts_with("HTTP/1.1 401"), "{direct}");

        let wrong = post_pin(port, &share_path, "0000");
        assert!(wrong.starts_with("HTTP/1.1 401"), "{wrong}");
        assert!(wrong.contains("not correct"));

        let right = post_pin(port, &share_path, "2468");
        assert!(right.starts_with("HTTP/1.1 200"), "{right}");
        assert!(right.contains("secret.txt"));
        let cookie = session_cookie(&right);
        let file = http_get(port, &format!("{share_path}/f/0"), Some(&cookie), IPHONE_UA);
        assert!(file.ends_with("pin data"), "{file}");
        assert!(state.stop());
    }

    #[test]
    fn pin_lockout_after_five_wrong_tries() {
        let path = temp_file("pin-lock", "a.txt", b"a");
        let state = QrShareState::default();
        let mut opts = options("pin-lock");
        opts.pin = Some("1357".to_owned());
        let info = state
            .start(&[path.to_string_lossy().into_owned()], opts)
            .unwrap();
        let (port, share_path) = port_and_path(&info.url);
        for attempt in 1..5 {
            let response = post_pin(port, &share_path, "9999");
            assert!(
                response.starts_with("HTTP/1.1 401"),
                "{attempt}: {response}"
            );
        }
        let fifth = post_pin(port, &share_path, "9999");
        assert!(fifth.starts_with("HTTP/1.1 429"), "{fifth}");
        // Even the right PIN is refused once locked.
        let right = post_pin(port, &share_path, "1357");
        assert!(right.starts_with("HTTP/1.1 429"), "{right}");
        assert!(state.stop());
    }

    #[test]
    fn approval_flow_pending_approve_download() {
        let path = temp_file("approve", "doc.txt", b"approved data");
        let state = QrShareState::default();
        let callbacks = Arc::new(AtomicUsize::new(0));
        let mut opts = options("approve");
        opts.approval_required = true;
        let counter = Arc::clone(&callbacks);
        opts.on_pending = Some(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        let info = state
            .start(&[path.to_string_lossy().into_owned()], opts)
            .unwrap();
        assert!(info.require_approval);
        let (port, share_path) = port_and_path(&info.url);

        let landing = http_get(port, &share_path, None, IPHONE_UA);
        assert!(landing.contains("Waiting for approval"), "{landing}");
        assert!(!landing.contains("doc.txt"));
        assert_eq!(callbacks.load(Ordering::SeqCst), 1);

        // Revisiting dedupes: still one request, no new callback.
        let _ = http_get(port, &share_path, None, IPHONE_UA);
        let pending = state.pending_requests();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].device, "iPhone");
        assert_eq!(pending[0].browser, "Safari");
        assert_eq!(pending[0].ip, "127.0.0.1");
        assert_eq!(callbacks.load(Ordering::SeqCst), 1);
        assert_eq!(state.pending_requests().len(), 1);

        let status = http_get(port, &format!("{share_path}/status"), None, IPHONE_UA);
        assert!(status.contains("\"pending\""), "{status}");
        let direct = http_get(port, &format!("{share_path}/f/0"), None, IPHONE_UA);
        assert!(direct.starts_with("HTTP/1.1 401"), "{direct}");

        assert!(state.respond(pending[0].id, true));
        assert!(!state.respond(pending[0].id, true)); // already answered
        assert!(state.pending_requests().is_empty());

        let status = http_get(port, &format!("{share_path}/status"), None, IPHONE_UA);
        assert!(status.contains("\"approved\""), "{status}");
        let cookie = session_cookie(&status);
        let landing = http_get(port, &share_path, Some(&cookie), IPHONE_UA);
        assert!(landing.contains("doc.txt"), "{landing}");
        let file = http_get(port, &format!("{share_path}/f/0"), Some(&cookie), IPHONE_UA);
        assert!(file.ends_with("approved data"), "{file}");
        assert!(state.stop());
    }

    #[test]
    fn deny_blocks_the_device_for_the_share() {
        let path = temp_file("deny", "doc.txt", b"data");
        let state = QrShareState::default();
        let mut opts = options("deny");
        opts.approval_required = true;
        let info = state
            .start(&[path.to_string_lossy().into_owned()], opts)
            .unwrap();
        let (port, share_path) = port_and_path(&info.url);

        let _ = http_get(port, &share_path, None, IPHONE_UA);
        let pending = state.pending_requests();
        assert_eq!(pending.len(), 1);
        assert!(state.respond(pending[0].id, false));

        let status = http_get(port, &format!("{share_path}/status"), None, IPHONE_UA);
        assert!(status.contains("\"denied\""), "{status}");
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        assert!(landing.starts_with("HTTP/1.1 403"), "{landing}");
        assert!(landing.contains("declined"));
        // No new pending request from the denied device.
        assert!(state.pending_requests().is_empty());
        assert!(state.pending_requests().is_empty());
        assert!(state.stop());
    }

    #[test]
    fn upload_saves_sanitized_dedupes_and_enforces_rules() {
        let path = temp_file("upload", "a.txt", b"a");
        let state = QrShareState::default();
        let opts = options("upload");
        let upload_dir = opts.upload_dir.clone().unwrap();
        let info = state
            .start(&[path.to_string_lossy().into_owned()], opts)
            .unwrap();
        let (port, share_path) = port_and_path(&info.url);
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        let cookie = session_cookie(&landing);

        let upload = |name: &str, body: &str, cookie: Option<&str>| {
            let cookie = cookie.map_or(String::new(), |c| format!("Cookie: {c}\r\n"));
            http(
                port,
                &format!(
                    "POST {share_path}/upload?name={name} HTTP/1.1\r\nHost: x\r\n\
                     User-Agent: {IPHONE_UA}\r\n{cookie}\
                     Content-Length: {}\r\n\r\n{body}",
                    body.len()
                ),
            )
        };

        // Path traversal in the name is stripped to the basename.
        let saved = upload("..%2F..%2Fevil.txt", "payload", Some(&cookie));
        assert!(saved.starts_with("HTTP/1.1 200"), "{saved}");
        assert_eq!(
            std::fs::read_to_string(upload_dir.join("evil.txt")).unwrap(),
            "payload"
        );
        // Same name again: unique suffix, original untouched.
        let again = upload("evil.txt", "second", Some(&cookie));
        assert!(again.contains("evil (1).txt"), "{again}");
        assert_eq!(
            std::fs::read_to_string(upload_dir.join("evil.txt")).unwrap(),
            "payload"
        );
        assert_eq!(
            state.status().unwrap().received_files,
            ["evil.txt", "evil (1).txt"]
        );

        // No session: refused, nothing saved.
        let anon = upload("anon.txt", "x", None);
        assert!(anon.starts_with("HTTP/1.1 401"), "{anon}");
        assert!(!upload_dir.join("anon.txt").exists());

        // Chunked / missing length: 411. Over the per-file cap: 413
        // (headers only — the server refuses before reading a body).
        let chunked = http(
            port,
            &format!(
                "POST {share_path}/upload?name=c.txt HTTP/1.1\r\nHost: x\r\n\
                 User-Agent: {IPHONE_UA}\r\nCookie: {cookie}\r\n\
                 Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
            ),
        );
        assert!(chunked.starts_with("HTTP/1.1 411"), "{chunked}");
        let no_length = http(
            port,
            &format!(
                "POST {share_path}/upload?name=c.txt HTTP/1.1\r\nHost: x\r\n\
                 User-Agent: {IPHONE_UA}\r\nCookie: {cookie}\r\n\r\n"
            ),
        );
        assert!(no_length.starts_with("HTTP/1.1 411"), "{no_length}");
        let too_big = http(
            port,
            &format!(
                "POST {share_path}/upload?name=big.bin HTTP/1.1\r\nHost: x\r\n\
                 User-Agent: {IPHONE_UA}\r\nCookie: {cookie}\r\n\
                 Content-Length: {}\r\n\r\n",
                1024 * 1024 * 1024 + 1
            ),
        );
        assert!(too_big.starts_with("HTTP/1.1 413"), "{too_big}");
        assert!(state.stop());
    }

    #[test]
    fn upload_disabled_share_refuses_uploads() {
        let path = temp_file("upload-off", "a.txt", b"a");
        let state = QrShareState::default();
        let mut opts = options("upload-off");
        opts.allow_upload = false;
        let info = state
            .start(&[path.to_string_lossy().into_owned()], opts)
            .unwrap();
        assert!(!info.allow_upload);
        let (port, share_path) = port_and_path(&info.url);
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        assert!(!landing.contains("Send files back"));
        let cookie = session_cookie(&landing);
        let response = http(
            port,
            &format!(
                "POST {share_path}/upload?name=x.txt HTTP/1.1\r\nHost: x\r\n\
                 User-Agent: {IPHONE_UA}\r\nCookie: {cookie}\r\n\
                 Content-Length: 1\r\n\r\nx"
            ),
        );
        assert!(response.starts_with("HTTP/1.1 403"), "{response}");
        assert!(state.stop());
    }

    #[test]
    fn share_expires_and_bad_pin_option_is_rejected() {
        let path = temp_file("expiry", "a.txt", b"a");
        let raw = path.to_string_lossy().into_owned();
        let state = QrShareState::default();
        let mut bad = options("expiry");
        bad.pin = Some("12".to_owned());
        assert!(state.start(std::slice::from_ref(&raw), bad).is_err());
        assert!(state.status().is_none());

        let mut opts = options("expiry");
        opts.ttl = Duration::from_millis(80);
        opts.approval_required = true;
        let info = state.start(&[raw], opts).unwrap();
        assert!(state.status().is_some());
        std::thread::sleep(Duration::from_millis(200));
        // Expired: status/pending clean up, stop reports not-live.
        assert!(state.status().is_none());
        assert!(state.pending_requests().is_empty());
        assert!(!state.stop());
        let _ = info;
    }
    fn http_post_form(port: u16, path: &str, cookie: Option<&str>, body: &str) -> String {
        let cookie = cookie.map_or(String::new(), |c| format!("Cookie: {c}\r\n"));
        http(
            port,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: x\r\nUser-Agent: {IPHONE_UA}\r\n{cookie}\
                 Content-Type: application/x-www-form-urlencoded\r\n\
                 Content-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        )
    }

    #[test]
    fn revoke_session_reasks_and_audits() {
        let path = temp_file("revoke", "a.txt", b"data");
        let state = QrShareState::default();
        let audit = Arc::new(Mutex::new(Vec::new()));
        let mut opts = options("revoke");
        opts.approval_required = true;
        let audit_log = Arc::clone(&audit);
        opts.on_event = Some(Arc::new(move |event| {
            audit_log.lock().unwrap().push(event);
        }));
        let info = state
            .start(&[path.to_string_lossy().into_owned()], opts)
            .unwrap();
        let (port, share_path) = port_and_path(&info.url);
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        assert!(landing.contains("Waiting for approval"), "{landing}");
        let pending = state.pending_requests();
        assert_eq!(pending.len(), 1);
        assert!(state.respond(pending[0].id, true));
        let status = http_get(port, &format!("{share_path}/status"), None, IPHONE_UA);
        assert!(status.contains("\"approved\""), "{status}");
        let cookie = session_cookie(&status);
        let file = http_get(port, &format!("{share_path}/f/0"), Some(&cookie), IPHONE_UA);
        assert!(file.ends_with("data"), "{file}");
        // No mobile-input endpoint exists any more.
        let input = http_post_form(
            port,
            &format!("{share_path}/input"),
            Some(&cookie),
            "type=move&dx=1&dy=1",
        );
        assert!(input.starts_with("HTTP/1.1 404"), "{input}");

        let live = state.status().unwrap();
        assert_eq!(live.sessions.len(), 1);
        assert_eq!(live.sessions[0].device, "iPhone");
        assert_eq!(live.sessions[0].id.len(), 8);
        assert!(!cookie.contains(&live.sessions[0].id));
        assert!(live.sessions[0].approved_at_unix_s > 0);
        assert!(state.revoke_session(&live.sessions[0].id));
        assert!(!state.revoke_session(&live.sessions[0].id));
        assert!(state.status().unwrap().sessions.is_empty());
        // Revoked device must ask again (not denied permanently).
        let landing = http_get(port, &share_path, Some(&cookie), IPHONE_UA);
        assert!(landing.contains("Waiting for approval"), "{landing}");
        assert_eq!(state.pending_requests().len(), 1);
        assert!(state.stop());
        let events = audit.lock().unwrap();
        assert!(events.contains(&QrAuditEvent::ShareStarted { file_count: 1 }));
        assert!(events.iter().any(|e| matches!(
            e,
            QrAuditEvent::ApprovalGranted { device, ip }
                if device == "iPhone" && ip == "127.0.0.1"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            QrAuditEvent::Revoked { device, .. } if device == "iPhone"
        )));
    }

    #[test]
    fn expiry_audits_once() {
        let path = temp_file("expiry-audit", "a.txt", b"a");
        let state = QrShareState::default();
        let audit = Arc::new(Mutex::new(Vec::new()));
        let mut opts = options("expiry-audit");
        opts.ttl = Duration::from_millis(80);
        let audit_log = Arc::clone(&audit);
        opts.on_event = Some(Arc::new(move |event| {
            audit_log.lock().unwrap().push(event);
        }));
        let _info = state
            .start(&[path.to_string_lossy().into_owned()], opts)
            .unwrap();
        std::thread::sleep(Duration::from_millis(250));
        assert!(state.status().is_none());
        assert!(!state.stop());
        let events = audit.lock().unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, QrAuditEvent::ShareExpired))
                .count(),
            1
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, QrAuditEvent::ShareStopped))
        );
    }

    #[test]
    fn remote_item_fetches_once_on_download_and_cache_cleans_up() {
        let cache_dir = temp_dir("remote-cache");
        let fetches = Arc::new(AtomicUsize::new(0));
        let fetch_count = Arc::clone(&fetches);
        let fetch: super::QrRemoteFetch = Arc::new(move |dest: &std::path::Path| {
            fetch_count.fetch_add(1, Ordering::SeqCst);
            let path = dest.join("photos.zip");
            std::fs::write(&path, b"zip-bytes").map_err(|e| e.to_string())?;
            Ok((path, "photos.zip".to_owned()))
        });
        let state = QrShareState::default();
        let mut opts = options("remote");
        opts.approval_required = true;
        opts.source_name = Some("System2".to_owned());
        opts.cache_dir = Some(cache_dir.clone());
        let info = state
            .start_files(
                vec![SharedFile::remote("photos.zip".to_owned(), 0, fetch)],
                0,
                opts,
            )
            .unwrap();
        assert_eq!(info.file_count, 1);
        assert_eq!(info.source_name.as_deref(), Some("System2"));
        assert_eq!(info.owner_name.as_deref(), Some("System2"));
        let (port, share_path) = port_and_path(&info.url);
        // Approval on this computer first; nothing fetched yet.
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        assert!(landing.contains("Waiting for approval"), "{landing}");
        assert_eq!(fetches.load(Ordering::SeqCst), 0);
        let pending = state.pending_requests();
        assert!(state.respond(pending[0].id, true));
        let status = http_get(port, &format!("{share_path}/status"), None, IPHONE_UA);
        let cookie = session_cookie(&status);
        let landing = http_get(port, &share_path, Some(&cookie), IPHONE_UA);
        assert!(landing.contains("Shared from System2"), "{landing}");
        assert!(landing.contains("photos.zip"), "{landing}");
        assert_eq!(fetches.load(Ordering::SeqCst), 0);
        // First download fetches from the owner; second uses cache.
        for _ in 0..2 {
            let file = http_get(port, &format!("{share_path}/f/0"), Some(&cookie), IPHONE_UA);
            assert!(file.starts_with("HTTP/1.1 200"), "{file}");
            assert!(file.contains("filename=\"photos.zip\""), "{file}");
            assert!(file.ends_with("zip-bytes"), "{file}");
        }
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
        assert!(cache_dir.join("photos.zip").exists());
        assert!(state.stop());
        assert!(!cache_dir.exists(), "cache removed on stop");
    }

    #[test]
    fn remote_fetch_failure_is_clean_page_and_retry_can_succeed() {
        let cache_dir = temp_dir("remote-fail-cache");
        let fail = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let fail_flag = Arc::clone(&fail);
        let fetch: super::QrRemoteFetch = Arc::new(move |dest: &std::path::Path| {
            if fail_flag.load(Ordering::SeqCst) {
                return Err(
                    "System2 is not connected right now, so its shares cannot be downloaded."
                        .to_owned(),
                );
            }
            let path = dest.join("a.txt");
            std::fs::write(&path, b"hello").map_err(|e| e.to_string())?;
            Ok((path, "a.txt".to_owned()))
        });
        let state = QrShareState::default();
        let mut opts = options("remote-fail");
        opts.source_name = Some("System2".to_owned());
        opts.cache_dir = Some(cache_dir);
        let info = state
            .start_files(
                vec![SharedFile::remote("a.txt".to_owned(), 5, fetch)],
                5,
                opts,
            )
            .unwrap();
        let (port, share_path) = port_and_path(&info.url);
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        let cookie = session_cookie(&landing);
        let file = http_get(port, &format!("{share_path}/f/0"), Some(&cookie), IPHONE_UA);
        assert!(file.starts_with("HTTP/1.1 503"), "{file}");
        assert!(file.contains("Download unavailable"), "{file}");
        assert!(file.contains("System2 is not connected"), "{file}");
        // Failure is not cached: owner back -> retry succeeds.
        fail.store(false, Ordering::SeqCst);
        let file = http_get(port, &format!("{share_path}/f/0"), Some(&cookie), IPHONE_UA);
        assert!(file.starts_with("HTTP/1.1 200"), "{file}");
        assert!(file.ends_with("hello"), "{file}");
        assert!(state.stop());
    }
}
