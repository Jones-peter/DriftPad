//! Cross-OS managed policy loading (`policy.json` and Windows Group Policy Registry).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Origin of the active managed organization policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PolicySource {
    /// No managed policy is active.
    #[default]
    None,
    /// Loaded from a local or system `policy.json` file.
    PolicyFile,
    /// Loaded from Windows Registry (`SOFTWARE\Policies\Driftpad`).
    WindowsRegistry,
    /// Merged from both policy file and Windows Registry (registry wins).
    Merged,
}

impl PolicySource {
    /// Returns the stable snake_case identifier for this policy source.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::PolicyFile => "policy_file",
            Self::WindowsRegistry => "windows_registry",
            Self::Merged => "merged",
        }
    }
}

/// Offline enterprise / organization managed policy that locks selected Driftpad settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ManagedPolicy {
    /// Source of the active policy (`"none"`, `"policy_file"`, `"windows_registry"`, `"merged"`).
    pub source: String,
    /// Locked clipboard sync direction (`"off"`, `"send_only"`, `"receive_only"`, `"bidirectional"`).
    pub clipboard_direction: Option<String>,
    /// Locked maximum clipboard payload size in MiB.
    pub clipboard_max_mb: Option<u32>,
    /// Locked file transfer direction (`"off"`, `"send_only"`, `"receive_only"`, `"bidirectional"`).
    pub file_transfer_direction: Option<String>,
    /// Locked maximum single-file transfer size in MiB (`0` = unlimited).
    pub max_file_mb: Option<u32>,
    /// Case-insensitive blocked file extensions (without leading dot, e.g. `["exe", "bat"]`).
    pub blocked_extensions: Option<Vec<String>>,
    /// If `Some(true)`, disables LAN mDNS discovery and locks the toggle off.
    pub disable_discovery: Option<bool>,
    /// Optional allow-list of permitted peer IDs (32-char hex) or full 64-char BLAKE3 fingerprints.
    pub allowed_peer_ids: Option<Vec<String>>,
    /// If `Some(true)`, locks local audit logging enabled.
    pub require_audit_log: Option<bool>,
    /// Locked automatic clipboard-files opt-in (`Some(false)` forbids it).
    pub clipboard_files_enabled: Option<bool>,
    /// Locked clipboard-files batch size cap in MiB.
    pub clipboard_files_max_mb: Option<u32>,
    /// Locked cross-edge file drag opt-in (`Some(false)` forbids it).
    pub edge_drag_enabled: Option<bool>,
    /// Locked screen/wallpaper preview sharing opt-in (`Some(false)` forbids it).
    pub screen_preview_enabled: Option<bool>,
}

impl ManagedPolicy {
    /// Normalizes string fields (directions, extensions, allow-listed peer IDs) in place.
    pub fn normalize(&mut self) {
        if self.source.is_empty() {
            self.source = PolicySource::None.as_str().to_owned();
        }
        if let Some(exts) = &mut self.blocked_extensions {
            *exts = exts
                .iter()
                .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
        }
        if let Some(ids) = &mut self.allowed_peer_ids {
            *ids = ids
                .iter()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
        }
    }

    /// Loads a `ManagedPolicy` from a JSON file if it exists.
    ///
    /// # Errors
    /// Returns an error string if the file exists but cannot be read or parsed as JSON.
    pub fn from_json_file(path: &Path) -> Result<Option<Self>, String> {
        if !path.exists() {
            return Ok(None);
        }
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read policy file {}: {e}", path.display()))?;
        let mut parsed: Self = serde_json::from_str(&raw)
            .map_err(|e| format!("failed to parse policy file {}: {e}", path.display()))?;
        parsed.source = PolicySource::PolicyFile.as_str().to_owned();
        parsed.normalize();
        Ok(Some(parsed))
    }

    /// Returns `true` if at least one setting is locked by this managed policy.
    #[must_use]
    pub fn is_active(&self) -> bool {
        !self.locked_setting_keys().is_empty()
    }

