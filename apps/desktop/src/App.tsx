import { useEffect, useMemo, useState, type KeyboardEvent, type PointerEvent } from "react";
import {
  connectToPeer,
  createFallbackSnapshot,
  exportAuditLogJson,
  exportRedactedDiagnostics,
  fetchUiSnapshot,
  panicRelease,
  persistUiConfig,
  requestPairingCode,
  revokePeer,
  type DaemonPersistentConfig,
  type UiSnapshotData,
} from "./daemonClient";
import {
  computeDipDimensions,
  filterSettingsCatalog,
  findSharedSeams,
  isSettingLocked,
  snapMonitorPosition,
  type DeskMonitorEntry,
  type SettingCatalogItem,
} from "./deskLayout";
import { t } from "./i18n";

type ActiveTab = "arrange" | "transfers" | "devices" | "settings";

interface QueuedTransfer {
  id: string;
  name: string;
  sizeBytes: number;
  target: string;
  progress: number;
  status: "queued" | "paused" | "verified";
}

const CANVAS_SCALE = 0.14;
const CANVAS_ORIGIN_X = 96;
const CANVAS_ORIGIN_Y = 96;

const SETTINGS_CATALOG: SettingCatalogItem[] = [
  {
    id: "corner_dead_zone_dip",
    category: "switching",
    title: "Corner dead-zone (DIP)",
    description: "Prevents accidental screen switches when clicking window close corners.",
  },
  {
    id: "double_tap_edge",
    category: "switching",
    title: "Double-tap edge to switch",
    description: "Require bumping the screen edge twice before crossing.",
  },
  {
    id: "fullscreen_protection",
    category: "switching",
    title: "Game & fullscreen protection",
    description: "Keep the cursor locked locally while a fullscreen game or video is focused.",
  },
  {
    id: "translate_ctrl_cmd",
    category: "keyboard",
    title: "Translate Ctrl <-> Cmd",
    description: "Map Windows/Linux Ctrl shortcuts to macOS Command automatically.",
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
    id: "blocked_extensions",
    category: "security",
    title: "Blocked file extensions",
    description: "Comma-separated file extensions blocked on send and receive (e.g. exe, bat, ps1).",
  },
  {
    id: "lan_discovery_enabled",
    category: "network",
    title: "LAN mDNS discovery",
    description: "Advertise this computer on your local network for one-click pairing.",
  },
  {
    id: "auto_reconnect",
    category: "network",
    title: "Auto-reconnect paired peers",
    description: "Resume encrypted QUIC sessions automatically after sleep or Wi-Fi drops.",
  },
  {
    id: "panic_hotkey",
    category: "security",
    title: "Local panic hotkey",
    description: "Immediately releases all held keys and returns control locally without network.",
  },
  {
    id: "autostart",
    category: "appearance",
    title: "Launch at sign-in",
    description: "Start Driftpad in the system tray automatically when you log in.",
  },
  {
    id: "cursor_ripple",
    category: "appearance",
    title: "Cursor 'find me' ripple",
    description: "Briefly highlight the cursor when crossing onto another computer.",
  },
  {
    id: "diagnostics_export",
    category: "diagnostics",
    title: "One-click diagnostics export",
    description: "Export OS capabilities, layout geometry, and link settings with zero private data.",
  },
  {
    id: "audit_export",
    category: "security",
    title: "Local audit log export (JSON)",
    description: "Export tamper-evident BLAKE3-chained pairing, connection, and transfer metadata (zero contents).",
  },
];

