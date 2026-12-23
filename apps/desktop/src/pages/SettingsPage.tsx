import { useMemo, useState, type ReactNode } from "react";
import { ActionButton } from "../components/ui/ActionButton";
import {
  GroupedIconBadge,
  GroupedRow,
  GroupedSection,
  type IconTone,
} from "../components/ui/GroupedSection";
import {
  ActivityIcon,
  ClipboardIcon,
  ComputerIcon,
  CursorSwitchIcon,
  DeskIcon,
  KeyboardIcon,
  NetworkIcon,
  SearchIcon,
  ShieldIcon,
  SlidersIcon,
} from "../components/ui/Icons";
import { DriftpadLogo } from "../components/DriftpadLogo";
import { NoticeBanner } from "../components/ui/NoticeBanner";
import { StatusBadge } from "../components/ui/StatusBadge";
import { ToggleSwitch } from "../components/ui/ToggleSwitch";
import {
  checkForGithubUpdate,
  downloadAndInstallUpdate,
  exportAuditLogJson,
  exportRedactedDiagnostics,
  openExternalUrl,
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
  { id: "switching", label: t("settings.cat.switching"), tone: "blue", icon: <CursorSwitchIcon size={15} /> },
  { id: "keyboard", label: t("settings.cat.keyboard"), tone: "teal", icon: <KeyboardIcon size={15} /> },
  { id: "clipboard", label: t("settings.cat.clipboard"), tone: "green", icon: <ClipboardIcon size={15} /> },
  { id: "network", label: t("settings.cat.network"), tone: "blue", icon: <NetworkIcon size={15} /> },
  { id: "security", label: t("settings.cat.security"), tone: "red", icon: <ShieldIcon size={15} /> },
  { id: "appearance", label: t("settings.cat.appearance"), tone: "amber", icon: <DeskIcon size={15} /> },
  { id: "diagnostics", label: t("settings.cat.diagnostics"), tone: "slate", icon: <ActivityIcon size={15} /> },
];

const CATEGORY_ORDER: SettingCategory[] = [
  "switching",
  "keyboard",
  "clipboard",
  "network",
  "security",
  "appearance",
  "diagnostics",
];

const SETTINGS_CATALOG: SettingCatalogItem[] = [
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
    category: "keyboard",
    title: "Invert remote scroll direction",
    description: "Flip vertical scroll wheel direction when controlling a remote machine.",
  },
  {
    id: "clipboard_direction",
    category: "clipboard",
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
    id: "max_file_mb",
    category: "clipboard",
    title: "Max file transfer size (MiB)",
    description: "Optional single-file transfer size limit in MiB (0 = unlimited).",
  },
  {
    id: "lan_discovery_enabled",
    category: "network",
    title: "LAN mDNS discovery",
    description: "Advertise this computer's connection number on your local network.",
  },
  {
    id: "auto_reconnect",
    category: "network",
    title: "Auto-reconnect paired peers",
    description: "Resume encrypted QUIC sessions automatically after sleep or Wi-Fi drops.",
  },
  {
    id: "blocked_extensions",
    category: "security",
    title: "Blocked file extensions",
    description: "Comma-separated file extensions blocked on send and receive (e.g. exe, bat, ps1).",
  },
  {
    id: "panic_hotkey",
    category: "security",
    title: "Local panic hotkey",
    description: "Immediately releases all held keys and returns control locally without network.",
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
    id: "check_updates",
    category: "diagnostics",
    title: "Check GitHub Releases for updates",
    description: "Opt-in check against github.com/Jones-peter/DriftPad/releases (never runs automatically).",
  },
];

