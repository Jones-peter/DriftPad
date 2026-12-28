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
//! Permissions are per session and host-granted: `file_sharing`
//! (non-public downloads + upload), `public_files` (public-bucket
//! downloads, read-only — never upload) and `input_device`
//! (phone touchpad/keyboard/presentation remote). Mobile input is
//! off by default everywhere: it needs the Settings ceiling
//! (`allow_input`) plus a host grant for that device, is rate
//! limited per session, and dies with the session — stopping or
//! expiring the share (or revoking the session) releases any held
//! keys/buttons through the input sink. A bucket share is a
//! snapshot: it gathers the items marked public at start time;
//! marking/unmarking items afterwards does not change a live
//! share. Lifecycle events go to the `on_event` audit callback
//! (never the token, PIN, or file contents).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Default share lifetime when options do not say otherwise.
const DEFAULT_SHARE_TTL: Duration = Duration::from_secs(10 * 60);
/// Total size cap across all files in one share.
const MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;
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
/// Input form body cap (a capped text send fits easily).
const MAX_INPUT_BODY_BYTES: u64 = 4096;
/// Per-session mobile-input rate limit (events per second).
const MAX_INPUT_EVENTS_PER_SEC: usize = 120;
/// Mobile-input text cap, in chars.
const MAX_INPUT_TEXT_CHARS: usize = 200;
/// Cursor/scroll delta clamp for one mobile-input event.
const MAX_INPUT_DELTA: i32 = 500;
/// Scroll tick clamp for one mobile-input event.
const MAX_INPUT_SCROLL: i32 = 20;
/// Session cookie name (path-scoped to one share's token).
const SESSION_COOKIE: &str = "driftpad_qr_session";

/// Per-session permissions the host grants a QR visitor.
/// `file_sharing`: non-public downloads + upload. `public_files`:
/// public-bucket downloads (read-only; upload is never granted by
/// this). `input_device`: phone touchpad/keyboard/presentation
/// remote. The frontend sends these back in
/// `respond_qr_share_request`; the server clamps them (see
/// [`QrPermissions::clamped`]) so a tampered client cannot exceed
/// what the share allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct QrPermissions {
    pub file_sharing: bool,
    pub public_files: bool,
    pub input_device: bool,
}

impl Default for QrPermissions {
    /// File sharing on, public files and input off: input in
    /// particular is never on unless the host grants it.
    fn default() -> Self {
        Self {
            file_sharing: true,
            public_files: false,
            input_device: false,
        }
    }
}

impl QrPermissions {
    /// Server-side ceiling clamp: public files only on a bucket
    /// share, input only when the Settings ceiling allows it.
    #[must_use]
    pub(crate) fn clamped(self, bucket: bool, allow_input: bool) -> Self {
        Self {
            file_sharing: self.file_sharing,
            public_files: self.public_files && bucket,
            input_device: self.input_device && allow_input,
        }
    }
}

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
    pub permissions: QrPermissions,
    pub connected_at_unix_s: u64,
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
    /// Whether visitors must enter a PIN.
    pub requires_pin: bool,
    /// Whether each visiting device needs approval on this computer.
    pub approval_required: bool,
    /// Whether approved visitors may upload files back.
    pub allow_upload: bool,
    /// Names of files received via upload so far (live).
    pub received_files: Vec<String>,
    /// Devices currently waiting for approval (live).
    pub pending_count: usize,
    /// `true` for a public-bucket share (snapshot of the items
    /// marked public when it started).
    pub bucket: bool,
    /// Files in the share marked public (bucket downloads).
    pub public_file_count: usize,
    /// Input ceiling for this share (Settings
    /// `qr_mobile_input_enabled` at start): the approval popup
    /// only offers the input toggle when this is `true`.
    pub allow_input: bool,
    /// Permissions toggles start from in the approval popup, and
    /// what approval-off sessions get (already clamped).
    pub default_permissions: QrPermissions,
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
    /// Toggle starting point for this request (clamped defaults).
    pub default_permissions: QrPermissions,
    /// Whether the public-files toggle may be offered (bucket
    /// share). The server clamps regardless.
    pub allow_public_files: bool,
    /// Whether the input-device toggle may be offered (Settings
    /// ceiling). The server clamps regardless.
    pub allow_input: bool,
}

/// Mouse button for a mobile-input click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QrMouseButton {
    Left,
    Right,
}

/// Whitelisted special keys for mobile input (keyboard row +
/// presentation remote). Anything else is rejected at parse time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QrSpecialKey {
    Enter,
    Backspace,
    Escape,
    Tab,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    /// Presentation: previous slide.
    PageUp,
    /// Presentation: next slide.
    PageDown,
    /// Presentation: start slideshow.
    F5,
    /// Presentation: black screen (`B` in slideshow apps).
    KeyB,
}

/// One validated mobile-input event from an approved phone.
/// Deltas are already clamped and text already capped by
/// `parse_input_form`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QrInputEvent {
    Move { dx: i32, dy: i32 },
    Click { button: QrMouseButton },
    Scroll { dx: i32, dy: i32 },
    Text(String),
    Key(QrSpecialKey),
}

