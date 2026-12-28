//! Plugin system base: manifest, registry, capability
//! declarations, enable/disable.
//!
//! Security model (deliberate, base version):
//! - Built-in plugins are compiled into DriftPad and dispatched
//!   through an allowlisted action table in the desktop shell.
//! - External plugins are *manifests only* for now: a
//!   `plugin.json` in `<data dir>/plugins/<id>/` is discovered,
//!   validated and listed, but DriftPad never executes code from
//!   it — not from disk, and never from the network. Enabling an
//!   external plugin records intent for a future sandboxed
//!   runtime; it grants nothing today.
//! - Capabilities are declarations the host checks before
//!   dispatching an action; unknown capabilities reject the
//!   manifest instead of being silently granted.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// What a plugin may ask the host to do. Declaration only —
/// the host still allowlists every concrete action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PluginCapability {
    /// Show a small overlay window (Drift Island).
    Overlay,
    /// Read this machine's battery/volume status.
    StatusRead,
    /// Show a local notification/toast.
    Notifications,
    /// Read/write the shared clipboard (future sandboxed runtime).
    Clipboard,
    /// Send/receive files through DriftPad transfers.
    Files,
    /// See connected systems and their status.
    Peers,
    /// Wake/lock/shutdown a connected system (base only today).
    Power,
}

impl PluginCapability {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Overlay => "overlay",
            Self::StatusRead => "status-read",
            Self::Notifications => "notifications",
            Self::Clipboard => "clipboard",
            Self::Files => "files",
            Self::Peers => "peers",
            Self::Power => "power",
        }
    }
}

/// One action a plugin declares. The host allowlists concrete
/// actions and checks `capability` before dispatch; declaring an
/// action grants nothing by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginAction {
    /// Stable slug id (same rules as plugin ids).
    pub id: String,
    /// Button label shown in Settings / Drift Island.
    pub title: String,
    /// Capability this action needs.
    pub capability: PluginCapability,
}

/// Plugin manifest (`plugin.json` for external plugins; the same
/// shape for built-ins so the UI renders one list).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    /// Stable slug id (`a-z`, `0-9`, `-`; 2..=48 chars).
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    #[serde(default)]
    pub capabilities: Vec<PluginCapability>,
    /// Who made it (display only).
    #[serde(default)]
    pub author: String,
    /// Minimum DriftPad version the plugin needs (display +
    /// future install gate; empty = any).
    #[serde(default)]
    pub min_driftpad_version: String,
    /// Actions this plugin offers (host-allowlisted dispatch).
    #[serde(default)]
    pub actions: Vec<PluginAction>,
    /// Enabled out of the box (default true; base/stub plugins
    /// ship disabled until their runtime lands).
    #[serde(default = "default_true")]
    pub default_enabled: bool,
}

fn default_true() -> bool {
    true
}