const CATEGORY_ICON_MAP: Record<SettingCategory, { tone: IconTone; icon: ReactNode }> = {
  switching: { tone: "blue", icon: <CursorSwitchIcon size={15} /> },
  keyboard: { tone: "teal", icon: <KeyboardIcon size={15} /> },
  clipboard: { tone: "green", icon: <ClipboardIcon size={15} /> },
  network: { tone: "blue", icon: <NetworkIcon size={15} /> },
  security: { tone: "red", icon: <ShieldIcon size={15} /> },
  appearance: { tone: "amber", icon: <DeskIcon size={15} /> },
  diagnostics: { tone: "slate", icon: <ActivityIcon size={15} /> },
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
  const [selectedCategory, setSelectedCategory] = useState<SettingsSectionFilter>("all");
  const [settingsQuery, setSettingsQuery] = useState("");
  const [diagnosticsJson, setDiagnosticsJson] = useState<string | null>(null);
  const [updateResult, setUpdateResult] = useState<UpdateCheckResult | null>(null);
  const [updateError, setUpdateError] = useState<string | null>(null);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [installingUpdate, setInstallingUpdate] = useState(false);
  const [installMessage, setInstallMessage] = useState<string | null>(null);

  const isSearching = settingsQuery.trim().length > 0;

  const visibleItems = useMemo(() => {
    const matched = filterSettingsCatalog(settingsQuery, SETTINGS_CATALOG);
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
          <input
            type="number"
            min={0}
            max={48}
            disabled={locked}
            className="dp-input dp-input--compact dp-mono"
            aria-label={item.title}
            value={s.corner_dead_zone_dip}
            onChange={(e) =>
              onUpdateConfig((cfg) => ({
                ...cfg,
                settings: { ...cfg.settings, corner_dead_zone_dip: Number(e.target.value) || 0 },
              }))
            }
          />
        );
      case "pointer_gain_percent":
        return (
          <input
            type="number"
            min={25}
            max={400}
            step={25}
            disabled={locked}
            className="dp-input dp-input--compact dp-mono"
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
        );
      case "clipboard_direction":
        return (
          <select
            className="dp-select dp-select--compact"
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
        );
      case "file_transfer_direction":
        return (
          <select
            className="dp-select dp-select--compact"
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
                const info = await checkForGithubUpdate(snapshot.version);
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
                <span>{cat.label}</span>
              </button>
            );
          })}
        </nav>
      </aside>

      <section className="dp-ios-detail" aria-label={activeHeading}>
        <h2 className="dp-page-heading">{activeHeading}</h2>
        <p className="dp-page-subtitle dp-settings-subtitle">{t("settings.subtitle")}</p>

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
          <GroupedSection title={t("settings.networkSummary")}>
            <GroupedRow
              icon={
                <GroupedIconBadge tone="blue">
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
                <GroupedIconBadge tone="blue">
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
            <div className="dp-empty-state">{t("settings.emptySearch")}</div>
          </GroupedSection>
        ) : (
          groupedCategories.map(({ category, items }) => {
            const catMeta = CATEGORY_ICON_MAP[category];
            return (
              <GroupedSection key={category} title={t(`settings.cat.${category}`)}>
                {items.map((item) => {
                  const locked = isSettingLocked(item.id, snapshot.locked_settings);
                  return (
                    <GroupedRow
                      key={item.id}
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
                  );
                })}
              </GroupedSection>
            );
          })
        )}

        {updateError && (
          <div style={{ marginTop: "0.75rem" }}>
            <NoticeBanner tone="warn">{updateError}</NoticeBanner>
          </div>
        )}

        {updateResult && (
          <GroupedSection title="Software update">
            <GroupedRow
              icon={
                <GroupedIconBadge tone={updateResult.hasUpdate ? "blue" : "green"}>
                  <ActivityIcon size={15} />
                </GroupedIconBadge>
              }
              title={
                updateResult.hasUpdate
                  ? `Update available: ${updateResult.latestTag}`
                  : `Driftpad v${updateResult.currentVersion} is up to date`
              }
              description={
                updateResult.publishedAt
                  ? `Current version v${updateResult.currentVersion} · Released ${updateResult.publishedAt.slice(0, 10)}`
                  : `Current version v${updateResult.currentVersion}`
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

        {!isSearching && (selectedCategory === "all" || selectedCategory === "diagnostics") && (
          <GroupedSection title={t("settings.about")}>
            <GroupedRow
              icon={<DriftpadLogo size={28} />}
              title="DriftPad"
              description={`One keyboard and mouse across your systems · protocol v${snapshot.protocol_version}`}
              trailing={<span className="dp-mono">v{snapshot.version}</span>}
            />
          </GroupedSection>
        )}

        {diagnosticsJson && <pre className="dp-diag-pre">{diagnosticsJson}</pre>}
      </section>
    </main>
  );
}