/// Where validated mobile-input events go. Implemented in
/// `lib.rs` over the native injection backend; tests use a
/// recording fake. `Err` is shown to the phone as-is, so messages
/// must be plain and safe (no paths/tokens).
pub(crate) trait QrInputSink: Send + Sync {
    fn input(&self, event: &QrInputEvent) -> Result<(), String>;
    /// Release any held keys/buttons (share stopped/expired,
    /// session revoked). Default: nothing held.
    fn release_all(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Audit-worthy QR lifecycle event for the `on_event` callback.
/// Carries device/IP/permissions only — never the token, PIN,
/// file names/contents, or typed text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QrAuditEvent {
    ShareStarted {
        bucket: bool,
        file_count: usize,
        public_file_count: usize,
    },
    ApprovalGranted {
        device: String,
        ip: String,
        permissions: QrPermissions,
    },
    Denied {
        device: String,
        ip: String,
    },
    Revoked {
        device: String,
        ip: String,
    },
    /// A session with input permission became live.
    InputEnabled {
        device: String,
        ip: String,
    },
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
    /// Public-bucket share: every file is marked public and
    /// downloads need the `public_files` permission. Regular
    /// shares pass `false` (files non-public, `file_sharing`).
    pub bucket: bool,
    /// Input ceiling from Settings (`qr_mobile_input_enabled`).
    /// `false` (the default) means no session can get
    /// `input_device`, whatever the host toggles.
    pub allow_input: bool,
    /// Toggle starting point / approval-off grant, clamped
    /// against `bucket`/`allow_input` at start.
    pub default_permissions: QrPermissions,
    /// Mobile-input destination; `None` = input unavailable on
    /// this computer (the phone gets a clear error, no panic).
    pub input_sink: Option<Arc<dyn QrInputSink>>,
    /// Audit callback for lifecycle events (see [`QrAuditEvent`]).
    pub on_event: Option<Arc<dyn Fn(QrAuditEvent) + Send + Sync>>,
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
            .field("bucket", &self.bucket)
            .field("allow_input", &self.allow_input)
            .field("default_permissions", &self.default_permissions)
            .field("input_sink", &self.input_sink.is_some())
            .field("on_event", &self.on_event.is_some())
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
            bucket: false,
            allow_input: false,
            default_permissions: QrPermissions::default(),
            input_sink: None,
            on_event: None,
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

/// Generates a random 6-digit PIN (leading zeros kept).
///
/// # Errors
/// Entropy failure.
pub(crate) fn generate_pin() -> Result<String, String> {
    loop {
        let mut bytes = [0u8; 4];
        getrandom::fill(&mut bytes)
            .map_err(|err| format!("could not generate a share PIN: {err}"))?;
        let value = u32::from_le_bytes(bytes);
        // Rejection-sample to avoid modulo bias.
        if value < 4_294_000_000 {
            return Ok(format!("{:06}", value % 1_000_000));
        }
    }
}

#[derive(Debug, Clone)]
struct SharedFile {
    path: PathBuf,
    /// Display name; folder files keep `folder/sub/file.txt` form.
    name: String,
    size: u64,
    /// Public-bucket file: download needs `public_files`
    /// (read-only). Non-public needs `file_sharing`.
    public: bool,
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
    permissions: QrPermissions,
    connected_at_unix_s: u64,
    /// Recent mobile-input event times (rate limit window).
    input_times: VecDeque<Instant>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RequestState {
    Pending,
    /// Approved; `session_id` is filled when the visitor's next
    /// status poll collects its cookie.
    Approved {
        session_id: Option<String>,
        /// Host-granted permissions, clamped at respond time.
        permissions: QrPermissions,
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
    bucket: bool,
    allow_input: bool,
    /// Clamped at start; approval-off sessions get exactly this.
    default_permissions: QrPermissions,
    input_sink: Option<Arc<dyn QrInputSink>>,
    on_event: Option<Arc<dyn Fn(QrAuditEvent) + Send + Sync>>,
    /// Set once the terminal audit event (stopped/expired) and
    /// input release have fired, so stop/expiry/replace paths
    /// cannot double-fire.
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
            .field("bucket", &self.bucket)
            .field("allow_input", &self.allow_input)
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
    /// expired): release held input and audit exactly once.
    /// Sessions die with the runtime either way, so mobile input
    /// auto-offs here.
    fn finish_terminal(&self, expired: bool) {
        if self.terminal_sent.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(sink) = &self.input_sink {
            let _ = sink.release_all();
        }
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
        let (received_files, pending_count, sessions) = self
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
                        permissions: session.permissions,
                        connected_at_unix_s: session.connected_at_unix_s,
                    })
                    .collect();
                sessions.sort_by_key(|session| session.connected_at_unix_s);
                (
                    inner.received_files.clone(),
                    inner
                        .requests
                        .iter()
                        .filter(|r| r.state == RequestState::Pending)
                        .count(),
                    sessions,
                )
            })
            .unwrap_or_default();
        QrShareInfo {
            url: self.url.clone(),
            expires_at_unix_s: self.runtime.expires_at_unix_s,
            file_count: self.runtime.files.len(),
            total_bytes: self.total_bytes,
            pin: self.runtime.pin.clone(),
            requires_pin: self.runtime.pin.is_some(),
            approval_required: self.runtime.approval_required,
            allow_upload: self.runtime.allow_upload,
            received_files,
            pending_count,
            bucket: self.runtime.bucket,
            public_file_count: self.runtime.files.iter().filter(|f| f.public).count(),
            allow_input: self.runtime.allow_input,
            default_permissions: self.runtime.default_permissions,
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
        if let Some(pin) = &options.pin {
            validate_pin(pin)?;
        }
        let (files, total_bytes) = validate_paths(paths, MAX_TOTAL_BYTES, options.bucket)?;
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
            bucket: options.bucket,
            allow_input: options.allow_input,
            default_permissions: options
                .default_permissions
                .clamped(options.bucket, options.allow_input),
            input_sink: options.input_sink,
            on_event: options.on_event,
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
            bucket: runtime.bucket,
            file_count: runtime.files.len(),
            public_file_count: runtime.files.iter().filter(|f| f.public).count(),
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

    /// The live share's info (with live received/pending counts),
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
                default_permissions: runtime.default_permissions,
                allow_public_files: runtime.bucket,
                allow_input: runtime.allow_input,
            })
            .collect()
    }

    /// Approves or denies one pending request. On approval the
    /// host's `permissions` toggles are clamped server-side
    /// (public files only on a bucket share, input only under the
    /// Settings ceiling); `None` grants the share's clamped
    /// defaults. Denied devices get no new request for the rest
    /// of the share. Returns whether a pending request with `id`
    /// was found.
    pub(crate) fn respond(
        &self,
        id: u64,
        approve: bool,
        permissions: Option<QrPermissions>,
    ) -> bool {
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
                let granted = permissions
                    .unwrap_or(runtime.default_permissions)
                    .clamped(runtime.bucket, runtime.allow_input);
                let event = QrAuditEvent::ApprovalGranted {
                    device: inner.requests[index].device.clone(),
                    ip: inner.requests[index].ip.clone(),
                    permissions: granted,
                };
                inner.requests[index].state = RequestState::Approved {
                    session_id: None,
                    permissions: granted,
                };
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
    /// approved again (it is NOT denied permanently). Held input
    /// is released when the session had input permission.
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
                        ..
                    } if existing == &session_id
                )
            });
            session
        };
        if let Some(session) = revoked {
            if session.permissions.input_device
                && let Some(sink) = &runtime.input_sink
            {
                let _ = sink.release_all();
            }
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
    getrandom::fill(&mut bytes)
        .map_err(|err| format!("could not generate a secure share token: {err}"))?;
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
    public: bool,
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
                public,
            )?;
        } else if metadata.is_dir() {
            let before = files.len();
            collect_folder(
                &canonical,
                &name,
                &mut files,
                &mut total_bytes,
                max_total_bytes,
                public,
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

#[allow(clippy::too_many_arguments)]
fn push_shared_file(
    files: &mut Vec<SharedFile>,
    total_bytes: &mut u64,
    max_total_bytes: u64,
    path: PathBuf,
    name: String,
    size: u64,
    public: bool,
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
    files.push(SharedFile {
        path,
        name,
        size,
        public,
    });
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
    public: bool,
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
            collect_folder(
                &entry.path(),
                &display,
                files,
                total_bytes,
                max_total_bytes,
                public,
            )?;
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
                public,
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
    Input { token: &'a str },
}

impl Route<'_> {
    fn token(&self) -> &str {
        match self {
            Route::Landing { token }
            | Route::File { token, .. }
            | Route::Pin { token }
            | Route::Status { token }
            | Route::Upload { token }
            | Route::Input { token } => token,
        }
    }

    fn method(&self) -> &'static str {
        match self {
            Route::Landing { .. } | Route::File { .. } | Route::Status { .. } => "GET",
            Route::Pin { .. } | Route::Upload { .. } | Route::Input { .. } => "POST",
        }
    }
}

/// Parses `/s/<token>` plus `/f/<index>`, `/pin`, `/status`,
/// `/upload`, `/input` (query stripped). Anything else — extra segments,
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
        (Some("input"), None, None) => Some(Route::Input { token }),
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
const LOGO_SVG: &str = r##"<svg width="44" height="44" viewBox="0 0 48 48" aria-hidden="true"><rect x="2" y="2" width="44" height="44" rx="12" fill="#0f766e"/><path fill-rule="evenodd" fill="#fff" d="M15 11h9a13 13 0 0 1 0 26h-9z M20.5 16.5v15H24a7.5 7.5 0 0 0 0-15z"/></svg>"##;
const MASCOT_SVG: &str = r##"<svg width="72" height="72" viewBox="0 0 96 96" aria-hidden="true"><line x1="48" y1="10" x2="48" y2="22" stroke="#0f766e" stroke-width="4" stroke-linecap="round"/><circle cx="48" cy="8" r="5" fill="#14b8a6"/><rect x="20" y="22" width="56" height="44" rx="14" fill="#fff" stroke="#0f766e" stroke-width="4"/><circle cx="38" cy="42" r="5" fill="#134e4a"/><circle cx="58" cy="42" r="5" fill="#134e4a"/><path d="M38 56q10 7 20 0" fill="none" stroke="#0f766e" stroke-width="4" stroke-linecap="round"/><path d="M62 62l18 18-8 1-4 8z" fill="#14b8a6" stroke="#0f766e" stroke-width="3" stroke-linejoin="round"/></svg>"##;

/// Shared page shell: clean light DriftPad look, teal accent,
/// mobile-first. `body` is trusted markup built by this module
/// (visitor-controlled strings are escaped before they get here).
fn page_shell(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{title}</title><style>\
         *{{box-sizing:border-box}}body{{font-family:system-ui,-apple-system,sans-serif;margin:0;padding:20px 16px 40px;background:#f4f7f7;color:#12312e}}\
         main{{max-width:560px;margin:0 auto}}header{{display:flex;align-items:center;gap:12px;margin:8px 0 4px}}\
         h1{{font-size:21px;margin:0}}h2{{font-size:16px;margin:22px 0 8px}}\
         .sub{{color:#52706b;font-size:14px;margin:4px 0 16px}}\
         .card{{background:#fff;border:1px solid #dce8e6;border-radius:14px;padding:14px 16px;margin:10px 0}}\
         .file{{display:flex;align-items:center;justify-content:space-between;gap:14px}}\
         .name{{font-weight:600;word-break:break-all}}.size{{color:#6b8a85;font-size:13px;margin-top:2px}}\
         .btn{{display:inline-block;background:#0f766e;color:#fff;border:0;border-radius:10px;padding:10px 16px;font-size:15px;font-weight:600;text-decoration:none;cursor:pointer;white-space:nowrap}}\
         .btn:active{{background:#115e59}}input[type=file]{{width:100%;margin:8px 0}}\
         input.pin{{font-size:26px;letter-spacing:8px;text-align:center;width:100%;padding:12px;border:1.5px solid #b9d4d0;border-radius:12px;margin:10px 0}}\
         .err{{color:#b91c1c;font-size:14px}}.center{{text-align:center;padding:18px 0}}\
         .spin{{width:38px;height:38px;border:4px solid #cce5e1;border-top-color:#0f766e;border-radius:50%;margin:16px auto;animation:s 1s linear infinite}}\
         @keyframes s{{to{{transform:rotate(360deg)}}}}ul{{list-style:none;padding:0;margin:8px 0}}\
         li{{font-size:14px;padding:4px 0;word-break:break-all}}.note{{color:#6b8a85;font-size:13px;margin-top:18px}}\
         .pad{{height:190px;border:1.5px dashed #8fb8b2;border-radius:14px;background:#eef6f5;display:flex;align-items:center;justify-content:center;color:#52706b;font-size:14px;touch-action:none;user-select:none;-webkit-user-select:none}}\
         .row{{display:flex;gap:8px;flex-wrap:wrap;margin:10px 0}}.row .btn{{flex:1;padding:12px 8px}}         .btn.ghost{{background:#e6f0ee;color:#115e59}}input.text{{width:100%;padding:12px;border:1.5px solid #b9d4d0;border-radius:12px;font-size:16px;margin:8px 0}}\
         </style></head><body><main>\
         <header>{LOGO_SVG}<h1>DriftPad file share</h1></header>{body}</main></body></html>"
    )
}

/// Approved visitor page, sections gated by the session's
/// permissions: `file_sharing` shows non-public downloads plus
/// upload, `public_files` shows public-bucket downloads
/// (read-only), `input_device` shows the touchpad/keyboard/
/// presentation remote. The file route enforces the same split
/// server-side; hiding a section is never the only check.
fn landing_html(
    token: &str,
    files: &[SharedFile],
    allow_upload: bool,
    expires_at_unix_s: u64,
    permissions: QrPermissions,
) -> String {
    let cards = |public: bool| {
        let mut items = String::new();
        for (index, file) in files.iter().enumerate().filter(|(_, f)| f.public == public) {
            let _ = write!(
                items,
                "<div class=\"card file\"><div><div class=\"name\">{}</div>\
                 <div class=\"size\">{}</div></div>\
                 <a class=\"btn\" href=\"/s/{token}/f/{index}\" download>Download</a></div>",
                html_escape(&file.name),
                human_size(file.size),
            );
        }
        items
    };
    let mut sections = String::new();
    if permissions.file_sharing {
        let items = cards(false);
        if !items.is_empty() {
            let _ = write!(
                sections,
                "<h2>Shared files</h2><p class=\"sub\">Tap Download to save a file to this device.</p>{items}"
            );
        }
        if allow_upload {
            sections.push_str(&UPLOAD_SECTION.replace("__TOKEN__", token));
        }
    }
    if permissions.public_files {
        let items = cards(true);
        if !items.is_empty() {
            let _ = write!(
                sections,
                "<h2>Public files</h2><p class=\"sub\">Tap Download to save a file to this device.</p>{items}"
            );
        }
    }
    if permissions.input_device {
        sections.push_str(&INPUT_SECTION.replace("__TOKEN__", token));
    }
    if sections.is_empty() {
        sections.push_str(
            "<div class=\"card center\"><p class=\"sub\">Nothing is shared with this device yet. \
             Ask the DriftPad computer to allow file sharing, public files, or input.</p></div>",
        );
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

const UPLOAD_SECTION: &str = r#"<h2>Send files back</h2><div class="card">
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

/// Touchpad + keyboard + presentation remote, shown only to
/// sessions with `input_device`. Every control POSTs form-encoded
/// to `/input`; the server re-checks the permission per event.
const INPUT_SECTION: &str = r#"<h2>Control this computer</h2><div class="card">
<div class="pad" id="in-pad">Drag to move · tap to click · two fingers to scroll</div>
<div class="row">
<button class="btn" type="button" data-click="left">Left click</button>
<button class="btn ghost" type="button" data-click="right">Right click</button>
</div>
<div class="row">
<button class="btn ghost" type="button" data-scroll="3">Scroll up</button>
<button class="btn ghost" type="button" data-scroll="-3">Scroll down</button>
</div>
<input class="text" id="in-text" type="text" maxlength="200" placeholder="Type text to send" autocomplete="off">
<div class="row"><button class="btn" type="button" id="in-send">Send text</button></div>
<div class="row">
<button class="btn ghost" type="button" data-key="enter">Enter</button>
<button class="btn ghost" type="button" data-key="backspace">⌫</button>
<button class="btn ghost" type="button" data-key="escape">Esc</button>
<button class="btn ghost" type="button" data-key="tab">Tab</button>
</div>
<div class="row">
<button class="btn ghost" type="button" data-key="left">←</button>
<button class="btn ghost" type="button" data-key="up">↑</button>
<button class="btn ghost" type="button" data-key="down">↓</button>
<button class="btn ghost" type="button" data-key="right">→</button>
</div>
<p class="err" id="in-err"></p></div>
<h2>Presentation</h2><div class="card">
<div class="row">
<button class="btn ghost" type="button" data-key="pageup">‹ Prev slide</button>
<button class="btn" type="button" data-key="pagedown">Next slide ›</button>
</div>
<div class="row">
<button class="btn ghost" type="button" data-key="f5">Start (F5)</button>
<button class="btn ghost" type="button" data-key="escape">End (Esc)</button>
<button class="btn ghost" type="button" data-key="b">Black screen</button>
</div></div>
<script>
var inToken="__TOKEN__";
function sendInput(params){
  var body=new URLSearchParams(params).toString();
  fetch("/s/"+inToken+"/input",{method:"POST",credentials:"same-origin",
    headers:{"Content-Type":"application/x-www-form-urlencoded"},body:body})
    .then(function(r){
      if(!r.ok){r.text().then(function(t){
        document.getElementById("in-err").textContent=t||("Input failed ("+r.status+")");
      });}else{document.getElementById("in-err").textContent="";}
    })
    .catch(function(){document.getElementById("in-err").textContent="Input failed: no connection.";});
}
document.querySelectorAll("[data-click]").forEach(function(b){
  b.addEventListener("click",function(){sendInput({type:"click",button:b.dataset.click});});
});
document.querySelectorAll("[data-scroll]").forEach(function(b){
  b.addEventListener("click",function(){sendInput({type:"scroll",dy:b.dataset.scroll});});
});
document.querySelectorAll("[data-key]").forEach(function(b){
  b.addEventListener("click",function(){sendInput({type:"key",key:b.dataset.key});});
});
document.getElementById("in-send").addEventListener("click",function(){
  var input=document.getElementById("in-text");
  if(input.value){sendInput({type:"text",text:input.value});input.value="";}
});
var pad=document.getElementById("in-pad"),last=null,startAt=0,moved=0,scrollAcc=0;
pad.addEventListener("touchstart",function(e){
  e.preventDefault();
  var t=e.touches[0];last={x:t.clientX,y:t.clientY};
  startAt=Date.now();moved=0;scrollAcc=0;
},{passive:false});
pad.addEventListener("touchmove",function(e){
  e.preventDefault();
  if(!last){return;}
  var t=e.touches[0],dx=t.clientX-last.x,dy=t.clientY-last.y;
  last={x:t.clientX,y:t.clientY};moved+=Math.abs(dx)+Math.abs(dy);
  if(e.touches.length>=2){
    scrollAcc+=dy;
    if(Math.abs(scrollAcc)>=24){
      sendInput({type:"scroll",dy:String(scrollAcc>0?1:-1)});scrollAcc=0;
    }
  }else if(dx||dy){
    sendInput({type:"move",dx:String(Math.round(dx*1.6)),dy:String(Math.round(dy*1.6))});
  }
},{passive:false});
pad.addEventListener("touchend",function(e){
  e.preventDefault();
  if(Date.now()-startAt<250&&moved<12){sendInput({type:"click",button:"left"});}
  last=null;
},{passive:false});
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
    // Expiry (not host stop) is audited and held input released
    // even if nobody polls status again.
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
    /// Issue/re-issue this session cookie and show the page for
    /// these permissions. `input_started` = this admission created
    /// a live input session (audit it once, outside the lock).
    Session {
        session_id: String,
        permissions: QrPermissions,
        input_started: bool,
    },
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
            let Some(permissions) = session_permissions(runtime, &request, &visitor) else {
                respond_text(&mut stream, "401 Unauthorized", "Session required");
                return;
            };
            match runtime.files.get(index) {
                // Public files are read-only downloads under
                // `public_files`; non-public need `file_sharing`.
                // Neither permission substitutes for the other.
                Some(file)
                    if if file.public {
                        permissions.public_files
                    } else {
                        permissions.file_sharing
                    } =>
                {
                    serve_file(&mut stream, file);
                }
                Some(_) => respond_text(
                    &mut stream,
                    "403 Forbidden",
                    "This device does not have permission for that file",
                ),
                None => respond_text(&mut stream, "404 Not Found", "Not found"),
            }
        }
        Route::Upload { .. } => handle_upload(&mut stream, runtime, request, &visitor),
        Route::Input { .. } => handle_input(&mut stream, runtime, request, &visitor),
    }
}

fn handle_landing(
    stream: &mut TcpStream,
    runtime: &ShareRuntime,
    request: &Request,
    visitor: &Visitor,
) {
    if let Some(permissions) = session_permissions(runtime, request, visitor) {
        respond_files_page(stream, runtime, None, permissions);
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
        Some((session_id, input_started)) => {
            if input_started {
                runtime.emit(QrAuditEvent::InputEnabled {
                    device: visitor.device.clone(),
                    ip: visitor.ip.clone(),
                });
            }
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
        Admit::Session {
            session_id,
            permissions,
            input_started,
        } => {
            if input_started {
                runtime.emit(QrAuditEvent::InputEnabled {
                    device: visitor.device.clone(),
                    ip: visitor.ip.clone(),
                });
            }
            let cookie = session_cookie(runtime, &session_id);
            respond_files_page(stream, runtime, Some(&cookie), permissions);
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
            RequestState::Approved { permissions, .. } => {
                let permissions = *permissions;
                match issue_session(&mut inner, index, visitor) {
                    Some((session_id, created)) => Admit::Session {
                        session_id,
                        permissions,
                        input_started: created && permissions.input_device,
                    },
                    None => Admit::Denied,
                }
            }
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
        // Approval off: the session gets the share's clamped
        // default permissions — never more.
        let permissions = runtime.default_permissions;
        match new_session(&mut inner, visitor, permissions) {
            Some(session_id) => Admit::Session {
                session_id,
                permissions,
                input_started: permissions.input_device,
            },
            None => Admit::Denied,
        }
    }
}

/// If this visitor's request was approved, returns its session id
/// (creating the session on first collect) plus whether this
/// collect created a live input session.
fn collect_approved_session(runtime: &ShareRuntime, visitor: &Visitor) -> Option<(String, bool)> {
    let mut inner = runtime.inner.lock().ok()?;
    let index = inner.requests.iter().position(|r| {
        r.ip == visitor.ip
            && r.ua_hash == visitor.ua_hash
            && matches!(r.state, RequestState::Approved { .. })
    })?;
    let input = matches!(
        &inner.requests[index].state,
        RequestState::Approved { permissions, .. } if permissions.input_device
    );
    let (session_id, created) = issue_session(&mut inner, index, visitor)?;
    Some((session_id, created && input))
}

/// Returns the approved request's session (and whether it was
/// newly created), binding it on first use; a stored session that
/// no longer exists (or is bound elsewhere) is replaced. The
/// session carries the permissions granted at respond time.
fn issue_session(
    inner: &mut RuntimeInner,
    index: usize,
    visitor: &Visitor,
) -> Option<(String, bool)> {
    let RequestState::Approved {
        session_id: existing,
        permissions,
    } = &inner.requests[index].state
    else {
        return None;
    };
    let permissions = *permissions;
    if let Some(existing) = existing
        && session_valid(inner, existing, &visitor.ip, visitor.ua_hash)
    {
        return Some((existing.clone(), false));
    }
    let session_id = new_session(inner, visitor, permissions)?;
    inner.requests[index].state = RequestState::Approved {
        session_id: Some(session_id.clone()),
        permissions,
    };
    Some((session_id, true))
}

fn new_session(
    inner: &mut RuntimeInner,
    visitor: &Visitor,
    permissions: QrPermissions,
) -> Option<String> {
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
            permissions,
            connected_at_unix_s: now_unix_s(),
            input_times: VecDeque::new(),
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

fn has_valid_session(runtime: &ShareRuntime, request: &Request, visitor: &Visitor) -> bool {
    session_permissions(runtime, request, visitor).is_some()
}

/// The permissions of the request's session, when the cookie
/// resolves to a session bound to this IP + UA.
fn session_permissions(
    runtime: &ShareRuntime,
    request: &Request,
    visitor: &Visitor,
) -> Option<QrPermissions> {
    let session_id = cookie_value(request, SESSION_COOKIE)?;
    let inner = runtime.inner.lock().ok()?;
    let session = inner.sessions.get(&session_id)?;
    (session.ip == visitor.ip && session.ua_hash == visitor.ua_hash).then_some(session.permissions)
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
    permissions: QrPermissions,
) {
    let body = landing_html(
        &runtime.token,
        &runtime.files,
        runtime.allow_upload,
        runtime.expires_at_unix_s,
        permissions,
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

/// Mobile-input endpoint: form-encoded POST, approved session
/// with `input_device` required, per-session rate limit, then
/// the validated event goes to the sink. Unsupported platform /
/// missing sink is a clear 503 to the phone, never a panic.
fn handle_input(
    stream: &mut TcpStream,
    runtime: &ShareRuntime,
    request: Request,
    visitor: &Visitor,
) {
    let Some(session_id) = cookie_value(&request, SESSION_COOKIE) else {
        respond_text(stream, "401 Unauthorized", "Session required");
        return;
    };
    // Permission + rate check under one lock, bound to IP + UA
    // like every other session use.
    let verdict = runtime.inner.lock().map(|mut inner| {
        let Some(session) = inner.sessions.get_mut(&session_id) else {
            return Err(("401 Unauthorized", "Session required"));
        };
        if session.ip != visitor.ip || session.ua_hash != visitor.ua_hash {
            return Err(("401 Unauthorized", "Session required"));
        }
        if !session.permissions.input_device {
            return Err((
                "403 Forbidden",
                "Input control is not allowed for this device",
            ));
        }
        if !check_input_rate(session, Instant::now()) {
            return Err(("429 Too Many Requests", "Input is too fast; slow down"));
        }
        Ok(())
    });
    match verdict {
        Ok(Ok(())) => {}
        Ok(Err((status, message))) => {
            respond_text(stream, status, message);
            return;
        }
        Err(_) => {
            respond_text(stream, "500 Internal Server Error", "Input unavailable");
            return;
        }
    }
    let Some(body) = read_small_body(stream, &request, MAX_INPUT_BODY_BYTES) else {
        return; // read_small_body already responded
    };
    let event = match parse_input_form(&String::from_utf8_lossy(&body)) {
        Ok(event) => event,
        Err(message) => {
            respond_text(stream, "400 Bad Request", &message);
            return;
        }
    };
    let Some(sink) = &runtime.input_sink else {
        respond_text(
            stream,
            "503 Service Unavailable",
            "Input control is not available on this computer.",
        );
        return;
    };
    match sink.input(&event) {
        Ok(()) => respond_json(stream, "200 OK", "{\"ok\":true}", None),
        Err(message) => respond_text(stream, "503 Service Unavailable", &message),
    }
}

/// Sliding-window rate limit: at most
/// [`MAX_INPUT_EVENTS_PER_SEC`] events in any 1-second window
/// per session. Records the event when allowed.
fn check_input_rate(session: &mut Session, now: Instant) -> bool {
    while session
        .input_times
        .front()
        .is_some_and(|oldest| now.duration_since(*oldest) >= Duration::from_secs(1))
    {
        session.input_times.pop_front();
    }
    if session.input_times.len() >= MAX_INPUT_EVENTS_PER_SEC {
        return false;
    }
    session.input_times.push_back(now);
    true
}

/// Parses one form-encoded mobile-input event:
/// `type=move&dx=&dy=`, `type=click&button=left|right`,
/// `type=scroll&dx=&dy=`, `type=text&text=`,
/// `type=key&key=enter|backspace|escape|tab|up|down|left|right|
/// pageup|pagedown|f5|b`. Deltas clamp, text caps at
/// [`MAX_INPUT_TEXT_CHARS`] chars, everything else is rejected.
///
/// # Errors
/// Plain message for the phone.
fn parse_input_form(body: &str) -> Result<QrInputEvent, String> {
    let field = |key: &str| {
        body.split('&').find_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            (percent_decode(k) == key).then(|| percent_decode(v))
        })
    };
    let delta = |key: &str, clamp: i32| -> Result<i32, String> {
        match field(key) {
            None => Ok(0),
            Some(raw) => raw
                .trim()
                .parse::<i32>()
                .map(|value| value.clamp(-clamp, clamp))
                .map_err(|_| format!("Bad {key} value.")),
        }
    };
    match field("type").as_deref() {
        Some("move") => Ok(QrInputEvent::Move {
            dx: delta("dx", MAX_INPUT_DELTA)?,
            dy: delta("dy", MAX_INPUT_DELTA)?,
        }),
        Some("scroll") => Ok(QrInputEvent::Scroll {
            dx: delta("dx", MAX_INPUT_SCROLL)?,
            dy: delta("dy", MAX_INPUT_SCROLL)?,
        }),
        Some("click") => match field("button").as_deref() {
            Some("left") => Ok(QrInputEvent::Click {
                button: QrMouseButton::Left,
            }),
            Some("right") => Ok(QrInputEvent::Click {
                button: QrMouseButton::Right,
            }),
            _ => Err("Unknown mouse button.".to_owned()),
        },
        Some("text") => {
            let text: String = field("text")
                .unwrap_or_default()
                .chars()
                .take(MAX_INPUT_TEXT_CHARS)
                .collect();
            if text.is_empty() {
                Err("No text to send.".to_owned())
            } else {
                Ok(QrInputEvent::Text(text))
            }
        }
        Some("key") => {
            let key = match field("key").as_deref() {
                Some("enter") => QrSpecialKey::Enter,
                Some("backspace") => QrSpecialKey::Backspace,
                Some("escape" | "esc") => QrSpecialKey::Escape,
                Some("tab") => QrSpecialKey::Tab,
                Some("up") => QrSpecialKey::ArrowUp,
                Some("down") => QrSpecialKey::ArrowDown,
                Some("left") => QrSpecialKey::ArrowLeft,
                Some("right") => QrSpecialKey::ArrowRight,
                Some("pageup") => QrSpecialKey::PageUp,
                Some("pagedown") => QrSpecialKey::PageDown,
                Some("f5") => QrSpecialKey::F5,
                Some("b") => QrSpecialKey::KeyB,
                _ => return Err("That key is not allowed.".to_owned()),
            };
            Ok(QrInputEvent::Key(key))
        }
        _ => Err("Unknown input type.".to_owned()),
    }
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
    let Some(permissions) = session_permissions(runtime, &request, visitor) else {
        respond_text(stream, "401 Unauthorized", "Session required");
        return;
    };
    // Upload is part of file sharing only: a public-files-only
    // session is read-only and can never upload.
    if !permissions.file_sharing {
        respond_text(
            stream,
            "403 Forbidden",
            "Uploads need file-sharing permission for this device",
        );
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
        QrAuditEvent, QrInputEvent, QrInputSink, QrMouseButton, QrPermissions, QrShareOptions,
        QrShareState, QrSpecialKey, Route, RuntimeInner, Session, SharedFile, check_input_rate,
        constant_time_eq, content_disposition, generate_pin, generate_token, html_escape,
        landing_html, parse_input_form, parse_route, parse_user_agent, sanitize_filename,
        session_valid, ua_hash, validate_paths, validate_pin,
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
            bucket: false,
            allow_input: false,
            default_permissions: QrPermissions::default(),
            input_sink: None,
            on_event: None,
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
        assert_eq!(
            parse_route("/s/tok/input"),
            Some(Route::Input { token: "tok" })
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
        assert!(validate_paths(&[], 1024, false).is_err());
        assert!(validate_paths(&["/definitely/not/here.bin".to_owned()], 1024, false).is_err());
        let empty = temp_dir("empty-folder");
        assert!(validate_paths(&[empty.to_string_lossy().into_owned()], 1024, false).is_err());
        let path = temp_file("cap", "big.bin", &[0u8; 64]);
        let raw = path.to_string_lossy().into_owned();
        assert!(validate_paths(std::slice::from_ref(&raw), 32, false).is_err());
        let (files, total) = validate_paths(&[raw], 1024, true).unwrap();
        assert_eq!(total, 64);
        assert_eq!(files[0].name, "big.bin");
        assert_eq!(files[0].size, 64);
        assert!(files[0].public);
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
            validate_paths(&[folder.to_string_lossy().into_owned()], 1024, false).unwrap();
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["photos/a.txt", "photos/sub/b.txt"]);
        assert_eq!(total, 5);
    }

    #[test]
    fn landing_html_escapes_names_links_by_index_and_gates_upload() {
        let files = vec![SharedFile {
            path: PathBuf::from("/tmp/x"),
            name: "<script>\"a\"&'b'.txt".to_owned(),
            size: 2048,
            public: false,
        }];
        let html = landing_html(
            "tok123",
            &files,
            true,
            super::now_unix_s() + 600,
            QrPermissions::default(),
        );
        assert!(html.contains("&lt;script&gt;&quot;a&quot;&amp;&#39;b&#39;.txt"));
        assert!(!html.contains("<script>\"a\""));
        assert!(html.contains("href=\"/s/tok123/f/0\""));
        assert!(html.contains("2.0 KiB"));
        assert!(html.contains("Send files back"));
        let no_upload = landing_html(
            "tok123",
            &files,
            false,
            super::now_unix_s() + 600,
            QrPermissions::default(),
        );
        assert!(!no_upload.contains("Send files back"));
        // No permissions: no file cards, no upload, no input pad.
        let none = landing_html(
            "tok123",
            &files,
            true,
            super::now_unix_s() + 600,
            QrPermissions {
                file_sharing: false,
                public_files: false,
                input_device: false,
            },
        );
        assert!(!none.contains("/f/0") && !none.contains("Send files back"));
        assert!(!none.contains("Control this computer"));
        assert!(none.contains("Nothing is shared"));
        // Input permission shows touchpad + presentation remote.
        let input = landing_html(
            "tok123",
            &files,
            true,
            super::now_unix_s() + 600,
            QrPermissions {
                file_sharing: false,
                public_files: false,
                input_device: true,
            },
        );
        assert!(input.contains("Control this computer"));
        assert!(input.contains("Presentation"));
        assert!(input.contains("data-key=\"pagedown\""));
        assert!(!input.contains("/f/0"));
        assert_eq!(html_escape("a<b>&\"'"), "a&lt;b&gt;&amp;&quot;&#39;");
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
                permissions: QrPermissions::default(),
                connected_at_unix_s: 1,
                input_times: std::collections::VecDeque::new(),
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
        assert!(!info.requires_pin && info.pin.is_none());
        assert!(!info.approval_required && info.allow_upload);
        assert!(info.received_files.is_empty() && info.pending_count == 0);
        assert!(!info.bucket && info.public_file_count == 0 && !info.allow_input);
        assert_eq!(info.default_permissions, QrPermissions::default());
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
        assert!(info.requires_pin);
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
        assert!(info.approval_required);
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
        assert_eq!(pending[0].default_permissions, QrPermissions::default());
        assert!(!pending[0].allow_public_files && !pending[0].allow_input);
        assert_eq!(callbacks.load(Ordering::SeqCst), 1);
        assert_eq!(state.status().unwrap().pending_count, 1);

        let status = http_get(port, &format!("{share_path}/status"), None, IPHONE_UA);
        assert!(status.contains("\"pending\""), "{status}");
        let direct = http_get(port, &format!("{share_path}/f/0"), None, IPHONE_UA);
        assert!(direct.starts_with("HTTP/1.1 401"), "{direct}");

        assert!(state.respond(pending[0].id, true, None));
        assert!(!state.respond(pending[0].id, true, None)); // already answered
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
        assert!(state.respond(pending[0].id, false, None));

        let status = http_get(port, &format!("{share_path}/status"), None, IPHONE_UA);
        assert!(status.contains("\"denied\""), "{status}");
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        assert!(landing.starts_with("HTTP/1.1 403"), "{landing}");
        assert!(landing.contains("declined"));
        // No new pending request from the denied device.
        assert!(state.pending_requests().is_empty());
        assert_eq!(state.status().unwrap().pending_count, 0);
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
    #[derive(Default)]
    struct RecordingSink {
        events: Mutex<Vec<QrInputEvent>>,
        releases: AtomicUsize,
    }

    impl QrInputSink for RecordingSink {
        fn input(&self, event: &QrInputEvent) -> Result<(), String> {
            self.events.lock().unwrap().push(event.clone());
            Ok(())
        }
        fn release_all(&self) -> Result<(), String> {
            self.releases.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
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
    fn permissions_clamp_to_bucket_and_input_ceilings() {
        let all = QrPermissions {
            file_sharing: true,
            public_files: true,
            input_device: true,
        };
        assert_eq!(all.clamped(true, true), all);
        assert_eq!(
            all.clamped(false, false),
            QrPermissions {
                file_sharing: true,
                public_files: false,
                input_device: false,
            }
        );
        assert!(!QrPermissions::default().input_device);
        assert!(!QrPermissions::default().public_files);
    }

    #[test]
    fn parse_input_form_clamps_caps_and_whitelists() {
        assert_eq!(
            parse_input_form("type=move&dx=99999&dy=-99999").unwrap(),
            QrInputEvent::Move { dx: 500, dy: -500 }
        );
        assert_eq!(
            parse_input_form("type=scroll&dy=99").unwrap(),
            QrInputEvent::Scroll { dx: 0, dy: 20 }
        );
        assert_eq!(
            parse_input_form("type=click&button=right").unwrap(),
            QrInputEvent::Click {
                button: QrMouseButton::Right
            }
        );
        let long = format!("type=text&text={}", "a".repeat(250));
        match parse_input_form(&long).unwrap() {
            QrInputEvent::Text(text) => assert_eq!(text.chars().count(), 200),
            other => panic!("expected text, got {other:?}"),
        }
        assert_eq!(
            parse_input_form("type=text&text=hi+there%21").unwrap(),
            QrInputEvent::Text("hi there!".to_owned())
        );
        for (body, key) in [
            ("type=key&key=enter", QrSpecialKey::Enter),
            ("type=key&key=backspace", QrSpecialKey::Backspace),
            ("type=key&key=escape", QrSpecialKey::Escape),
            ("type=key&key=tab", QrSpecialKey::Tab),
            ("type=key&key=up", QrSpecialKey::ArrowUp),
            ("type=key&key=pageup", QrSpecialKey::PageUp),
            ("type=key&key=pagedown", QrSpecialKey::PageDown),
            ("type=key&key=f5", QrSpecialKey::F5),
            ("type=key&key=b", QrSpecialKey::KeyB),
        ] {
            assert_eq!(parse_input_form(body).unwrap(), QrInputEvent::Key(key));
        }
        for bad in [
            "type=key&key=ctrl",
            "type=key&key=f4",
            "type=click&button=middle",
            "type=text&text=",
            "type=move&dx=abc",
            "type=teleport",
            "",
        ] {
            assert!(parse_input_form(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn input_rate_limit_is_per_session_window() {
        let mut session = Session {
            ip: "127.0.0.1".to_owned(),
            ua_hash: 1,
            public_id: "abcd1234".to_owned(),
            device: "iPhone".to_owned(),
            browser: "Safari".to_owned(),
            permissions: QrPermissions::default(),
            connected_at_unix_s: 1,
            input_times: std::collections::VecDeque::new(),
        };
        let now = std::time::Instant::now();
        for _ in 0..120 {
            assert!(check_input_rate(&mut session, now));
        }
        assert!(!check_input_rate(&mut session, now));
        // Window slides: a second later events flow again.
        assert!(check_input_rate(
            &mut session,
            now + Duration::from_millis(1001)
        ));
    }

    #[test]
    fn bucket_approval_clamps_grants_and_revoke_reasks() {
        let path = temp_file("bucket", "public.txt", b"public data");
        let state = QrShareState::default();
        let audit = Arc::new(Mutex::new(Vec::new()));
        let mut opts = options("bucket");
        opts.bucket = true;
        opts.approval_required = true;
        // Input ceiling OFF: host toggle must be clamped away.
        opts.allow_input = false;
        let sink = Arc::new(RecordingSink::default());
        opts.input_sink = Some(sink.clone());
        let audit_log = Arc::clone(&audit);
        opts.on_event = Some(Arc::new(move |event| {
            audit_log.lock().unwrap().push(event);
        }));
        let info = state
            .start(&[path.to_string_lossy().into_owned()], opts)
            .unwrap();
        assert!(info.bucket && info.public_file_count == 1 && !info.allow_input);
        let (port, share_path) = port_and_path(&info.url);

        let _ = http_get(port, &share_path, None, IPHONE_UA);
        let pending = state.pending_requests();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].allow_public_files && !pending[0].allow_input);
        // Host grants public-only and tries to grant input too.
        assert!(state.respond(
            pending[0].id,
            true,
            Some(QrPermissions {
                file_sharing: false,
                public_files: true,
                input_device: true,
            })
        ));
        let status = http_get(port, &format!("{share_path}/status"), None, IPHONE_UA);
        let cookie = session_cookie(&status);

        // Session listed with clamped permissions, opaque id.
        let live = state.status().unwrap();
        assert_eq!(live.sessions.len(), 1);
        assert_eq!(live.sessions[0].device, "iPhone");
        assert_eq!(
            live.sessions[0].permissions,
            QrPermissions {
                file_sharing: false,
                public_files: true,
                input_device: false,
            }
        );
        assert_eq!(live.sessions[0].id.len(), 8);
        assert!(!cookie.contains(&live.sessions[0].id));

        let landing = http_get(port, &share_path, Some(&cookie), IPHONE_UA);
        assert!(landing.contains("Public files"), "{landing}");
        assert!(!landing.contains("Send files back"));
        assert!(!landing.contains("Control this computer"));
        let file = http_get(port, &format!("{share_path}/f/0"), Some(&cookie), IPHONE_UA);
        assert!(file.ends_with("public data"), "{file}");
        // Public is read-only: upload needs file_sharing.
        let upload = http(
            port,
            &format!(
                "POST {share_path}/upload?name=x.txt HTTP/1.1\r\nHost: x\r\n\
                 User-Agent: {IPHONE_UA}\r\nCookie: {cookie}\r\n\
                 Content-Length: 1\r\n\r\nx"
            ),
        );
        assert!(upload.starts_with("HTTP/1.1 403"), "{upload}");
        // Clamped input: endpoint refuses, sink untouched.
        let input = http_post_form(
            port,
            &format!("{share_path}/input"),
            Some(&cookie),
            "type=click&button=left",
        );
        assert!(input.starts_with("HTTP/1.1 403"), "{input}");
        assert!(sink.events.lock().unwrap().is_empty());

        // Revoke: session dies, device must re-ask (not denied).
        assert!(state.revoke_session(&live.sessions[0].id));
        assert!(!state.revoke_session(&live.sessions[0].id));
        assert!(state.status().unwrap().sessions.is_empty());
        let file = http_get(port, &format!("{share_path}/f/0"), Some(&cookie), IPHONE_UA);
        assert!(file.starts_with("HTTP/1.1 401"), "{file}");
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        assert!(landing.contains("Waiting for approval"), "{landing}");
        assert_eq!(state.pending_requests().len(), 1);

        assert!(state.stop());
        let events = audit.lock().unwrap();
        assert!(matches!(
            events[0],
            QrAuditEvent::ShareStarted {
                bucket: true,
                file_count: 1,
                public_file_count: 1
            }
        ));
        assert!(events.iter().any(|e| matches!(
            e,
            QrAuditEvent::ApprovalGranted { permissions, .. }
                if permissions.public_files && !permissions.input_device
        )));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, QrAuditEvent::Revoked { .. }))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, QrAuditEvent::ShareStopped))
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, QrAuditEvent::InputEnabled { .. }))
        );
    }

    #[test]
    fn bucket_files_need_public_permission_and_regular_need_file_sharing() {
        let path = temp_file("gating", "a.txt", b"data");
        let raw = path.to_string_lossy().into_owned();
        // Bucket, approval off, defaults do NOT include public:
        // nothing downloadable.
        let state = QrShareState::default();
        let mut opts = options("gating");
        opts.bucket = true;
        let info = state.start(std::slice::from_ref(&raw), opts).unwrap();
        let (port, share_path) = port_and_path(&info.url);
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        // No public section and no download link (the default
        // file-sharing upload section may still show).
        assert!(!landing.contains("Public files"), "{landing}");
        assert!(!landing.contains("/f/0"), "{landing}");
        let cookie = session_cookie(&landing);
        let file = http_get(port, &format!("{share_path}/f/0"), Some(&cookie), IPHONE_UA);
        assert!(file.starts_with("HTTP/1.1 403"), "{file}");
        assert!(state.stop());

        // Bucket with host-chosen public default: downloadable,
        // still no upload (file_sharing off in defaults here).
        let mut opts = options("gating");
        opts.bucket = true;
        opts.default_permissions = QrPermissions {
            file_sharing: false,
            public_files: true,
            input_device: false,
        };
        let info = state.start(std::slice::from_ref(&raw), opts).unwrap();
        assert!(info.default_permissions.public_files);
        let (port, share_path) = port_and_path(&info.url);
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        assert!(landing.contains("Public files"), "{landing}");
        let cookie = session_cookie(&landing);
        let file = http_get(port, &format!("{share_path}/f/0"), Some(&cookie), IPHONE_UA);
        assert!(file.ends_with("data"), "{file}");
        assert!(state.stop());

        // Regular share: defaults claiming public+input clamp off
        // (not a bucket, ceiling off); file_sharing still works.
        let mut opts = options("gating");
        opts.default_permissions = QrPermissions {
            file_sharing: true,
            public_files: true,
            input_device: true,
        };
        let info = state.start(&[raw], opts).unwrap();
        assert!(!info.bucket && info.public_file_count == 0);
        assert_eq!(
            info.default_permissions,
            QrPermissions {
                file_sharing: true,
                public_files: false,
                input_device: false,
            }
        );
        let (port, share_path) = port_and_path(&info.url);
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        assert!(landing.contains("Shared files"), "{landing}");
        assert!(!landing.contains("Control this computer"));
        let cookie = session_cookie(&landing);
        let file = http_get(port, &format!("{share_path}/f/0"), Some(&cookie), IPHONE_UA);
        assert!(file.ends_with("data"), "{file}");
        assert!(state.stop());
    }

    #[test]
    fn input_session_reaches_sink_and_stop_releases() {
        let path = temp_file("input", "a.txt", b"a");
        let state = QrShareState::default();
        let sink = Arc::new(RecordingSink::default());
        let audit = Arc::new(Mutex::new(Vec::new()));
        let mut opts = options("input");
        opts.allow_input = true;
        opts.default_permissions = QrPermissions {
            file_sharing: true,
            public_files: false,
            input_device: true,
        };
        opts.input_sink = Some(sink.clone());
        let audit_log = Arc::clone(&audit);
        opts.on_event = Some(Arc::new(move |event| {
            audit_log.lock().unwrap().push(event);
        }));
        let info = state
            .start(&[path.to_string_lossy().into_owned()], opts)
            .unwrap();
        assert!(info.allow_input && info.default_permissions.input_device);
        let (port, share_path) = port_and_path(&info.url);
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        assert!(landing.contains("Control this computer"), "{landing}");
        assert!(landing.contains("Presentation"), "{landing}");
        let cookie = session_cookie(&landing);

        for body in [
            "type=move&dx=10&dy=-4",
            "type=click&button=left",
            "type=click&button=right",
            "type=scroll&dy=-3",
            "type=text&text=Hello",
            "type=key&key=pagedown",
            "type=key&key=f5",
            "type=key&key=b",
        ] {
            let response =
                http_post_form(port, &format!("{share_path}/input"), Some(&cookie), body);
            assert!(response.starts_with("HTTP/1.1 200"), "{body}: {response}");
        }
        assert_eq!(
            *sink.events.lock().unwrap(),
            [
                QrInputEvent::Move { dx: 10, dy: -4 },
                QrInputEvent::Click {
                    button: QrMouseButton::Left
                },
                QrInputEvent::Click {
                    button: QrMouseButton::Right
                },
                QrInputEvent::Scroll { dx: 0, dy: -3 },
                QrInputEvent::Text("Hello".to_owned()),
                QrInputEvent::Key(QrSpecialKey::PageDown),
                QrInputEvent::Key(QrSpecialKey::F5),
                QrInputEvent::Key(QrSpecialKey::KeyB),
            ]
        );
        // Bad key and missing session never reach the sink.
        let bad = http_post_form(
            port,
            &format!("{share_path}/input"),
            Some(&cookie),
            "type=key&key=ctrl",
        );
        assert!(bad.starts_with("HTTP/1.1 400"), "{bad}");
        let anon = http_post_form(port, &format!("{share_path}/input"), None, "type=move&dx=1");
        assert!(anon.starts_with("HTTP/1.1 401"), "{anon}");
        assert_eq!(sink.events.lock().unwrap().len(), 8);

        assert!(state.stop());
        assert_eq!(sink.releases.load(Ordering::SeqCst), 1);
        let events = audit.lock().unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, QrAuditEvent::InputEnabled { .. }))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, QrAuditEvent::ShareStopped))
        );
    }

    #[test]
    fn input_without_permission_or_sink_is_refused_cleanly() {
        let path = temp_file("input-off", "a.txt", b"a");
        let raw = path.to_string_lossy().into_owned();
        // Ceiling on, sink present, but session not granted input.
        let state = QrShareState::default();
        let sink = Arc::new(RecordingSink::default());
        let mut opts = options("input-off");
        opts.allow_input = true;
        opts.input_sink = Some(sink.clone());
        let info = state.start(std::slice::from_ref(&raw), opts).unwrap();
        let (port, share_path) = port_and_path(&info.url);
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        let cookie = session_cookie(&landing);
        let response = http_post_form(
            port,
            &format!("{share_path}/input"),
            Some(&cookie),
            "type=move&dx=5&dy=5",
        );
        assert!(response.starts_with("HTTP/1.1 403"), "{response}");
        assert!(sink.events.lock().unwrap().is_empty());
        assert!(state.stop());

        // Input granted but no sink (unsupported platform): clear
        // 503 to the phone, share keeps working.
        let mut opts = options("input-off");
        opts.allow_input = true;
        opts.default_permissions.input_device = true;
        let info = state.start(&[raw], opts).unwrap();
        let (port, share_path) = port_and_path(&info.url);
        let landing = http_get(port, &share_path, None, IPHONE_UA);
        let cookie = session_cookie(&landing);
        let response = http_post_form(
            port,
            &format!("{share_path}/input"),
            Some(&cookie),
            "type=move&dx=5&dy=5",
        );
        assert!(response.starts_with("HTTP/1.1 503"), "{response}");
        assert!(response.contains("not available on this computer"));
        assert!(state.stop());
    }

    #[test]
    fn expiry_releases_input_and_audits_once() {
        let path = temp_file("expiry-audit", "a.txt", b"a");
        let state = QrShareState::default();
        let sink = Arc::new(RecordingSink::default());
        let audit = Arc::new(Mutex::new(Vec::new()));
        let mut opts = options("expiry-audit");
        opts.ttl = Duration::from_millis(80);
        opts.allow_input = true;
        opts.default_permissions.input_device = true;
        opts.input_sink = Some(sink.clone());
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
        assert_eq!(sink.releases.load(Ordering::SeqCst), 1);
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
}