impl PluginManifest {
    /// Validates an untrusted manifest.
    ///
    /// # Errors
    /// Returns a plain reason string for the UI/log.
    pub fn validate(&self) -> Result<(), String> {
        let id_ok = (2..=48).contains(&self.id.len())
            && self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !self.id.starts_with('-')
            && !self.id.ends_with('-');
        if !id_ok {
            return Err(format!("invalid plugin id {:?}", self.id));
        }
        if self.name.trim().is_empty() || self.name.len() > 64 {
            return Err("plugin name must be 1..=64 chars".to_owned());
        }
        if self.version.trim().is_empty() || self.version.len() > 32 {
            return Err("plugin version must be 1..=32 chars".to_owned());
        }
        if self.description.len() > 280 {
            return Err("plugin description must be at most 280 chars".to_owned());
        }
        if self.author.len() > 64 || self.min_driftpad_version.len() > 32 {
            return Err("plugin author/min version too long".to_owned());
        }
        if self.actions.len() > 16 {
            return Err("plugin declares too many actions".to_owned());
        }
        for action in &self.actions {
            let action_id_ok = (2..=48).contains(&action.id.len())
                && action
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            if !action_id_ok || action.title.trim().is_empty() || action.title.len() > 48 {
                return Err(format!("invalid plugin action {:?}", action.id));
            }
            if !self.has_capability(action.capability) {
                return Err(format!(
                    "action {} needs undeclared capability {}",
                    action.id,
                    action.capability.as_str()
                ));
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn has_capability(&self, capability: PluginCapability) -> bool {
        self.capabilities.contains(&capability)
    }
}

/// One registry row for the Settings UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginInfo {
    pub manifest: PluginManifest,
    /// Compiled into DriftPad (vs discovered manifest on disk).
    pub builtin: bool,
    pub enabled: bool,
}

/// Built-in plugins shipped with DriftPad.
#[must_use]
pub fn builtin_plugins() -> Vec<PluginManifest> {
    vec![
        PluginManifest {
            id: "drift-island".to_owned(),
            name: "Drift Island".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            description:
                "Mascot pill overlay: connection status, transfer progress, approval shortcut."
                    .to_owned(),
            capabilities: vec![PluginCapability::Overlay, PluginCapability::StatusRead],
            author: "DriftPad".to_owned(),
            min_driftpad_version: String::new(),
            actions: vec![],
            default_enabled: true,
        },
        PluginManifest {
            id: "system-status".to_owned(),
            name: "Battery & volume".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            description:
                "Shows this computer's battery/volume and shares it with connected systems."
                    .to_owned(),
            capabilities: vec![PluginCapability::StatusRead],
            author: "DriftPad".to_owned(),
            min_driftpad_version: String::new(),
            actions: vec![PluginAction {
                id: "read".to_owned(),
                title: "Read battery & volume".to_owned(),
                capability: PluginCapability::StatusRead,
            }],
            default_enabled: true,
        },
        PluginManifest {
            id: "ping".to_owned(),
            name: "Ping (example)".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            description:
                "Example plugin: proves the registry, capability check and action dispatch."
                    .to_owned(),
            capabilities: vec![PluginCapability::Notifications],
            author: "DriftPad".to_owned(),
            min_driftpad_version: String::new(),
            actions: vec![PluginAction {
                id: "ping".to_owned(),
                title: "Ping".to_owned(),
                capability: PluginCapability::Notifications,
            }],
            default_enabled: true,
        },
        PluginManifest {
            id: "power-control".to_owned(),
            name: "Wake, lock & shutdown (coming later)".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            description:
                "Base only: remote wake/lock/shutdown for connected systems. Not active yet."
                    .to_owned(),
            capabilities: vec![PluginCapability::Power, PluginCapability::Peers],
            author: "DriftPad".to_owned(),
            min_driftpad_version: String::new(),
            actions: vec![],
            default_enabled: false,
        },
    ]
}

/// Discovers external plugin manifests under
/// `<data_dir>/plugins/<id>/plugin.json`. Invalid or oversized
/// manifests are skipped (never executed, never fatal). The
/// folder name must match the manifest id.
#[must_use]
pub fn discover_external_plugins(data_dir: &Path) -> Vec<PluginManifest> {
    let root = data_dir.join("plugins");
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let manifest_path = dir.join("plugin.json");
        let Ok(raw) = std::fs::read_to_string(&manifest_path) else {
            continue;
        };
        if raw.len() > 16 * 1024 {
            continue;
        }
        let Ok(manifest) = serde_json::from_str::<PluginManifest>(&raw) else {
            continue;
        };
        if manifest.validate().is_err() {
            continue;
        }
        if dir
            .file_name()
            .is_some_and(|name| name == manifest.id.as_str())
        {
            found.push(manifest);
        }
    }
    found.sort_by(|a, b| a.id.cmp(&b.id));
    found
}

/// Full registry: built-ins first, then external manifests that
/// do not shadow a built-in id. `disabled_ids` is the persisted
/// Settings list; everything else defaults to enabled.
#[must_use]
pub fn plugin_registry(data_dir: &Path, disabled_ids: &[String]) -> Vec<PluginInfo> {
    let mut infos: Vec<PluginInfo> = builtin_plugins()
        .into_iter()
        .map(|manifest| PluginInfo {
            enabled: manifest.default_enabled && !disabled_ids.iter().any(|id| id == &manifest.id),
            manifest,
            builtin: true,
        })
        .collect();
    for manifest in discover_external_plugins(data_dir) {
        if infos.iter().any(|info| info.manifest.id == manifest.id) {
            continue;
        }
        infos.push(PluginInfo {
            enabled: manifest.default_enabled && !disabled_ids.iter().any(|id| id == &manifest.id),
            manifest,
            builtin: false,
        });
    }
    infos
}

/// Whether `plugin_id` is enabled given the persisted disabled
/// list (unknown ids are not enabled — fail closed).
#[must_use]
pub fn plugin_enabled(data_dir: &Path, disabled_ids: &[String], plugin_id: &str) -> bool {
    plugin_registry(data_dir, disabled_ids)
        .iter()
        .any(|info| info.manifest.id == plugin_id && info.enabled)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{
        PluginCapability, PluginManifest, builtin_plugins, discover_external_plugins,
        plugin_enabled, plugin_registry,
    };

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("driftpad-plugins-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn builtin_registry_has_island_status_and_ping() {
        let ids: Vec<String> = builtin_plugins().into_iter().map(|m| m.id).collect();
        assert_eq!(
            ids,
            ["drift-island", "system-status", "ping", "power-control"]
        );
        for manifest in builtin_plugins() {
            manifest.validate().unwrap();
        }
        let island = &builtin_plugins()[0];
        assert!(island.has_capability(PluginCapability::Overlay));
    }

    #[test]
    fn manifest_validation_rejects_bad_ids_and_unknown_capabilities() {
        let bad = PluginManifest {
            id: "../evil".to_owned(),
            name: "Evil".to_owned(),
            version: "1".to_owned(),
            description: String::new(),
            capabilities: vec![],
            author: String::new(),
            min_driftpad_version: String::new(),
            actions: vec![],
            default_enabled: true,
        };
        assert!(bad.validate().is_err());
        // Unknown capability / field: serde rejects the manifest.
        let raw = r#"{"id":"ok-plugin","name":"Ok","version":"1","description":"",
                      "capabilities":["run-anything"]}"#;
        assert!(serde_json::from_str::<PluginManifest>(raw).is_err());
        let raw = r#"{"id":"ok-plugin","name":"Ok","version":"1","description":"",
                      "capabilities":[],"exec":"rm -rf /"}"#;
        assert!(serde_json::from_str::<PluginManifest>(raw).is_err());
    }

    #[test]
    fn external_manifests_are_listed_not_executed_and_disable_works() {
        let dir = temp_dir("discover");
        let plugin_dir = dir.join("plugins").join("hello-drift");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join("plugin.json"),
            r#"{"id":"hello-drift","name":"Hello Drift","version":"0.1.0",
                "description":"Manifest-only example.","capabilities":["notifications"]}"#,
        )
        .unwrap();
        // Mismatched folder/id is skipped.
        let other = dir.join("plugins").join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(
            other.join("plugin.json"),
            r#"{"id":"not-other","name":"Nope","version":"1","description":"","capabilities":[]}"#,
        )
        .unwrap();

        let found = discover_external_plugins(&dir);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "hello-drift");

        let registry = plugin_registry(&dir, &["ping".to_owned()]);
        assert!(
            registry
                .iter()
                .any(|i| i.manifest.id == "hello-drift" && !i.builtin)
        );
        assert!(plugin_enabled(&dir, &[], "drift-island"));
        assert!(!plugin_enabled(&dir, &["ping".to_owned()], "ping"));
        assert!(!plugin_enabled(&dir, &[], "no-such-plugin"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