    /// Overlays `higher` onto `self`; any `Some(...)` field in `higher` takes precedence.
    pub fn merge_higher_priority(&mut self, mut higher: Self) {
        higher.normalize();
        let self_had_locks = self.is_active();
        let higher_has_locks = higher.is_active();

        if higher.clipboard_direction.is_some() {
            self.clipboard_direction = higher.clipboard_direction;
        }
        if higher.clipboard_max_mb.is_some() {
            self.clipboard_max_mb = higher.clipboard_max_mb;
        }
        if higher.file_transfer_direction.is_some() {
            self.file_transfer_direction = higher.file_transfer_direction;
        }
        if higher.max_file_mb.is_some() {
            self.max_file_mb = higher.max_file_mb;
        }
        if higher.blocked_extensions.is_some() {
            self.blocked_extensions = higher.blocked_extensions;
        }
        if higher.disable_discovery.is_some() {
            self.disable_discovery = higher.disable_discovery;
        }
        if higher.allowed_peer_ids.is_some() {
            self.allowed_peer_ids = higher.allowed_peer_ids;
        }
        if higher.require_audit_log.is_some() {
            self.require_audit_log = higher.require_audit_log;
        }
        if higher.clipboard_files_enabled.is_some() {
            self.clipboard_files_enabled = higher.clipboard_files_enabled;
        }
        if higher.clipboard_files_max_mb.is_some() {
            self.clipboard_files_max_mb = higher.clipboard_files_max_mb;
        }
        if higher.edge_drag_enabled.is_some() {
            self.edge_drag_enabled = higher.edge_drag_enabled;
        }
        if higher.screen_preview_enabled.is_some() {
            self.screen_preview_enabled = higher.screen_preview_enabled;
        }

        if self_had_locks && higher_has_locks && self.source != higher.source {
            self.source = PolicySource::Merged.as_str().to_owned();
        } else if higher_has_locks {
            self.source = higher.source;
        }
        self.normalize();
    }

    /// Returns the list of Desktop UI / Daemon setting keys locked by this policy.
    #[must_use]
    pub fn locked_setting_keys(&self) -> Vec<String> {
        let mut keys = Vec::new();
        if self.clipboard_direction.is_some() {
            keys.push("clipboard_direction".to_owned());
        }
        if self.clipboard_max_mb.is_some() {
            keys.push("clipboard_max_mb".to_owned());
        }
        if self.file_transfer_direction.is_some() {
            keys.push("file_transfer_direction".to_owned());
        }
        if self.max_file_mb.is_some() {
            keys.push("max_file_mb".to_owned());
        }
        if self.blocked_extensions.is_some() {
            keys.push("blocked_extensions".to_owned());
        }
        if self.disable_discovery == Some(true) {
            keys.push("lan_discovery_enabled".to_owned());
        }
        if self.allowed_peer_ids.is_some() {
            keys.push("allowed_peer_ids".to_owned());
        }
        if self.require_audit_log == Some(true) {
            keys.push("audit_export".to_owned());
        }
        if self.clipboard_files_enabled.is_some() {
            keys.push("clipboard_files_enabled".to_owned());
        }
        if self.clipboard_files_max_mb.is_some() {
            keys.push("clipboard_files_max_mb".to_owned());
        }
        if self.edge_drag_enabled.is_some() {
            keys.push("edge_drag_enabled".to_owned());
        }
        if self.screen_preview_enabled.is_some() {
            keys.push("screen_preview_enabled".to_owned());
        }
        keys
    }
}

/// Returns the standard OS-wide managed policy JSON file path.
#[must_use]
pub fn system_policy_file_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
            .join("Driftpad")
            .join("policy.json")
    }
    #[cfg(target_os = "macos")]
    {
        PathBuf::from("/Library/Application Support/Driftpad/policy.json")
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        PathBuf::from("/etc/driftpad/policy.json")
    }
}

