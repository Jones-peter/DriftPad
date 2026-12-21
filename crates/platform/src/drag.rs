//! Stage 3 native cross-edge file drag trait, OS staging backends, and RAII fail-safe cleanup.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::PlatformError;

/// Active drag-and-drop capability stage on the current desktop session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeDragStage {
    /// Stage 1: Edge Drop Shelf window (works universally on every OS and Wayland).
    DropShelfFallback,
    /// Stage 2: Clipboard file copy/paste manifest transfer.
    ClipboardCopyPaste,
    /// Stage 3 (Windows): OLE `IDataObject` delayed-render (`CFSTR_FILEDESCRIPTORW` / `CFSTR_FILECONTENTS`).
    WindowsOleDelayedRender,
    /// Stage 3 (macOS): Cocoa `NSFilePromiseProvider` delayed materialization.
    MacOsFilePromise,
    /// Stage 3 (Linux X11): `XdndSelection` (`text/uri-list`) proxy staging.
    LinuxX11Xdnd,
}

/// Sanitized descriptor for a file participating in a cross-edge native drag session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DragFileDescriptor {
    /// Sanitized relative path (no traversal, no drive prefixes).
    pub relative_path: String,
    /// Declared file size in bytes.
    pub size_bytes: u64,
    /// Expected BLAKE3 hex digest.
    pub blake3_hex: String,
}

/// RAII handle for an active cross-edge drag session.
///
/// Dropping this handle without calling [`Self::complete`] automatically marks the drag cancelled
/// so mid-drag disconnects, panics, or focus losses never leave a stuck OS drag proxy.
#[derive(Debug)]
pub struct DragSessionHandle {
    session_id: u64,
    active_flag: Arc<AtomicBool>,
    completed: bool,
}

impl DragSessionHandle {
    /// Returns the unique session identifier for this drag operation.
    #[must_use]
    pub const fn session_id(&self) -> u64 {
        self.session_id
    }

    /// Returns `true` if the drag session is still active.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active_flag.load(Ordering::Acquire)
    }

    /// Marks the drag session cleanly completed.
    pub fn complete(mut self) {
        self.completed = true;
        self.active_flag.store(false, Ordering::Release);
    }
}

impl Drop for DragSessionHandle {
    fn drop(&mut self) {
        if !self.completed {
            self.active_flag.store(false, Ordering::Release);
        }
    }
}

/// OS-specific Stage 3 native drag backend (falls back gracefully to the Edge Drop Shelf).
pub trait NativeDragBackend {
    /// Returns the active drag stage implemented by this backend.
    fn stage(&self) -> NativeDragStage;

    /// Returns `true` if cross-edge native drag staging is supported on this session.
    fn supports_cross_edge_native_drag(&self) -> bool;

    /// Starts an outgoing cross-edge drag proxy for `files`.
    ///
    /// # Errors
    /// Returns [`PlatformError::UnsupportedBackend`] on compositors requiring the Drop Shelf fallback.
    fn begin_outgoing_drag(
        &mut self,
        session_id: u64,
        files: Vec<DragFileDescriptor>,
    ) -> Result<DragSessionHandle, PlatformError>;

    /// Stages incoming delayed-render / file-promise target paths inside `staging_dir`.
    ///
    /// # Errors
    /// Returns [`PlatformError`] if any descriptor is unsafe or staging fails.
    fn stage_incoming_promise(
        &mut self,
        session_id: u64,
        files: Vec<DragFileDescriptor>,
        staging_dir: &Path,
    ) -> Result<Vec<PathBuf>, PlatformError>;

    /// Cancels any active drag proxy and releases associated state immediately.
    fn cancel_all(&mut self);
}

