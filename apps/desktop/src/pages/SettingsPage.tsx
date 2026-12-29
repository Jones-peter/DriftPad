import { Fragment, useEffect, useMemo, useState, type ReactNode } from "react";
import { ActionButton } from "../components/ui/ActionButton";
import {
  GroupedIconBadge,
  GroupedRow,
  GroupedSection,
  type IconTone,
} from "../components/ui/GroupedSection";
import {
  ActivityIcon,
  ChevronRightIcon,
  ClipboardIcon,
  ComputerIcon,
  CursorSwitchIcon,
  GlobeIcon,
  NetworkIcon,
  SearchIcon,
  SettingsIcon,
  ShieldIcon,
  SlidersIcon,
} from "../components/ui/Icons";
import { DriftpadLogo } from "../components/DriftpadLogo";
import { Mascot, MASCOT_SIZE } from "../components/ui/Mascot";
import { NoticeBanner } from "../components/ui/NoticeBanner";
import { StatusBadge } from "../components/ui/StatusBadge";
import { ToggleSwitch } from "../components/ui/ToggleSwitch";
import {
  checkForGithubUpdate,
  DEFAULT_APP_SETTINGS,
  downloadAndInstallUpdate,
  installSignedUpdate,
  exportAuditLogJson,
  exportRedactedDiagnostics,
  fetchAutostartEnabled,
  fetchPlugins,
  runPluginAction,
  type PluginInfo,
  loadFileAccessByDefault,
  openExternalUrl,
  parseUpdateChannel,
  setAutostartEnabled,
  storeFileAccessByDefault,
  type DaemonPersistentConfig,
  type UiSnapshotData,
  type UpdateCheckResult,
} from "../daemonClient";
import {
  filterSettingsCatalog,
  isSettingLocked,
  type SettingCatalogItem,
  type SettingCategory,
} from "../deskLayout";
import { t } from "../i18n";

type SettingsSectionFilter = "all" | SettingCategory;

interface CategoryMeta {
  id: SettingsSectionFilter;
  label: string;
  tone: IconTone;
  icon: ReactNode;
}

const SIDEBAR_CATEGORIES: CategoryMeta[] = [
  { id: "all", label: "All Settings", tone: "slate", icon: <SlidersIcon size={15} /> },
  { id: "general", label: t("settings.cat.general"), tone: "slate", icon: <SettingsIcon size={15} /> },
  { id: "switching", label: t("settings.cat.switching"), tone: "teal", icon: <CursorSwitchIcon size={15} /> },
  { id: "clipboard", label: t("settings.cat.clipboard"), tone: "green", icon: <ClipboardIcon size={15} /> },
  { id: "network", label: t("settings.cat.network"), tone: "teal", icon: <NetworkIcon size={15} /> },
  { id: "security", label: t("settings.cat.security"), tone: "red", icon: <ShieldIcon size={15} /> },
  { id: "updates", label: t("settings.cat.updates"), tone: "teal", icon: <GlobeIcon size={15} /> },
  { id: "diagnostics", label: t("settings.cat.diagnostics"), tone: "amber", icon: <ActivityIcon size={15} /> },
];

const CATEGORY_ORDER: SettingCategory[] = [
  "general",
  "switching",
  "clipboard",
  "network",
  "security",
  "updates",
  "diagnostics",
];

/**
 * Catalog entry with an optional sub-section heading rendered
 * above it inside its category (used to group the QR sharing
 * settings under Clipboard & files).
 */
type SettingsCatalogEntry = SettingCatalogItem & { subhead?: string };