/// Reads managed policy values from OS-native enterprise stores (Windows Registry on Windows).
#[must_use]
pub fn read_os_registry_policy() -> ManagedPolicy {
    #[cfg(target_os = "windows")]
    {
        windows_registry::read_windows_registry_policy()
    }
    #[cfg(not(target_os = "windows"))]
    {
        ManagedPolicy {
            source: PolicySource::None.as_str().to_owned(),
            ..ManagedPolicy::default()
        }
    }
}

/// Loads the effective managed policy by merging:
/// 1. `data_dir/policy.json` (lowest precedence, ideal for portable installs and tests)
/// 2. OS system policy file (`system_policy_file_path()`)
/// 3. Windows Group Policy Registry (`HKCU` then `HKLM`, highest precedence)
#[must_use]
pub fn load_effective_policy(data_dir: &Path) -> ManagedPolicy {
    let mut effective = ManagedPolicy {
        source: PolicySource::None.as_str().to_owned(),
        ..ManagedPolicy::default()
    };

    if let Ok(Some(local_policy)) = ManagedPolicy::from_json_file(&data_dir.join("policy.json")) {
        effective.merge_higher_priority(local_policy);
    }

    let sys_path = system_policy_file_path();
    if sys_path != data_dir.join("policy.json")
        && let Ok(Some(sys_policy)) = ManagedPolicy::from_json_file(&sys_path)
    {
        effective.merge_higher_priority(sys_policy);
    }

    let reg_policy = read_os_registry_policy();
    if reg_policy.is_active() {
        effective.merge_higher_priority(reg_policy);
    }

    effective
}