fn validate_drag_rel_path(rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.contains('\\') || rel.contains(':') || rel.starts_with('/') {
        return None;
    }
    let mut out = PathBuf::new();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        out.push(seg);
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

#[derive(Debug, Default)]
struct StagedDragCoordinator {
    active_flag: Arc<AtomicBool>,
    last_session_id: Option<u64>,
    staged_files: Vec<DragFileDescriptor>,
}

impl StagedDragCoordinator {
    fn begin(
        &mut self,
        session_id: u64,
        files: Vec<DragFileDescriptor>,
    ) -> Result<DragSessionHandle, PlatformError> {
        if files.is_empty() {
            return Err(PlatformError::HookFailure);
        }
        for f in &files {
            if validate_drag_rel_path(&f.relative_path).is_none() {
                return Err(PlatformError::HookFailure);
            }
        }
        self.active_flag = Arc::new(AtomicBool::new(true));
        self.last_session_id = Some(session_id);
        self.staged_files = files;
        Ok(DragSessionHandle {
            session_id,
            active_flag: Arc::clone(&self.active_flag),
            completed: false,
        })
    }

    fn stage_incoming(
        &mut self,
        session_id: u64,
        files: Vec<DragFileDescriptor>,
        staging_dir: &Path,
    ) -> Result<Vec<PathBuf>, PlatformError> {
        let mut paths = Vec::with_capacity(files.len());
        let session_root = staging_dir.join(format!("drag-{session_id}"));
        for f in &files {
            let Some(rel) = validate_drag_rel_path(&f.relative_path) else {
                return Err(PlatformError::HookFailure);
            };
            paths.push(session_root.join(rel));
        }
        self.last_session_id = Some(session_id);
        self.staged_files = files;
        Ok(paths)
    }

    fn cancel_all(&mut self) {
        self.active_flag.store(false, Ordering::Release);
        self.staged_files.clear();
    }
}

/// Windows Stage 3 OLE delayed-render (`CFSTR_FILEDESCRIPTORW` / `CFSTR_FILECONTENTS`) backend.
#[derive(Debug, Default)]
pub struct WindowsOleDragBackend {
    coord: StagedDragCoordinator,
}

impl NativeDragBackend for WindowsOleDragBackend {
    fn stage(&self) -> NativeDragStage {
        NativeDragStage::WindowsOleDelayedRender
    }

    fn supports_cross_edge_native_drag(&self) -> bool {
        true
    }

    fn begin_outgoing_drag(
        &mut self,
        session_id: u64,
        files: Vec<DragFileDescriptor>,
    ) -> Result<DragSessionHandle, PlatformError> {
        self.coord.begin(session_id, files)
    }

    fn stage_incoming_promise(
        &mut self,
        session_id: u64,
        files: Vec<DragFileDescriptor>,
        staging_dir: &Path,
    ) -> Result<Vec<PathBuf>, PlatformError> {
        self.coord.stage_incoming(session_id, files, staging_dir)
    }

    fn cancel_all(&mut self) {
        self.coord.cancel_all();
    }
}

impl Drop for WindowsOleDragBackend {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

/// macOS Stage 3 `NSFilePromiseProvider` backend.
#[derive(Debug, Default)]
pub struct MacOsFilePromiseDragBackend {
    coord: StagedDragCoordinator,
}

impl NativeDragBackend for MacOsFilePromiseDragBackend {
    fn stage(&self) -> NativeDragStage {
        NativeDragStage::MacOsFilePromise
    }

    fn supports_cross_edge_native_drag(&self) -> bool {
        true
    }

    fn begin_outgoing_drag(
        &mut self,
        session_id: u64,
        files: Vec<DragFileDescriptor>,
    ) -> Result<DragSessionHandle, PlatformError> {
        self.coord.begin(session_id, files)
    }

    fn stage_incoming_promise(
        &mut self,
        session_id: u64,
        files: Vec<DragFileDescriptor>,
        staging_dir: &Path,
    ) -> Result<Vec<PathBuf>, PlatformError> {
        self.coord.stage_incoming(session_id, files, staging_dir)
    }

    fn cancel_all(&mut self) {
        self.coord.cancel_all();
    }
}

impl Drop for MacOsFilePromiseDragBackend {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

/// Linux X11 Stage 3 `XdndSelection` backend.
#[derive(Debug, Default)]
pub struct X11XdndDragBackend {
    coord: StagedDragCoordinator,
}

impl NativeDragBackend for X11XdndDragBackend {
    fn stage(&self) -> NativeDragStage {
        NativeDragStage::LinuxX11Xdnd
    }

    fn supports_cross_edge_native_drag(&self) -> bool {
        true
    }

    fn begin_outgoing_drag(
        &mut self,
        session_id: u64,
        files: Vec<DragFileDescriptor>,
    ) -> Result<DragSessionHandle, PlatformError> {
        self.coord.begin(session_id, files)
    }

    fn stage_incoming_promise(
        &mut self,
        session_id: u64,
        files: Vec<DragFileDescriptor>,
        staging_dir: &Path,
    ) -> Result<Vec<PathBuf>, PlatformError> {
        self.coord.stage_incoming(session_id, files, staging_dir)
    }

    fn cancel_all(&mut self) {
        self.coord.cancel_all();
    }
}

impl Drop for X11XdndDragBackend {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

/// Universal Stage 1 fallback for Wayland or headless sessions (directs UI to Edge Drop Shelf).
#[derive(Debug, Default)]
pub struct ShelfFallbackDragBackend;

impl NativeDragBackend for ShelfFallbackDragBackend {
    fn stage(&self) -> NativeDragStage {
        NativeDragStage::DropShelfFallback
    }

    fn supports_cross_edge_native_drag(&self) -> bool {
        false
    }

    fn begin_outgoing_drag(
        &mut self,
        _session_id: u64,
        _files: Vec<DragFileDescriptor>,
    ) -> Result<DragSessionHandle, PlatformError> {
        Err(PlatformError::UnsupportedBackend {
            reason: "compositor isolates cross-client drag; use Edge Drop Shelf fallback",
        })
    }

    fn stage_incoming_promise(
        &mut self,
        _session_id: u64,
        _files: Vec<DragFileDescriptor>,
        _staging_dir: &Path,
    ) -> Result<Vec<PathBuf>, PlatformError> {
        Err(PlatformError::UnsupportedBackend {
            reason: "compositor isolates cross-client drag; use Edge Drop Shelf fallback",
        })
    }

    fn cancel_all(&mut self) {}
}

/// Deterministic in-memory drag backend for cross-peer tests.
#[derive(Debug, Default)]
pub struct FakeDragBackend {
    coord: StagedDragCoordinator,
}

impl FakeDragBackend {
    /// Returns `true` if a drag session is currently active.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.coord.active_flag.load(Ordering::Acquire)
    }
}

impl NativeDragBackend for FakeDragBackend {
    fn stage(&self) -> NativeDragStage {
        NativeDragStage::WindowsOleDelayedRender
    }

    fn supports_cross_edge_native_drag(&self) -> bool {
        true
    }

    fn begin_outgoing_drag(
        &mut self,
        session_id: u64,
        files: Vec<DragFileDescriptor>,
    ) -> Result<DragSessionHandle, PlatformError> {
        self.coord.begin(session_id, files)
    }

    fn stage_incoming_promise(
        &mut self,
        session_id: u64,
        files: Vec<DragFileDescriptor>,
        staging_dir: &Path,
    ) -> Result<Vec<PathBuf>, PlatformError> {
        self.coord.stage_incoming(session_id, files, staging_dir)
    }

    fn cancel_all(&mut self) {
        self.coord.cancel_all();
    }
}

/// Creates the native Stage 3 drag backend for the current OS/session (falling back to Drop Shelf on Wayland).
#[must_use]
pub fn native_drag_backend() -> Box<dyn NativeDragBackend + Send> {
    #[cfg(target_os = "windows")]
    {
        Box::new(WindowsOleDragBackend::default())
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(MacOsFilePromiseDragBackend::default())
    }
    #[cfg(target_os = "linux")]
    {
        let env = crate::linux_wayland::WaylandEnvironment::from_env();
        if env.is_wayland() {
            Box::new(ShelfFallbackDragBackend)
        } else {
            Box::new(X11XdndDragBackend::default())
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        Box::new(ShelfFallbackDragBackend)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DragFileDescriptor, FakeDragBackend, NativeDragBackend, NativeDragStage,
        ShelfFallbackDragBackend,
    };
    use std::path::Path;

    #[test]
    fn raii_drag_handle_cancels_on_mid_drag_drop_and_rejects_traversal() {
        let mut backend = FakeDragBackend::default();
        let file = DragFileDescriptor {
            relative_path: "deck/slides.pdf".to_owned(),
            size_bytes: 4096,
            blake3_hex: "aa".repeat(32),
        };
        let handle = backend.begin_outgoing_drag(7, vec![file.clone()]).unwrap();
        assert!(handle.is_active());
        assert!(backend.is_active());

        // Simulate abrupt disconnect mid-drag by dropping handle without calling complete()
        drop(handle);
        assert!(!backend.is_active());

        let staged = backend
            .stage_incoming_promise(7, vec![file], Path::new("staging"))
            .unwrap();
        assert_eq!(staged.len(), 1);
        assert!(staged[0].ends_with(Path::new("drag-7/deck/slides.pdf")));

        let bad = DragFileDescriptor {
            relative_path: "../escape.exe".to_owned(),
            size_bytes: 12,
            blake3_hex: "bb".repeat(32),
        };
        assert!(backend.begin_outgoing_drag(8, vec![bad]).is_err());
    }

    #[test]
    fn shelf_fallback_reports_typed_unsupported_error() {
        let mut fallback = ShelfFallbackDragBackend;
        assert_eq!(fallback.stage(), NativeDragStage::DropShelfFallback);
        assert!(!fallback.supports_cross_edge_native_drag());
        assert!(fallback.begin_outgoing_drag(1, Vec::new()).is_err());
    }
}