const SETTINGS_CATALOG: SettingsCatalogEntry[] = [
  {
    id: "start_on_login",
    category: "general",
    title: "Start DriftPad on login",
    description: "Launch DriftPad automatically when you sign in to this computer.",
  },
  {
    id: "close_behavior",
    category: "general",
    title: "When closing the window",
    description: "Quit DriftPad completely (default — nothing keeps running in the background), or hide to the system tray and keep listening. Minimising never quits, so connection requests still pop up.",
  },
  {
    id: "drift_island_enabled",
    category: "general",
    title: "Drift Island",
    description: "Compact mascot pill at the top of the screen showing connection status, transfer progress and approval prompts. It never steals focus; click it to expand.",
  },
  {
    id: "connection_request_notifications",
    category: "general",
    title: "Connection request alerts",
    description: "Flash the taskbar or bounce the dock icon when a computer asks to connect.",
  },
  {
    id: "corner_dead_zone_dip",
    category: "switching",
    title: "Corner dead-zone (DIP)",
    description: "Prevents accidental screen switches when clicking window close corners.",
  },
  {
    id: "pointer_gain_percent",
    category: "switching",
    title: "Remote pointer speed (%)",
    description: "How far the remote cursor moves per mouse count. 175% matches typical Windows pointer feel; 100% is raw 1:1.",
  },
  {
    id: "natural_scroll",
    category: "switching",
    title: "Invert remote scroll direction",
    description: "Flip vertical scroll wheel direction on controlled systems.",
  },
  {
    id: "crossing_animation_enabled",
    category: "switching",
    title: "Crossing animation",
    description: "Show the mascot drifting across the screen edge when control moves to another system.",
  },
  {
    id: "clipboard_direction",
    category: "clipboard",
    subhead: "Clipboard & files",
    title: "Clipboard sync direction",
    description: "Control whether text and image clipboard sync is bidirectional, one-way, or off.",
  },
  {
    id: "file_transfer_direction",
    category: "clipboard",
    title: "File transfer direction",
    description: "Control whether file and folder transfers are bidirectional, one-way, or disabled.",
  },
  {
    id: "default_file_access",
    category: "clipboard",
    title: t("settings.fileAccessByDefault"),
    description: t("settings.fileAccessByDefaultHint"),
  },
  {
    id: "clipboard_files_enabled",
    category: "clipboard",
    title: "Clipboard files (copy & paste)",
    description: "Copy files on one system and paste them on another. Files transfer automatically between connected systems. Turn off here to stop sending or receiving copied files.",
  },
  {
    id: "clipboard_files_max_mb",
    category: "clipboard",
    title: "Clipboard files size limit (MiB)",
    description: "Maximum total size of one clipboard-files copy or edge drag. Larger copies are refused, not partially sent.",
  },
  {
    id: "edge_drag_enabled",
    category: "clipboard",
    title: "Drag files across the edge",
    description: "Drag a file from Explorer through a screen edge to the system beyond it; it lands in Downloads/Driftpad there, ready to paste. Turn off here to stop sending or receiving dragged files.",
  },
  {
    id: "remote_power_enabled",
    category: "general",
    title: "Wake, lock & shutdown (coming later)",
    description: "Base only for now: remote power for connected systems is not active yet, so this stays off.",
  },
  {
    id: "screen_preview_enabled",
    category: "general",
    title: "Share preview thumbnail",
    description: "Show connected systems a small, low-rate thumbnail of this computer on their device cards, with a short history. Off by default; only connected, approved systems receive it.",
  },
  {
    id: "screen_preview_source",
    category: "general",
    title: "Preview thumbnail shows",
    description: "Wallpaper only (identifies this computer), or the live screen (open windows visible to connected systems).",
  },
  {
    id: "screen_preview_interval_secs",
    category: "general",
    title: "Preview refresh (seconds)",
    description: "How often the preview thumbnail updates while connected. Minimum 15 seconds.",
  },
  {
    id: "max_file_mb",
    category: "clipboard",
    title: "Max file transfer size (MiB)",
    description: "Optional single-file transfer size limit in MiB (0 = unlimited).",
  },
  {
    id: "qr_share_enabled",
    category: "clipboard",
    subhead: "QR sharing",
    title: "QR sharing",
    description: "Share files by QR link so a phone or any device on the same Wi-Fi can download without DriftPad. Use the QR button on any item in My shares, or Share by QR in Transfers.",
  },
  {
    id: "qr_share_expiry_minutes",
    category: "clipboard",
    title: "QR link expiry (minutes)",
    description: "How long a QR share link stays live before it stops working (1–60 minutes). Approved sessions end with it.",
  },
  {
    id: "qr_share_pin_required",
    category: "clipboard",
    title: "Require PIN for QR shares",
    description: "Every QR share must be protected by a PIN the other device types in.",
  },
  {
    id: "qr_share_approval_required",
    category: "clipboard",
    title: "Require approval for QR sessions",
    description: "Approve each device here before it can download from your QR share. Approvals and revokes are recorded in the audit log, and you can revoke a session any time from Transfers → QR shares.",
  },
  {
    id: "qr_share_upload_enabled",
    category: "clipboard",
    title: "Allow QR uploads",
    description: "Approved devices can upload files back to this computer from the link page.",
  },
  {
    id: "lan_discovery_enabled",
    category: "network",
    title: "LAN mDNS discovery",
    description: "Advertise this computer (name, connection number, mode and busy state) on your local network so other systems can find it.",
  },
  {
    id: "auto_reconnect",
    category: "network",
    title: "Auto-reconnect paired peers",
    description: "Retry encrypted QUIC sessions after sleep or Wi-Fi drops. The other computer still approves before control resumes.",
  },
  {
    id: "blocked_extensions",
    category: "security",
    title: "Blocked file extensions",
    description: "Comma-separated file extensions blocked on send and receive (e.g. exe, bat, ps1).",
  },
  {
    id: "panic_hotkey",
    category: "switching",
    title: "Return-control hotkey",
    description: "Fixed shortcut that releases all held keys and returns control to this computer.",
  },
  {
    id: "audit_export",
    category: "security",
    title: "Export audit log (JSON)",
    description: "Export BLAKE3-chained pairing, connection, and file transfer metadata.",
  },
  {
    id: "diagnostics_export",
    category: "diagnostics",
    title: "Export diagnostics",
    description: "Export OS capabilities, layout geometry, and link settings with zero private data.",
  },
  {
    id: "update_channel",
    category: "updates",
    title: "Update channel",
    description: "Stable gets full releases only. Beta also gets pre-releases with newer features.",
  },
  {
    id: "check_updates",
    category: "updates",
    title: "Check for updates",
    description: "Check GitHub Releases for the selected channel now. The app also checks once at startup and shows a banner only when a newer build exists.",
  },
];

const CATEGORY_ICON_MAP: Record<SettingCategory, { tone: IconTone; icon: ReactNode }> = {
  general: { tone: "slate", icon: <SettingsIcon size={15} /> },
  switching: { tone: "teal", icon: <CursorSwitchIcon size={15} /> },
  clipboard: { tone: "green", icon: <ClipboardIcon size={15} /> },
  network: { tone: "teal", icon: <NetworkIcon size={15} /> },
  security: { tone: "red", icon: <ShieldIcon size={15} /> },
  updates: { tone: "teal", icon: <GlobeIcon size={15} /> },
  diagnostics: { tone: "amber", icon: <ActivityIcon size={15} /> },
};

interface SettingsPageProps {
  snapshot: UiSnapshotData;
  copiedKey: string | null;
  onCopy: (key: string, value: string) => void;
  onUpdateConfig: (updater: (prev: DaemonPersistentConfig) => DaemonPersistentConfig) => void;
}