export function App() {
  const [snapshot, setSnapshot] = useState<UiSnapshotData>(() => createFallbackSnapshot());
  const [activeTab, setActiveTab] = useState<ActiveTab>("arrange");
  const [showOnboarding, setShowOnboarding] = useState(false);
  const [onboardingStep, setOnboardingStep] = useState<1 | 2 | 3>(1);
  const [pairingCode, setPairingCode] = useState<string | null>(null);
  const [peerAddress, setPeerAddress] = useState("192.168.1.42:24800");
  const [peerCodeInput, setPeerCodeInput] = useState("");
  const [pairNotice, setPairNotice] = useState<string | null>(null);
  const [dragState, setDragState] = useState<{
    key: string;
    startClientX: number;
    startClientY: number;
    origX: number;
    origY: number;
  } | null>(null);
  const [previewCursor, setPreviewCursor] = useState(false);
  const [cursorPhase, setCursorPhase] = useState(0);
  const [settingsQuery, setSettingsQuery] = useState("");
  const [diagnosticsJson, setDiagnosticsJson] = useState<string | null>(null);
  const [transfers, setTransfers] = useState<QueuedTransfer[]>([]);
  const [transferTarget, setTransferTarget] = useState("Laptop (unpaired preview)");

  useEffect(() => {
    void fetchUiSnapshot().then((loaded) => {
      setSnapshot(loaded);
      if (!loaded.config.onboarding_completed) {
        setShowOnboarding(true);
      }
      if (loaded.active_pairing_code) {
        setPairingCode(loaded.active_pairing_code);
      }
    });
  }, []);

  const theme = snapshot.config.settings.theme;
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  useEffect(() => {
    if (!previewCursor) return;
    const id = window.setInterval(() => {
      setCursorPhase((prev) => (prev + 4) % 100);
    }, 60);
    return () => window.clearInterval(id);
  }, [previewCursor]);

  const updateConfig = (updater: (prev: DaemonPersistentConfig) => DaemonPersistentConfig) => {
    setSnapshot((prev) => {
      const nextConfig = updater(prev.config);
      void persistUiConfig(nextConfig);
      return { ...prev, config: nextConfig };
    });
  };

  const monitors = snapshot.config.desk_monitors;
  const seams = useMemo(() => findSharedSeams(monitors), [monitors]);
  const filteredSettings = useMemo(
    () => filterSettingsCatalog(settingsQuery, SETTINGS_CATALOG),
    [settingsQuery],
  );

  const handleMonitorPointerDown = (mon: DeskMonitorEntry, e: PointerEvent<HTMLButtonElement>) => {
    e.currentTarget.setPointerCapture(e.pointerId);
    setDragState({
      key: mon.key,
      startClientX: e.clientX,
      startClientY: e.clientY,
      origX: mon.desk_x_dip,
      origY: mon.desk_y_dip,
    });
  };

  const handleMonitorPointerMove = (e: PointerEvent<HTMLButtonElement>) => {
    if (!dragState) return;
    const dxDip = (e.clientX - dragState.startClientX) / CANVAS_SCALE;
    const dyDip = (e.clientY - dragState.startClientY) / CANVAS_SCALE;
    const snapped = snapMonitorPosition(
      dragState.key,
      dragState.origX + dxDip,
      dragState.origY + dyDip,
      monitors,
    );
    updateConfig((cfg) => ({
      ...cfg,
      desk_monitors: cfg.desk_monitors.map((m) =>
        m.key === dragState.key
          ? { ...m, desk_x_dip: snapped.xDip, desk_y_dip: snapped.yDip }
          : m,
      ),
    }));
  };

  const handleMonitorPointerUp = () => {
    setDragState(null);
  };

  const handleMonitorKeyDown = (mon: DeskMonitorEntry, e: KeyboardEvent<HTMLButtonElement>) => {
    const step = e.shiftKey ? 96 : 24;
    let dx = 0;
    let dy = 0;
    if (e.key === "ArrowLeft") dx = -step;
    else if (e.key === "ArrowRight") dx = step;
    else if (e.key === "ArrowUp") dy = -step;
    else if (e.key === "ArrowDown") dy = step;
    else return;

    e.preventDefault();
    const snapped = snapMonitorPosition(
      mon.key,
      mon.desk_x_dip + dx,
      mon.desk_y_dip + dy,
      monitors,
    );
    updateConfig((cfg) => ({
      ...cfg,
      desk_monitors: cfg.desk_monitors.map((m) =>
        m.key === mon.key ? { ...m, desk_x_dip: snapped.xDip, desk_y_dip: snapped.yDip } : m,
      ),
    }));
  };

  const handleGenerateCode = async () => {
    setPairNotice(null);
    try {
      const code = await requestPairingCode(60);
      setPairingCode(code);
    } catch (err) {
      setPairNotice(err instanceof Error ? err.message : "Could not generate pairing code.");
    }
  };

  const handleConnectPeer = async () => {
    setPairNotice(null);
    if (!/^\d{6}$/.test(peerCodeInput.trim())) {
      setPairNotice(t("error.invalidCode"));
      return;
    }
    if (!peerAddress.includes(":")) {
      setPairNotice(t("error.invalidAddress"));
      return;
    }
    try {
      const msg = await connectToPeer(peerAddress.trim(), peerCodeInput.trim());
      setPairNotice(msg);
      const refreshed = await fetchUiSnapshot();
      setSnapshot(refreshed);
    } catch (err) {
      setPairNotice(err instanceof Error ? err.message : "Pairing failed.");
    }
  };

  const handleExportDiagnostics = async () => {
    const json = await exportRedactedDiagnostics(snapshot);
    setDiagnosticsJson(json);
  };

  const handleExportAuditLog = async () => {
    const json = await exportAuditLogJson(snapshot);
    setDiagnosticsJson(json);
  };

  const firstSeam = seams[0];

  return (
    <div className="dp-shell">
      <header className="dp-topbar">
        <div className="dp-brand">
          <h1>{t("app.title")}</h1>
          <nav className="dp-nav" role="tablist" aria-label="Primary navigation">
            {(["arrange", "transfers", "devices", "settings"] as const).map((tab) => (
              <button
                key={tab}
                type="button"
                role="tab"
                className="dp-tab"
                aria-selected={activeTab === tab}
                onClick={() => setActiveTab(tab)}
              >
                {t(`nav.${tab}`)}
              </button>
            ))}
          </nav>
        </div>

        <div className="dp-controls">
          <div className="dp-status-pill" role="status" aria-live="polite">
            <span className="dp-dot" aria-hidden="true" />
            <span>{t("status.local")}</span>
            <span className="dp-mono">v{snapshot.version}</span>
          </div>

          <button
            type="button"
            className="dp-button dp-button--primary"
            onClick={() => {
              setOnboardingStep(3);
              setShowOnboarding(true);
            }}
          >
            {t("action.pairComputer")}
          </button>

          <button
            type="button"
            className="dp-button"
            onClick={() =>
              updateConfig((cfg) => ({
                ...cfg,
                settings: {
                  ...cfg.settings,
                  theme: cfg.settings.theme === "dark" ? "light" : "dark",
                },
              }))
            }
          >
            {theme === "dark" ? t("theme.toggle.toLight") : t("theme.toggle.toDark")}
          </button>
        </div>
      </header>

      {activeTab === "arrange" && (
        <main className="dp-arrange-view" aria-label={t("desk.ariaLabel")}>
          <section className="dp-desk-canvas">
            <p className="dp-desk-hint">{t("desk.hint")}</p>

            {monitors.map((mon) => {
              const { widthDip, heightDip } = computeDipDimensions(
                mon.phys_width,
                mon.phys_height,
                mon.scale_percent,
              );
              const left = CANVAS_ORIGIN_X + mon.desk_x_dip * CANVAS_SCALE;
              const top = CANVAS_ORIGIN_Y + mon.desk_y_dip * CANVAS_SCALE;
              const width = Math.max(120, widthDip * CANVAS_SCALE);
              const height = Math.max(84, heightDip * CANVAS_SCALE);

              return (
                <button
                  key={mon.key}
                  type="button"
                  className={`dp-monitor-node ${mon.is_local ? "dp-monitor-node--local" : ""} ${
                    mon.online ? "" : "dp-monitor-node--offline"
                  }`}
                  style={{ left, top, width, height }}
                  aria-label={`${mon.machine_name}, ${mon.phys_width} by ${mon.phys_height} at ${mon.scale_percent} percent`}
                  onPointerDown={(e) => handleMonitorPointerDown(mon, e)}
                  onPointerMove={handleMonitorPointerMove}
                  onPointerUp={handleMonitorPointerUp}
                  onKeyDown={(e) => handleMonitorKeyDown(mon, e)}
                >
                  <div className="dp-monitor-head">
                    <span>{mon.machine_name}</span>
                    <span
                      className={`dp-dot ${mon.online ? "" : "dp-dot--warn"}`}
                      title={mon.online ? t("status.online") : t("status.offline")}
                    />
                  </div>
                  <div className="dp-monitor-sub dp-mono">
                    {mon.phys_width}×{mon.phys_height} · {mon.scale_percent}%
                  </div>
                </button>
              );
            })}

            {seams.map((seam) => {
              const left = CANVAS_ORIGIN_X + seam.x1 * CANVAS_SCALE - (seam.orientation === "vertical" ? 2 : 0);
              const top = CANVAS_ORIGIN_Y + seam.y1 * CANVAS_SCALE - (seam.orientation === "horizontal" ? 2 : 0);
              const width =
                seam.orientation === "vertical"
                  ? 4
                  : Math.max(8, (seam.x2 - seam.x1) * CANVAS_SCALE);
              const height =
                seam.orientation === "horizontal"
                  ? 4
                  : Math.max(8, (seam.y2 - seam.y1) * CANVAS_SCALE);
              return (
                <div
                  key={seam.id}
                  className="dp-seam-line"
                  style={{ left, top, width, height }}
                  aria-hidden="true"
                />
              );
            })}

            {previewCursor && firstSeam && (
              <div
                className="dp-ghost-cursor"
                style={{
                  left:
                    CANVAS_ORIGIN_X +
                    firstSeam.x1 * CANVAS_SCALE +
                    (firstSeam.orientation === "vertical" ? (cursorPhase - 50) * 1.4 : 0),
                  top:
                    CANVAS_ORIGIN_Y +
                    ((firstSeam.y1 + firstSeam.y2) / 2) * CANVAS_SCALE +
                    (firstSeam.orientation === "horizontal" ? (cursorPhase - 50) * 1.4 : 0),
                }}
                aria-hidden="true"
              />
            )}
          </section>

          <footer className="dp-desk-footer">
            <div className="dp-controls">
              <span>
                {t("desk.seamCount")}: <strong className="dp-mono">{seams.length}</strong>
              </span>
              <span>·</span>
              <span>{t("desk.cornerGuard")}</span>
            </div>

            <div className="dp-controls">
              <button
                type="button"
                className="dp-button"
                onClick={() => setPreviewCursor((p) => !p)}
              >
                {previewCursor ? t("action.stopPreview") : t("action.previewCursor")}
              </button>
              <button
                type="button"
                className="dp-button"
                onClick={() =>
                  updateConfig((cfg) => ({
                    ...cfg,
                    settings: {
                      ...cfg.settings,
                      lock_cursor_to_screen: !cfg.settings.lock_cursor_to_screen,
                    },
                  }))
                }
              >
                {snapshot.config.settings.lock_cursor_to_screen
                  ? t("action.unlockScreen")
                  : t("action.lockScreen")}
              </button>
              <button
                type="button"
                className="dp-button dp-button--warn"
                onClick={() => void panicRelease()}
              >
                {t("action.panicRelease")} ({snapshot.config.settings.panic_hotkey})
              </button>
            </div>
          </footer>
        </main>
      )}

      {activeTab === "transfers" && (
        <main className="dp-page">
          <h2>{t("transfers.title")}</h2>
          <section className="dp-shelf-zone" aria-label={t("transfers.shelfTitle")}>
            <div className="dp-controls" style={{ justifyContent: "space-between", marginBottom: "0.75rem" }}>
              <strong>{t("transfers.shelfTitle")}</strong>
              <label>
                {t("transfers.targetLabel")}{" "}
                <select
                  className="dp-select"
                  value={transferTarget}
                  onChange={(e) => setTransferTarget(e.target.value)}
                >
                  <option value="Laptop (unpaired preview)">Laptop (unpaired preview)</option>
                  {snapshot.peers
                    .filter((p) => !p.revoked)
                    .map((p) => (
                      <option key={p.peer_id_hex} value={p.display_name}>
                        {p.display_name}
                      </option>
                    ))}
                </select>
              </label>
            </div>
            <p className="dp-setting-desc">{t("transfers.shelfHint")}</p>
            <input
              type="file"
              multiple
              aria-label={t("transfers.selectFiles")}
              onChange={(e) => {
                const files = Array.from(e.target.files ?? []);
                if (files.length === 0) return;
                setTransfers((prev) => [
                  ...files.map((f, idx) => ({
                    id: `${Date.now()}-${idx}`,
                    name: f.name,
                    sizeBytes: f.size,
                    target: transferTarget,
                    progress: 0,
                    status: "queued" as const,
                  })),
                  ...prev,
                ]);
              }}
            />
          </section>

          {transfers.length === 0 ? (
            <p className="dp-setting-desc">{t("transfers.empty")}</p>
          ) : (
            <table className="dp-table">
              <thead>
                <tr>
                  <th>File</th>
                  <th>Target</th>
                  <th>Size</th>
                  <th>Status</th>
                  <th>Control</th>
                </tr>
              </thead>
              <tbody>
                {transfers.map((tr) => (
                  <tr key={tr.id}>
                    <td>{tr.name}</td>
                    <td>{tr.target}</td>
                    <td className="dp-mono">{tr.sizeBytes.toLocaleString()} B</td>
                    <td>{tr.status === "verified" ? "BLAKE3 verified" : tr.status}</td>
                    <td>
                      <button
                        type="button"
                        className="dp-button"
                        onClick={() =>
                          setTransfers((prev) =>
                            prev.map((item) =>
                              item.id === tr.id
                                ? {
                                    ...item,
                                    status: item.status === "paused" ? "queued" : "paused",
                                  }
                                : item,
                            ),
                          )
                        }
                      >
                        {tr.status === "paused" ? "Resume" : "Pause"}
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </main>
      )}

      {activeTab === "devices" && (
        <main className="dp-page">
          <h2>{t("devices.title")}</h2>
          {snapshot.peers.length === 0 ? (
            <p className="dp-setting-desc">{t("devices.empty")}</p>
          ) : (
            <table className="dp-table">
              <thead>
                <tr>
                  <th>Name</th>
                  <th>{t("devices.fingerprint")}</th>
                  <th>Status</th>
                  <th>Action</th>
                </tr>
              </thead>
              <tbody>
                {snapshot.peers.map((peer) => (
                  <tr key={peer.peer_id_hex}>
                    <td>{peer.display_name}</td>
                    <td className="dp-mono">{peer.peer_id_hex.slice(0, 12)}</td>
                    <td>
                      {peer.revoked ? t("devices.status.revoked") : t("devices.status.pinned")}
                    </td>
                    <td>
                      {!peer.revoked && (
                        <button
                          type="button"
                          className="dp-button dp-button--warn"
                          onClick={async () => {
                            await revokePeer(peer.peer_id_hex);
                            setSnapshot(await fetchUiSnapshot());
                          }}
                        >
                          {t("action.revoke")}
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </main>
      )}

      {activeTab === "settings" && (
        <main className="dp-page">
          <h2>{t("settings.title")}</h2>
          {snapshot.locked_settings.length > 0 && (
            <div className="dp-notice" role="status">
              <strong>{t("settings.policyBanner")}</strong>{" "}
              <span className="dp-mono">({snapshot.policy_source})</span> —{" "}
              {snapshot.locked_settings.length} setting(s) locked.
            </div>
          )}
          <input
            type="search"
            className="dp-input dp-search-input"
            placeholder={t("settings.searchPlaceholder")}
            aria-label={t("settings.searchPlaceholder")}
            value={settingsQuery}
            onChange={(e) => setSettingsQuery(e.target.value)}
          />

          {filteredSettings.length === 0 ? (
            <p className="dp-setting-desc">{t("settings.emptySearch")}</p>
          ) : (
            <div>
              {filteredSettings.map((item) => {
                const locked = isSettingLocked(item.id, snapshot.locked_settings);
                return (
                  <div key={item.id} className="dp-setting-row" aria-disabled={locked}>
                    <div className="dp-setting-meta">
                      <span className="dp-setting-cat">{t(`settings.cat.${item.category}`)}</span>
                      <strong>
                        {item.title}{" "}
                        {locked && (
                          <span className="dp-lock-badge">{t("settings.lockedBadge")}</span>
                        )}
                      </strong>
                      <span className="dp-setting-desc">{item.description}</span>
                    </div>

                    <div>
                      {item.id === "corner_dead_zone_dip" && (
                        <input
                          type="number"
                          min={0}
                          max={48}
                          disabled={locked}
                          className="dp-input dp-mono"
                          aria-label={item.title}
                          value={snapshot.config.settings.corner_dead_zone_dip}
                          onChange={(e) =>
                            updateConfig((cfg) => ({
                              ...cfg,
                              settings: {
                                ...cfg.settings,
                                corner_dead_zone_dip: Number(e.target.value) || 0,
                              },
                            }))
                          }
                        />
                      )}
                      {item.id === "clipboard_direction" && (
                        <select
                          className="dp-select"
                          disabled={locked}
                          aria-label={item.title}
                          value={snapshot.config.settings.clipboard_direction}
                          onChange={(e) =>
                            updateConfig((cfg) => ({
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
                      )}
                      {item.id === "file_transfer_direction" && (
                        <select
                          className="dp-select"
                          disabled={locked}
                          aria-label={item.title}
                          value={snapshot.config.settings.file_transfer_direction}
                          onChange={(e) =>
                            updateConfig((cfg) => ({
                              ...cfg,
                              settings: {
                                ...cfg.settings,
                                file_transfer_direction: e.target.value,
                              },
                            }))
                          }
                        >
                          <option value="bidirectional">Bidirectional</option>
                          <option value="send_only">Send only</option>
                          <option value="receive_only">Receive only</option>
                          <option value="off">Off</option>
                        </select>
                      )}
                      {item.id === "max_file_mb" && (
                        <input
                          type="number"
                          min={0}
                          max={102400}
                          disabled={locked}
                          className="dp-input dp-mono"
                          aria-label={item.title}
                          value={snapshot.config.settings.max_file_mb}
                          onChange={(e) =>
                            updateConfig((cfg) => ({
                              ...cfg,
                              settings: {
                                ...cfg.settings,
                                max_file_mb: Math.max(0, Number(e.target.value) || 0),
                              },
                            }))
                          }
                        />
                      )}
                      {item.id === "blocked_extensions" && (
                        <input
                          type="text"
                          disabled={locked}
                          className="dp-input dp-mono"
                          aria-label={item.title}
                          placeholder="exe, bat, ps1"
                          value={snapshot.config.settings.blocked_extensions.join(", ")}
                          onChange={(e) =>
                            updateConfig((cfg) => ({
                              ...cfg,
                              settings: {
                                ...cfg.settings,
                                blocked_extensions: e.target.value
                                  .split(",")
                                  .map((s) => s.trim().replace(/^\./, "").toLowerCase())
                                  .filter(Boolean),
                              },
                            }))
                          }
                        />
                      )}
                      {item.id === "panic_hotkey" && (
                        <span className="dp-mono">{snapshot.config.settings.panic_hotkey}</span>
                      )}
                      {item.id === "diagnostics_export" && (
                        <button
                          type="button"
                          className="dp-button"
                          onClick={() => void handleExportDiagnostics()}
                        >
                          {t("action.exportDiagnostics")}
                        </button>
                      )}
                      {item.id === "audit_export" && (
                        <button
                          type="button"
                          className="dp-button"
                          onClick={() => void handleExportAuditLog()}
                        >
                          {t("action.exportAuditLog")}
                        </button>
                      )}
                      {(item.id === "double_tap_edge" ||
                        item.id === "fullscreen_protection" ||
                        item.id === "translate_ctrl_cmd" ||
                        item.id === "natural_scroll" ||
                        item.id === "lan_discovery_enabled" ||
                        item.id === "auto_reconnect" ||
                        item.id === "autostart" ||
                        item.id === "cursor_ripple") && (
                        <input
                          type="checkbox"
                          disabled={locked}
                          aria-label={item.title}
                          checked={Boolean(snapshot.config.settings[item.id])}
                          onChange={(e) =>
                            updateConfig((cfg) => ({
                              ...cfg,
                              settings: { ...cfg.settings, [item.id]: e.target.checked },
                            }))
                          }
                        />
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          )}

          {diagnosticsJson && <pre className="dp-diag-pre">{diagnosticsJson}</pre>}
        </main>
      )}

      {showOnboarding && (
        <div className="dp-modal-backdrop" role="dialog" aria-modal="true" aria-label={t("onboarding.title")}>
          <div className="dp-modal">
            <h2 style={{ marginTop: 0 }}>{t("onboarding.title")}</h2>

            {onboardingStep === 1 && (
              <div>
                <strong>{t("onboarding.step.role")}</strong>
                <div className="dp-role-grid">
                  <button
                    type="button"
                    className="dp-role-choice"
                    aria-pressed={snapshot.config.role === "server"}
                    onClick={() => updateConfig((cfg) => ({ ...cfg, role: "server" }))}
                  >
                    <strong>{t("role.server.title")}</strong>
                    <p className="dp-setting-desc">{t("role.server.desc")}</p>
                  </button>
                  <button
                    type="button"
                    className="dp-role-choice"
                    aria-pressed={snapshot.config.role === "client"}
                    onClick={() => updateConfig((cfg) => ({ ...cfg, role: "client" }))}
                  >
                    <strong>{t("role.client.title")}</strong>
                    <p className="dp-setting-desc">{t("role.client.desc")}</p>
                  </button>
                </div>
                <div className="dp-controls" style={{ justifyContent: "flex-end" }}>
                  <button
                    type="button"
                    className="dp-button dp-button--primary"
                    onClick={() => setOnboardingStep(2)}
                  >
                    {t("action.next")}
                  </button>
                </div>
              </div>
            )}

            {onboardingStep === 2 && (
              <div>
                <strong>{t("onboarding.step.permissions")}</strong>
                <p className="dp-setting-desc">
                  {snapshot.platform_report.required_permissions.length === 0
                    ? t("onboarding.permissions.ready")
                    : t("onboarding.permissions.needed")}
                </p>
                <div className="dp-notice dp-mono">
                  {snapshot.platform_report.os} · {snapshot.platform_report.compositor_detail}
                </div>
                {snapshot.platform_report.required_permissions.map((perm) => (
                  <div key={perm} className="dp-notice">
                    {perm}
                  </div>
                ))}
                <div className="dp-controls" style={{ justifyContent: "space-between", marginTop: "1rem" }}>
                  <button type="button" className="dp-button" onClick={() => setOnboardingStep(1)}>
                    {t("action.back")}
                  </button>
                  <button
                    type="button"
                    className="dp-button dp-button--primary"
                    onClick={() => setOnboardingStep(3)}
                  >
                    {t("action.next")}
                  </button>
                </div>
              </div>
            )}

            {onboardingStep === 3 && (
              <div>
                <strong>{t("onboarding.step.pair")}</strong>
                <p className="dp-setting-desc">{t("onboarding.pair.hostHint")}</p>
                <button type="button" className="dp-button" onClick={() => void handleGenerateCode()}>
                  {t("action.generateCode")}
                </button>
                {pairingCode && (
                  <>
                    <div className="dp-pairing-code">
                      {pairingCode.slice(0, 3)} {pairingCode.slice(3)}
                    </div>
                    <p className="dp-setting-desc">{t("onboarding.pair.expires")}</p>
                  </>
                )}

                <hr style={{ borderColor: "var(--dp-border)", margin: "1rem 0" }} />

                <p className="dp-setting-desc">{t("onboarding.pair.joinHint")}</p>
                <div className="dp-controls" style={{ flexWrap: "wrap" }}>
                  <input
                    className="dp-input dp-mono"
                    aria-label={t("onboarding.pair.addressLabel")}
                    value={peerAddress}
                    onChange={(e) => setPeerAddress(e.target.value)}
                    placeholder="192.168.1.42:24800"
                  />
                  <input
                    className="dp-input dp-mono"
                    aria-label={t("onboarding.pair.codeLabel")}
                    value={peerCodeInput}
                    onChange={(e) => setPeerCodeInput(e.target.value)}
                    placeholder="482910"
                    maxLength={6}
                  />
                  <button
                    type="button"
                    className="dp-button dp-button--primary"
                    onClick={() => void handleConnectPeer()}
                  >
                    {t("action.connectPair")}
                  </button>
                </div>

                {pairNotice && <div className="dp-notice">{pairNotice}</div>}

                <div className="dp-controls" style={{ justifyContent: "space-between", marginTop: "1rem" }}>
                  <button type="button" className="dp-button" onClick={() => setOnboardingStep(2)}>
                    {t("action.back")}
                  </button>
                  <button
                    type="button"
                    className="dp-button dp-button--primary"
                    onClick={() => {
                      updateConfig((cfg) => ({ ...cfg, onboarding_completed: true }));
                      setShowOnboarding(false);
                    }}
                  >
                    {t("action.finishSetup")}
                  </button>
                </div>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