#[cfg(target_os = "windows")]
mod windows_registry {
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_SZ, REG_VALUE_TYPE,
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };

    use super::{ManagedPolicy, PolicySource};

    const POLICY_SUBKEY: &str = r"SOFTWARE\Policies\Driftpad";

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn query_reg_string(hkey: HKEY, name: &str) -> Option<String> {
        let wide_name = to_wide_null(name);
        let mut value_type: REG_VALUE_TYPE = 0;
        let mut buf_bytes = [0u8; 4096];
        let mut len: u32 = buf_bytes.len() as u32;

        #[allow(unsafe_code)]
        // SAFETY: `hkey` is an open registry key handle, `wide_name` is null-terminated UTF-16,
        // and `buf_bytes` has capacity `len` bytes.
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                wide_name.as_ptr(),
                null(),
                &mut value_type,
                buf_bytes.as_mut_ptr(),
                &mut len,
            )
        };
        if status != ERROR_SUCCESS || value_type != REG_SZ || len < 2 {
            return None;
        }
        let u16_len = (len as usize) / 2;
        let mut utf16 = Vec::with_capacity(u16_len);
        let (pairs, _) = buf_bytes[..(u16_len * 2)].as_chunks::<2>();
        for pair in pairs {
            utf16.push(u16::from_le_bytes(*pair));
        }
        while utf16.last() == Some(&0) {
            utf16.pop();
        }
        String::from_utf16(&utf16).ok()
    }

    fn query_reg_u32(hkey: HKEY, name: &str) -> Option<u32> {
        let wide_name = to_wide_null(name);
        let mut value_type: REG_VALUE_TYPE = 0;
        let mut out = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;

        #[allow(unsafe_code)]
        // SAFETY: `hkey` is an open registry key handle, `wide_name` is null-terminated UTF-16,
        // and `&mut out` is valid for 4 bytes.
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                wide_name.as_ptr(),
                null(),
                &mut value_type,
                (&mut out as *mut u32).cast::<u8>(),
                &mut len,
            )
        };
        if status != ERROR_SUCCESS || value_type != REG_DWORD || len != 4 {
            return None;
        }
        Some(out)
    }

    fn read_hive(root: HKEY) -> ManagedPolicy {
        let wide_subkey = to_wide_null(POLICY_SUBKEY);
        let mut hkey: HKEY = null_mut();

        #[allow(unsafe_code)]
        // SAFETY: `root` is a predefined HKEY constant and `wide_subkey` is null-terminated UTF-16.
        let status = unsafe { RegOpenKeyExW(root, wide_subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
        if status != ERROR_SUCCESS || hkey.is_null() {
            return ManagedPolicy {
                source: PolicySource::None.as_str().to_owned(),
                ..ManagedPolicy::default()
            };
        }

        let mut policy = ManagedPolicy {
            source: PolicySource::WindowsRegistry.as_str().to_owned(),
            clipboard_direction: query_reg_string(hkey, "ClipboardDirection"),
            clipboard_max_mb: query_reg_u32(hkey, "ClipboardMaxMb"),
            file_transfer_direction: query_reg_string(hkey, "FileTransferDirection"),
            max_file_mb: query_reg_u32(hkey, "MaxFileMb"),
            blocked_extensions: query_reg_string(hkey, "BlockedExtensions")
                .map(|s| s.split(',').map(str::to_owned).collect()),
            disable_discovery: query_reg_u32(hkey, "DisableDiscovery").map(|v| v != 0),
            allowed_peer_ids: query_reg_string(hkey, "AllowedPeerIds")
                .map(|s| s.split(',').map(str::to_owned).collect()),
            require_audit_log: query_reg_u32(hkey, "RequireAuditLog").map(|v| v != 0),
            clipboard_files_enabled: query_reg_u32(hkey, "ClipboardFilesEnabled").map(|v| v != 0),
            clipboard_files_max_mb: query_reg_u32(hkey, "ClipboardFilesMaxMb"),
            edge_drag_enabled: query_reg_u32(hkey, "EdgeDragEnabled").map(|v| v != 0),
            screen_preview_enabled: query_reg_u32(hkey, "ScreenPreviewEnabled").map(|v| v != 0),
        };

        #[allow(unsafe_code)]
        // SAFETY: `hkey` was successfully opened by `RegOpenKeyExW` above and is closed exactly once.
        unsafe {
            let _ = RegCloseKey(hkey);
        }

        policy.normalize();
        if !policy.is_active() {
            policy.source = PolicySource::None.as_str().to_owned();
        }
        policy
    }

    pub(super) fn read_windows_registry_policy() -> ManagedPolicy {
        let mut policy = read_hive(HKEY_CURRENT_USER);
        let hklm = read_hive(HKEY_LOCAL_MACHINE);
        if hklm.is_active() {
            policy.merge_higher_priority(hklm);
        }
        policy
    }
}

#[cfg(test)]
mod tests {
    use super::{ManagedPolicy, PolicySource};

    #[test]
    fn merges_policies_and_reports_locked_keys() {
        let mut base = ManagedPolicy {
            source: PolicySource::PolicyFile.as_str().to_owned(),
            clipboard_direction: Some("send_only".to_owned()),
            blocked_extensions: Some(vec![".EXE".to_owned(), "Bat".to_owned()]),
            ..ManagedPolicy::default()
        };
        base.normalize();
        assert_eq!(
            base.blocked_extensions.as_deref(),
            Some(&["exe".to_owned(), "bat".to_owned()][..])
        );

        let reg = ManagedPolicy {
            source: PolicySource::WindowsRegistry.as_str().to_owned(),
            clipboard_direction: Some("off".to_owned()),
            disable_discovery: Some(true),
            allowed_peer_ids: Some(vec!["AABBCCDD".to_owned()]),
            ..ManagedPolicy::default()
        };
        base.merge_higher_priority(reg);

        assert_eq!(base.source, "merged");
        assert_eq!(base.clipboard_direction.as_deref(), Some("off"));
        assert_eq!(base.disable_discovery, Some(true));
        assert_eq!(
            base.allowed_peer_ids.as_deref(),
            Some(&["aabbccdd".to_owned()][..])
        );

        let locked = base.locked_setting_keys();
        assert!(locked.contains(&"clipboard_direction".to_owned()));
        assert!(locked.contains(&"blocked_extensions".to_owned()));
        assert!(locked.contains(&"lan_discovery_enabled".to_owned()));
        assert!(locked.contains(&"allowed_peer_ids".to_owned()));
    }
}