export function SettingsPage({
  snapshot,
  copiedKey,
  onCopy,
  onUpdateConfig,
}: SettingsPageProps) {
  const [selectedCategory, setSelectedCategory] =
    useState<SettingsSectionFilter>(() => {
      // Dev preview deep-link (?settingsCategory=clipboard).
      if (!import.meta.env.DEV) return "all";
      const cat = new URLSearchParams(window.location.search).get(
        "settingsCategory",
      );
      return CATEGORY_ORDER.includes(cat as SettingCategory)
        ? (cat as SettingCategory)
        : "all";
    });
  const [settingsQuery, setSettingsQuery] = useState(() =>
    // Dev preview deep-link (?settingsQuery=QR) for screenshots.
    import.meta.env.DEV
      ? (new URLSearchParams(window.location.search).get("settingsQuery") ?? "")
      : "",
  );
  const [diagnosticsJson, setDiagnosticsJson] = useState<string | null>(null);
  const [updateResult, setUpdateResult] = useState<UpdateCheckResult | null>(null);
  const [updateError, setUpdateError] = useState<string | null>(null);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);
  const [installMessage, setInstallMessage] = useState<string | null>(null);
  // Start-on-login: the OS registration is the source of truth.
  const [autostart, setAutostart] = useState<boolean | null>(null);
  const [autostartBusy, setAutostartBusy] = useState(false);
  const [autostartError, setAutostartError] = useState<string | null>(null);
  const [plugins, setPlugins] = useState<PluginInfo[]>([]);
  const [pluginMessage, setPluginMessage] = useState<string | null>(null);
  const [confirmReset, setConfirmReset] = useState(false);
  const [profileOpen, setProfileOpen] = useState(false);
  const [profileName, setProfileName] = useState("");
  const [profilePicture, setProfilePicture] = useState("");
  const [profilePresence, setProfilePresence] = useState<"online" | "away" | "busy">("online");
  const [profileCompany, setProfileCompany] = useState("");
  const [profileCode, setProfileCode] = useState("");
  const [profileDob, setProfileDob] = useState("");
  const [profileMessage, setProfileMessage] = useState("");
  const [resetDone, setResetDone] = useState(false);

  const resetToDefaults = () => {
    setConfirmReset(false);
    storeFileAccessByDefault(true);
    onUpdateConfig((cfg) => {
      const next = { ...DEFAULT_APP_SETTINGS, blocked_extensions: [] as string[] };
      // Organisation-locked settings keep their managed values.
      for (const id of snapshot.locked_settings) {
        if (id in next && id in cfg.settings) {
          (next as Record<string, unknown>)[id] =
            cfg.settings[id as keyof typeof cfg.settings];
        }
      }
      return { ...cfg, settings: next };
    });
    if (autostart) {
      setAutostart(false);
      setAutostartEnabled(false).catch(() => setAutostart(true));
    }
    setResetDone(true);
    window.setTimeout(() => setResetDone(false), 3000);
  };

  useEffect(() => {
    let active = true;
    fetchAutostartEnabled()
      .then((enabled) => {
        if (active) setAutostart(enabled);
      })
      .catch(() => {
        if (active) setAutostart(false);
      });
    return () => {
      active = false;
    };
  }, []);

  const disabledPlugins = snapshot.config.settings.disabled_plugins ?? [];
  const disabledPluginsKey = disabledPlugins.join(",");
  useEffect(() => {
    let active = true;
    void fetchPlugins().then((list) => {
      if (active) setPlugins(list);
    });
    return () => {
      active = false;
    };
  }, [disabledPluginsKey]);

  const togglePlugin = (plugin: PluginInfo, next: boolean) => {
    setPlugins((list) =>
      list.map((item) =>
        item.manifest.id === plugin.manifest.id ? { ...item, enabled: next } : item,
      ),
    );
    onUpdateConfig((cfg) => {
      const disabled = new Set(cfg.settings.disabled_plugins ?? []);
      if (next) {
        disabled.delete(plugin.manifest.id);
      } else {
        disabled.add(plugin.manifest.id);
      }
      return {
        ...cfg,
        settings: { ...cfg.settings, disabled_plugins: [...disabled] },
      };
    });
  };

  const isSearching = settingsQuery.trim().length > 0;

  const visibleItems = useMemo(() => {
    const matched = filterSettingsCatalog(
      settingsQuery,
      SETTINGS_CATALOG,
    ) as SettingsCatalogEntry[];
    if (isSearching || selectedCategory === "all") return matched;
    return matched.filter((item) => item.category === selectedCategory);
  }, [isSearching, selectedCategory, settingsQuery]);

  const groupedCategories = useMemo(() => {
    return CATEGORY_ORDER.map((cat) => ({
      category: cat,
      items: visibleItems.filter((item) => item.category === cat),
    })).filter((g) => g.items.length > 0);
  }, [visibleItems]);

  const activeHeading = isSearching
    ? `Search results (${visibleItems.length})`
    : SIDEBAR_CATEGORIES.find((c) => c.id === selectedCategory)?.label ?? t("settings.title");

  const showNetworkSummary =
    !isSearching && (selectedCategory === "all" || selectedCategory === "network");

  const renderControl = (item: SettingCatalogItem, locked: boolean) => {
    const s = snapshot.config.settings;
    switch (item.id) {
      case "corner_dead_zone_dip":
        return (
          <span className="dp-ios-slider-wrap">
            <input
              type="range"
              min={0}
              max={48}
              step={1}
              disabled={locked}
              className="dp-ios-slider"
              aria-label={item.title}
              value={s.corner_dead_zone_dip}
              onChange={(e) =>
                onUpdateConfig((cfg) => ({
                  ...cfg,
                  settings: { ...cfg.settings, corner_dead_zone_dip: Number(e.target.value) || 0 },
                }))
              }
            />
            <span className="dp-ios-value dp-mono">{s.corner_dead_zone_dip} DIP</span>
          </span>
        );
      case "pointer_gain_percent":
        return (
          <span className="dp-ios-slider-wrap">
            <input
              type="range"
              min={25}
              max={400}
              step={25}
              disabled={locked}
              className="dp-ios-slider"
              aria-label={item.title}
              value={s.pointer_gain_percent ?? 175}
              onChange={(e) =>
                onUpdateConfig((cfg) => ({
                  ...cfg,
                  settings: {
                    ...cfg.settings,
                    pointer_gain_percent: Math.min(
                      400,
                      Math.max(25, Number(e.target.value) || 175),
                    ),
                  },
                }))
              }
            />
            <span className="dp-ios-value dp-mono">{s.pointer_gain_percent ?? 175}%</span>
          </span>
        );
      case "clipboard_direction":
        return (
          <span className="dp-ios-select-wrap">
          <select
            className="dp-ios-select"
            disabled={locked}
            aria-label={item.title}
            value={s.clipboard_direction}
            onChange={(e) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: { ...cfg.settings, clipboard_direction: e.target.value },
              }))
            }
          >
            <option value="bidirectional">Bidirectional</option>
            <option value="send_only">Send only</option>
            <option value="receive_only">Receive only</option>
            <option value="off">Off</option>
          </select>
          <ChevronRightIcon size={14} />
          </span>
        );
      case "file_transfer_direction":
        return (
          <span className="dp-ios-select-wrap">
          <select
            className="dp-ios-select"
            disabled={locked}
            aria-label={item.title}
            value={s.file_transfer_direction}
            onChange={(e) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: { ...cfg.settings, file_transfer_direction: e.target.value },
              }))
            }
          >
            <option value="bidirectional">Bidirectional</option>
            <option value="send_only">Send only</option>
            <option value="receive_only">Receive only</option>
            <option value="off">Off</option>
          </select>
          <ChevronRightIcon size={14} />
          </span>
        );
      case "update_channel":
        return (
          <span className="dp-ios-select-wrap">
            <select
              className="dp-ios-select"
              disabled={locked}
              aria-label={item.title}
              value={parseUpdateChannel(s.update_channel)}
              onChange={(e) =>
                onUpdateConfig((cfg) => ({
                  ...cfg,
                  settings: {
                    ...cfg.settings,
                    update_channel: parseUpdateChannel(e.target.value),
                  },
                }))
              }
            >
              <option value="stable">Stable</option>
              <option value="beta">Beta</option>
            </select>
            <ChevronRightIcon size={14} />
          </span>
        );
      case "start_on_login":
        return (
          <ToggleSwitch
            label={item.title}
            disabled={locked || autostart === null || autostartBusy}
            checked={autostart ?? false}
            onChange={(next) => {
              setAutostartBusy(true);
              setAutostartError(null);
              setAutostart(next);
              setAutostartEnabled(next)
                .then((applied) => setAutostart(applied))
                .catch((err: unknown) => {
                  setAutostart(!next);
                  setAutostartError(
                    err instanceof Error ? err.message : "Could not change start-on-login.",
                  );
                })
                .finally(() => setAutostartBusy(false));
            }}
          />
        );
      case "close_behavior":
        return (
          <span className="dp-ios-select-wrap">
            <select
              className="dp-ios-select"
              disabled={locked}
              aria-label={item.title}
              value={s.close_behavior === "tray" ? "tray" : "quit"}
              onChange={(e) =>
                onUpdateConfig((cfg) => ({
                  ...cfg,
                  settings: {
                    ...cfg.settings,
                    close_behavior: e.target.value === "tray" ? "tray" : "quit",
                  },
                }))
              }
            >
              <option value="quit">Quit completely</option>
              <option value="tray">Hide to tray</option>
            </select>
            <ChevronRightIcon size={14} />
          </span>
        );
      case "remote_power_enabled":
        return (
          <ToggleSwitch
            label={item.title}
            disabled
            checked={false}
            onChange={() => undefined}
          />
        );
      case "drift_island_enabled":
        return (
          <ToggleSwitch
            label={item.title}
            disabled={locked}
            checked={s.drift_island_enabled ?? true}
            onChange={(next) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: { ...cfg.settings, drift_island_enabled: next },
              }))
            }
          />
        );
      case "connection_request_notifications":
        return (
          <ToggleSwitch
            label={item.title}
            disabled={locked}
            checked={s.connection_request_notifications ?? true}
            onChange={(next) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: { ...cfg.settings, connection_request_notifications: next },
              }))
            }
          />
        );
      case "crossing_animation_enabled":
        return (
          <ToggleSwitch
            label={item.title}
            disabled={locked}
            checked={s.crossing_animation_enabled ?? true}
            onChange={(next) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: { ...cfg.settings, crossing_animation_enabled: next },
              }))
            }
          />
        );
      case "qr_share_enabled":
        return (
          <ToggleSwitch
            label={item.title}
            disabled={locked}
            checked={s.qr_share_enabled ?? true}
            onChange={(next) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: { ...cfg.settings, qr_share_enabled: next },
              }))
            }
          />
        );
      case "qr_share_expiry_minutes":
        return (
          <input
            type="number"
            min={1}
            max={60}
            disabled={locked}
            className="dp-input dp-input--compact dp-mono"
            aria-label={item.title}
            value={s.qr_share_expiry_minutes ?? 10}
            onChange={(e) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: {
                  ...cfg.settings,
                  qr_share_expiry_minutes: Math.min(
                    60,
                    Math.max(1, Number(e.target.value) || 10),
                  ),
                },
              }))
            }
          />
        );
      case "qr_share_pin_required":
        return (
          <ToggleSwitch
            label={item.title}
            disabled={locked}
            checked={s.qr_share_pin_required ?? false}
            onChange={(next) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: { ...cfg.settings, qr_share_pin_required: next },
              }))
            }
          />
        );
      case "qr_share_approval_required":
        return (
          <ToggleSwitch
            label={item.title}
            disabled={locked}
            checked={s.qr_share_approval_required ?? true}
            onChange={(next) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: { ...cfg.settings, qr_share_approval_required: next },
              }))
            }
          />
        );
      case "qr_share_upload_enabled":
        return (
          <ToggleSwitch
            label={item.title}
            disabled={locked}
            checked={s.qr_share_upload_enabled ?? true}
            onChange={(next) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: { ...cfg.settings, qr_share_upload_enabled: next },
              }))
            }
          />
        );
      case "default_file_access":
        return (
          <ToggleSwitch
            label={item.title}
            disabled={locked}
            checked={loadFileAccessByDefault(s.default_file_access)}
            onChange={(next) => {
              // Mirror locally too: old backends drop the unknown
              // settings field on save/snapshot (see daemonClient).
              storeFileAccessByDefault(next);
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: { ...cfg.settings, default_file_access: next },
              }));
            }}
          />
        );
      case "clipboard_files_max_mb":
        return (
          <input
            type="number"
            min={1}
            max={10240}
            disabled={locked}
            className="dp-input dp-input--compact dp-mono"
            aria-label={item.title}
            value={s.clipboard_files_max_mb ?? 100}
            onChange={(e) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: {
                  ...cfg.settings,
                  clipboard_files_max_mb: Math.min(
                    10240,
                    Math.max(1, Number(e.target.value) || 100),
                  ),
                },
              }))
            }
          />
        );
      case "screen_preview_interval_secs":
        return (
          <input
            type="number"
            min={15}
            max={3600}
            step={15}
            disabled={locked}
            className="dp-input dp-input--compact dp-mono"
            aria-label={item.title}
            value={s.screen_preview_interval_secs ?? 30}
            onChange={(e) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: {
                  ...cfg.settings,
                  screen_preview_interval_secs: Math.min(
                    3600,
                    Math.max(15, Number(e.target.value) || 30),
                  ),
                },
              }))
            }
          />
        );
      case "screen_preview_source":
        return (
          <span className="dp-ios-select-wrap">
            <select
              className="dp-ios-select"
              disabled={locked}
              aria-label={item.title}
              value={s.screen_preview_source ?? "wallpaper"}
              onChange={(e) =>
                onUpdateConfig((cfg) => ({
                  ...cfg,
                  settings: {
                    ...cfg.settings,
                    screen_preview_source:
                      e.target.value === "screen" ? "screen" : "wallpaper",
                  },
                }))
              }
            >
              <option value="wallpaper">Wallpaper</option>
              <option value="screen">Live screen</option>
            </select>
            <ChevronRightIcon size={14} />
          </span>
        );
      case "max_file_mb":
        return (
          <input
            type="number"
            min={0}
            max={102400}
            disabled={locked}
            className="dp-input dp-input--compact dp-mono"
            aria-label={item.title}
            value={s.max_file_mb}
            onChange={(e) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: { ...cfg.settings, max_file_mb: Math.max(0, Number(e.target.value) || 0) },
              }))
            }
          />
        );
      case "blocked_extensions":
        return (
          <input
            type="text"
            disabled={locked}
            className="dp-input dp-input--medium dp-mono"
            aria-label={item.title}
            placeholder="exe, bat, ps1"
            value={s.blocked_extensions.join(", ")}
            onChange={(e) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: {
                  ...cfg.settings,
                  blocked_extensions: e.target.value
                    .split(",")
                    .map((v) => v.trim().replace(/^\./, "").toLowerCase())
                    .filter(Boolean),
                },
              }))
            }
          />
        );
      case "panic_hotkey":
        return <StatusBadge tone="neutral"><span className="dp-mono">{s.panic_hotkey}</span></StatusBadge>;
      case "diagnostics_export":
        return (
          <ActionButton
            size="sm"
            onClick={async () => setDiagnosticsJson(await exportRedactedDiagnostics(snapshot))}
          >
            {t("action.exportDiagnostics")}
          </ActionButton>
        );
      case "audit_export":
        return (
          <ActionButton
            size="sm"
            onClick={async () => setDiagnosticsJson(await exportAuditLogJson(snapshot))}
          >
            {t("action.exportAuditLog")}
          </ActionButton>
        );
      case "check_updates":
        return (
          <ActionButton
            size="sm"
            disabled={checkingUpdate}
            onClick={async () => {
              setCheckingUpdate(true);
              setUpdateError(null);
              try {
                const info = await checkForGithubUpdate(
                  snapshot.version,
                  parseUpdateChannel(snapshot.config.settings.update_channel),
                );
                setUpdateResult(info);
              } catch (err) {
                setUpdateResult(null);
                setUpdateError(err instanceof Error ? err.message : "Update check failed.");
              } finally {
                setCheckingUpdate(false);
              }
            }}
          >
            {checkingUpdate ? "Checking..." : t("action.checkUpdates")}
          </ActionButton>
        );
      case "natural_scroll":
      case "lan_discovery_enabled":
      case "auto_reconnect":
      case "clipboard_files_enabled":
      case "edge_drag_enabled":
      case "screen_preview_enabled":
        return (
          <ToggleSwitch
            label={item.title}
            disabled={locked}
            checked={Boolean(s[item.id])}
            onChange={(next) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: { ...cfg.settings, [item.id]: next },
              }))
            }
          />
        );
      default:
        return null;
    }
  };

  return (
    <main className="dp-ios-settings">
      <aside className="dp-ios-sidebar" aria-label="Settings categories">
        <div className="dp-ios-search-wrap">
          <span className="dp-ios-search-icon">
            <SearchIcon size={14} />
          </span>
          <input
            type="search"
            className="dp-ios-search"
            placeholder={t("settings.searchPlaceholder")}
            aria-label={t("settings.searchPlaceholder")}
            value={settingsQuery}
            onChange={(e) => setSettingsQuery(e.target.value)}
          />
        </div>

        <div className="dp-ios-profile">
          <span className="dp-ios-avatar">
            <DriftpadLogo size={30} />
          </span>
          <div className="dp-ios-profile-meta">
            <span className="dp-ios-profile-name">{snapshot.config.machine_name}</span>
            <span className="dp-ios-profile-sub dp-mono">{snapshot.connection_number}</span>
          </div>
        </div>

        <nav className="dp-ios-nav">
          {SIDEBAR_CATEGORIES.map((cat) => {
            const active = !isSearching && selectedCategory === cat.id;
            return (
              <button
                key={cat.id}
                type="button"
                className="dp-ios-nav-btn"
                aria-current={active ? "page" : undefined}
                onClick={() => {
                  setSettingsQuery("");
                  setSelectedCategory(cat.id);
                }}
              >
                <GroupedIconBadge tone={cat.tone}>{cat.icon}</GroupedIconBadge>
                <span className="dp-ios-nav-label">{cat.label}</span>
                <span className="dp-ios-chevron" aria-hidden="true">
                  <ChevronRightIcon size={14} />
                </span>
              </button>
            );
          })}
        </nav>
      </aside>

      <section className="dp-ios-detail" aria-label={activeHeading}>
        <div className="dp-settings-head">
          <div className="dp-settings-head-text">
            <h2 className="dp-page-heading">{activeHeading}</h2>
            <p className="dp-page-subtitle dp-settings-subtitle">{t("settings.subtitle")}</p>
          </div>
          <ActionButton size="sm" onClick={() => setConfirmReset(true)}>
            {resetDone ? "Reset done" : "Reset to default"}
          </ActionButton>
        </div>

        {snapshot.locked_settings.length > 0 && (
          <div style={{ marginBottom: "1.1rem" }}>
            <NoticeBanner tone="warn">
              <strong>{t("settings.policyBanner")}</strong>{" "}
              <span className="dp-mono">({snapshot.policy_source})</span> —{" "}
              {snapshot.locked_settings.length} setting(s) locked.
            </NoticeBanner>
          </div>
        )}

        {showNetworkSummary && (
          <GroupedSection title="Profile & Work Desk">
            <GroupedRow
              icon={<GroupedIconBadge tone="teal"><ComputerIcon size={15} /></GroupedIconBadge>}
              title={snapshot.config.settings.profile_name?.trim() || snapshot.config.machine_name}
              description={[snapshot.config.settings.profile_company, snapshot.config.settings.profile_employee_code, `Presence ${snapshot.config.settings.presence_status ?? "online"}${snapshot.config.settings.dnd_enabled ? " · Do not disturb" : ""}`].filter(Boolean).join(" · ")}
              trailing={
                <>
                  {snapshot.config.settings.profile_picture ? (
                    <img className="dp-avatar" src={snapshot.config.settings.profile_picture} alt="" />
                  ) : null}
                  <ActionButton size="sm" onClick={() => {
                    setProfileName(snapshot.config.settings.profile_name ?? "");
                    setProfilePicture(snapshot.config.settings.profile_picture ?? "");
                    setProfilePresence(snapshot.config.settings.presence_status ?? "online");
                    setProfileCompany(snapshot.config.settings.profile_company ?? "");
                    setProfileCode(snapshot.config.settings.profile_employee_code ?? "");
                    setProfileDob(snapshot.config.settings.profile_dob ?? "");
                    setProfileMessage(snapshot.config.settings.profile_status_message ?? "");
                    setProfileOpen(true);
                  }}>Edit profile</ActionButton>
                </>
              }
            />
          </GroupedSection>
        )}

        {profileOpen && (
          <div className="dp-profile-overlay" role="dialog" aria-modal="true" aria-label="Edit profile">
            <div className="dp-profile-popup">
              <h3>Edit profile</h3>
              {profilePicture
                ? <img className="dp-avatar dp-avatar--large" src={profilePicture} alt="" />
                : <Mascot pose="idle" size={64} />}
              <label>Name (optional)
                <input value={profileName} maxLength={48} placeholder={snapshot.config.machine_name}
                  onChange={(e) => setProfileName(e.target.value)} />
              </label>
              <label>Profile picture
                <input type="file" accept="image/*" onChange={(e) => {
                  const file = e.target.files?.[0];
                  if (!file) return;
                  const reader = new FileReader();
                  reader.onload = () => {
                    const img = new Image();
                    img.onload = () => {
                      const canvas = document.createElement("canvas");
                      canvas.width = 96; canvas.height = 96;
                      const side = Math.min(img.width, img.height);
                      canvas.getContext("2d")?.drawImage(
                        img, (img.width - side) / 2, (img.height - side) / 2, side, side, 0, 0, 96, 96);
                      setProfilePicture(canvas.toDataURL("image/jpeg", 0.82));
                    };
                    img.src = String(reader.result ?? "");
                  };
                  reader.readAsDataURL(file);
                }} />
              </label>
              <label>Presence
                <select value={profilePresence}
                  onChange={(e) => setProfilePresence(e.target.value as "online" | "away" | "busy")}>
                  <option value="online">Online</option><option value="away">Away</option><option value="busy">Busy</option>
                </select>
              </label>
              <label>Company
                <input value={profileCompany} maxLength={64} placeholder="Company name"
                  onChange={(e) => setProfileCompany(e.target.value)} />
              </label>
              <div className="dp-profile-popup-grid">
                <label>Employee code
                  <input value={profileCode} maxLength={32} placeholder="EMP-0000"
                    onChange={(e) => setProfileCode(e.target.value)} />
                </label>
                <label>Date of birth
                  <input type="date" value={profileDob}
                    onChange={(e) => setProfileDob(e.target.value)} />
                </label>
              </div>
              <label>Status message
                <input value={profileMessage} maxLength={80} placeholder="e.g. In a meeting until 4"
                  onChange={(e) => setProfileMessage(e.target.value)} />
              </label>
              <div className="dp-office-row">
                <button type="button" onClick={() => setProfileOpen(false)}>Cancel</button>
                <button type="button" onClick={() => {
                  onUpdateConfig((cfg) => ({ ...cfg, settings: {
                    ...cfg.settings,
                    profile_name: profileName.trim(),
                    profile_picture: profilePicture,
                    presence_status: profilePresence,
                    profile_company: profileCompany.trim(),
                    profile_employee_code: profileCode.trim(),
                    profile_dob: profileDob,
                    profile_status_message: profileMessage.trim(),
                  } }));
                  setProfileOpen(false);
                }}>Save profile</button>
              </div>
            </div>
          </div>
        )}

        {showNetworkSummary && (
          <GroupedSection title={t("settings.networkSummary")}>
            <GroupedRow
              icon={
                <GroupedIconBadge tone="teal">
                  <NetworkIcon size={15} />
                </GroupedIconBadge>
              }
              title={t("home.lanAddress")}
              description={`UDP ${snapshot.config.settings.listen_port} · ${
                snapshot.quic_listening ? t("status.listening") : t("status.offline")
              }`}
              trailing={
                <>
                  <span className="dp-mono">{snapshot.local_lan_address}</span>
                  <ActionButton
                    size="sm"
                    onClick={() => onCopy("settings-lan", snapshot.local_lan_address)}
                  >
                    {copiedKey === "settings-lan" ? t("action.copied") : t("action.copy")}
                  </ActionButton>
                </>
              }
            />
            <GroupedRow
              icon={
                <GroupedIconBadge tone="slate">
                  <ComputerIcon size={15} />
                </GroupedIconBadge>
              }
              title={t("home.connectionNumber")}
              description="This computer's 9-digit number."
              trailing={
                <>
                  <span className="dp-mono">{snapshot.connection_number}</span>
                  <ActionButton
                    size="sm"
                    onClick={() => onCopy("settings-conn", snapshot.connection_number)}
                  >
                    {copiedKey === "settings-conn" ? t("action.copied") : t("action.copy")}
                  </ActionButton>
                </>
              }
            />
          </GroupedSection>
        )}


        {showNetworkSummary && (
          <GroupedSection title="Doctor / health">
            <GroupedRow
              icon={
                <GroupedIconBadge tone="slate">
                  <ActivityIcon size={15} />
                </GroupedIconBadge>
              }
              title="Platform session"
              description={`${snapshot.platform_report.os} · ${snapshot.platform_report.session} · ${snapshot.platform_report.compositor_detail}`}
              trailing={
                <StatusBadge
                  tone={
                    snapshot.platform_report.can_capture_input ||
                    snapshot.platform_report.can_inject_input
                      ? "ok"
                      : "warn"
                  }
                >
                  capture {snapshot.platform_report.can_capture_input ? "yes" : "no"} · inject{" "}
                  {snapshot.platform_report.can_inject_input ? "yes" : "no"} · clipboard{" "}
                  {snapshot.platform_report.can_sync_clipboard ? "yes" : "no"}
                </StatusBadge>
              }
            />
            <GroupedRow
              icon={
                <GroupedIconBadge tone="teal">
                  <NetworkIcon size={15} />
                </GroupedIconBadge>
              }
              title="Link health"
              description={`Firewall: allow UDP ${snapshot.config.settings.listen_port} + 24801.`}
              trailing={
                <span className="dp-mono">
                  up {snapshot.health.uptime_secs}s · {snapshot.health.paired_peers} paired
                </span>
              }
            />
            {snapshot.platform_report.required_permissions.map((perm) => (
              <GroupedRow
                key={perm}
                icon={
                  <GroupedIconBadge tone="amber">
                    <ShieldIcon size={15} />
                  </GroupedIconBadge>
                }
                title="Permission required"
                description={perm}
                trailing={<StatusBadge tone="warn">action needed</StatusBadge>}
              />
            ))}
            {snapshot.platform_report.notes.map((note) => (
              <GroupedRow
                key={note}
                icon={
                  <GroupedIconBadge tone="slate">
                    <ActivityIcon size={15} />
                  </GroupedIconBadge>
                }
                title="Platform note"
                description={note}
              />
            ))}
          </GroupedSection>
        )}

        {groupedCategories.length === 0 ? (
          <GroupedSection>
            <div className="dp-empty-state">
              <Mascot pose="empty" size={MASCOT_SIZE.empty} />
              <p>{t("settings.emptySearch")}</p>
            </div>
          </GroupedSection>
        ) : (
          groupedCategories.map(({ category, items }) => {
            const catMeta = CATEGORY_ICON_MAP[category];
            return (
              <GroupedSection key={category} title={t(`settings.cat.${category}`)}>
                {items.map((item, index) => {
                  const locked = isSettingLocked(item.id, snapshot.locked_settings);
                  const showSubhead =
                    item.subhead && item.subhead !== items[index - 1]?.subhead;
                  return (
                    <Fragment key={item.id}>
                      {showSubhead && (
                        <div className="dp-settings-subhead">{item.subhead}</div>
                      )}
                      <GroupedRow
                        disabled={locked}
                        icon={
                          <GroupedIconBadge tone={catMeta.tone}>{catMeta.icon}</GroupedIconBadge>
                        }
                        title={
                          <>
                            <span>{item.title}</span>
                            {locked && (
                              <StatusBadge tone="locked">{t("settings.lockedBadge")}</StatusBadge>
                            )}
                          </>
                        }
                        description={item.description}
                        trailing={renderControl(item, locked)}
                      />
                    </Fragment>
                  );
                })}
              </GroupedSection>
            );
          })
        )}

        {autostartError && (
          <div style={{ marginTop: "0.75rem" }}>
            <NoticeBanner tone="warn">{autostartError}</NoticeBanner>
          </div>
        )}

        {updateError && (
          <div style={{ marginTop: "0.75rem" }}>
            <NoticeBanner tone="warn">
              <span className="dp-notice-with-mascot">
                <Mascot pose="error" size={MASCOT_SIZE.inline} />
                <span>{updateError}</span>
              </span>
            </NoticeBanner>
          </div>
        )}

        {updateResult && (
          <GroupedSection title="Software update">
            <GroupedRow
              icon={
                updateResult.hasUpdate ? (
                  <GroupedIconBadge tone="teal">
                    <ActivityIcon size={15} />
                  </GroupedIconBadge>
                ) : (
                  <Mascot pose="success" size={MASCOT_SIZE.inline} />
                )
              }
              title={
                updateResult.hasUpdate
                  ? `v${updateResult.currentVersion} → v${updateResult.latestVersion ?? updateResult.latestTag.replace(/^v/, "")}`
                  : `DriftPad v${updateResult.currentVersion} is up to date`
              }
              description={
                updateResult.hasUpdate
                  ? `Update available${updateResult.publishedAt ? ` · Released ${updateResult.publishedAt.slice(0, 10)}` : ""}`
                  : updateResult.publishedAt
                    ? `Released ${updateResult.publishedAt.slice(0, 10)}`
                    : "You are on the latest version."
              }
              trailing={
                <>
                  {updateResult.installerUrl && (
                    <ActionButton
                      variant="primary"
                      size="sm"
                      disabled={installingUpdate}
                      onClick={async () => {
                        if (!updateResult.installerUrl) return;
                        setInstallingUpdate(true);
                        setUpdateError(null);
                        setInstallMessage("Downloading and verifying SHA-256 checksum...");
                        try {
                          if (await installSignedUpdate()) return;
                          const msg = await downloadAndInstallUpdate(
                            updateResult.installerUrl,
                            updateResult.sha256SumsUrl,
                          );
                          setInstallMessage(msg);
                        } catch (err) {
                          setInstallMessage(null);
                          setUpdateError(
                            err instanceof Error ? err.message : "Failed to install update.",
                          );
                        } finally {
                          setInstallingUpdate(false);
                        }
                      }}
                    >
                      {installingUpdate ? "Installing..." : "Download & Install"}
                    </ActionButton>
                  )}
                  <ActionButton
                    size="sm"
                    onClick={() => void openExternalUrl(updateResult.releaseUrl)}
                  >
                    Release notes
                  </ActionButton>
                </>
              }
            />
            {installMessage && (
              <div className="dp-row">
                <span className="dp-row-desc" style={{ color: "var(--dp-green)" }}>
                  {installMessage}
                </span>
              </div>
            )}
          </GroupedSection>
        )}

        {!isSearching &&
          (selectedCategory === "all" || selectedCategory === "general") &&
          plugins.length > 0 && (
          <GroupedSection title="Plugins">
            {plugins.map((plugin) => (
              <GroupedRow
                key={plugin.manifest.id}
                icon={<Mascot pose={plugin.enabled ? "connected" : "idle"} size={MASCOT_SIZE.inline} />}
                title={
                  <>
                    <span>{plugin.manifest.name}</span>{" "}
                    <StatusBadge tone={plugin.builtin ? "ok" : "warn"}>
                      {plugin.builtin ? "built-in" : "manifest only"}
                    </StatusBadge>
                  </>
                }
                description={`${plugin.manifest.description} Capabilities: ${
                  plugin.manifest.capabilities.join(", ") || "none"
                }${
                  plugin.manifest.actions?.length
                    ? ` · Actions: ${plugin.manifest.actions.map((a) => a.title).join(", ")}`
                    : ""
                }${plugin.manifest.author ? ` · by ${plugin.manifest.author}` : ""} · v${plugin.manifest.version}`}
                trailing={
                  <>
                    {plugin.manifest.id === "ping" && plugin.enabled && (
                      <ActionButton
                        size="sm"
                        onClick={() => {
                          void runPluginAction("ping", "ping")
                            .then(setPluginMessage)
                            .catch((err: unknown) =>
                              setPluginMessage(
                                err instanceof Error ? err.message : String(err),
                              ),
                            );
                        }}
                      >
                        Ping
                      </ActionButton>
                    )}
                    <ToggleSwitch
                      label={`${plugin.manifest.name} plugin`}
                      checked={plugin.enabled}
                      onChange={(next) => togglePlugin(plugin, next)}
                    />
                  </>
                }
              />
            ))}
            <div className="dp-row">
              <span className="dp-row-desc">
                External plugins are discovered from their manifest and listed here;
                DriftPad does not run plugin code from disk or the network in this
                version.
                {pluginMessage ? ` ${pluginMessage}` : ""}
              </span>
            </div>
          </GroupedSection>
        )}

        {!isSearching &&
          (selectedCategory === "all" ||
            selectedCategory === "updates" ||
            selectedCategory === "diagnostics") && (
          <GroupedSection title={t("settings.about")}>
            <GroupedRow
              icon={<Mascot pose="connected" size={MASCOT_SIZE.inline} />}
              title="DriftPad"
              description={`Drift across screens. · protocol v${snapshot.protocol_version}`}
              trailing={<span className="dp-mono">v{snapshot.version}</span>}
            />
            <GroupedRow
              icon={
                <GroupedIconBadge tone="teal">
                  <GlobeIcon size={15} />
                </GroupedIconBadge>
              }
              title={t("app.developedBy")}
              description="jonespeter.in"
              trailing={
                <button
                  type="button"
                  className="dp-ios-action"
                  onClick={() => void openExternalUrl("https://jonespeter.in")}
                >
                  <span>Visit</span>
                  <ChevronRightIcon size={14} />
                </button>
              }
            />
          </GroupedSection>
        )}

        {diagnosticsJson && <pre className="dp-diag-pre">{diagnosticsJson}</pre>}
      </section>

      {confirmReset && (
        <div
          className="dp-modal-backdrop"
          onClick={(event) => {
            if (event.target === event.currentTarget) setConfirmReset(false);
          }}
        >
          <div
            className="dp-modal dp-confirm-modal"
            role="alertdialog"
            aria-modal="true"
            aria-labelledby="dp-reset-settings-title"
            aria-describedby="dp-reset-settings-body"
          >
            <Mascot pose="approval" size={MASCOT_SIZE.modal} />
            <h2 className="dp-modal-title" id="dp-reset-settings-title">
              Reset settings to default?
            </h2>
            <p className="dp-modal-sub" id="dp-reset-settings-body">
              Pointer, clipboard, file sharing, network, security and update
              settings return to their defaults. Paired computers and your
              desk arrangement stay as they are.
            </p>
            <div className="dp-modal-actions">
              <ActionButton onClick={() => setConfirmReset(false)}>Cancel</ActionButton>
              <ActionButton variant="primary" autoFocus onClick={resetToDefaults}>
                Reset to default
              </ActionButton>
            </div>
          </div>
        </div>
      )}
    </main>
  );
}
