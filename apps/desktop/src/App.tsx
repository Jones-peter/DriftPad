import { useEffect, useMemo, useState, type KeyboardEvent, type PointerEvent } from "react";
import { DriftpadLogo } from "./components/DriftpadLogo";
import {
  checkForGithubUpdate,
  connectByConnectionNumber,
  createFallbackSnapshot,
  deletePeer,
  exportAuditLogJson,
  exportRedactedDiagnostics,
  fetchDiscoveredLanPeers,
  fetchLivePeerMetrics,
  fetchUiSnapshot,
  panicRelease,
  persistUiConfig,
  revokePeer,
  sendPathsToPeer,
  setTransfersPaused,
  subscribeIdentifyEvents,
  subscribeTransferProgress,
  triggerIdentifyBroadcast,
  type DaemonPersistentConfig,
  type DiscoveredLanPeer,
  type LivePeerMetric,
  type TransferProgressEvent,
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

type ActiveTab = "home" | "arrange" | "transfers" | "settings";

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
const CANVAS_ORIGIN_Y = 72;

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
    description: "Advertise this computer's connection number on your local network.",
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
    title: "Cursor crossing indicator",
    description: "Briefly highlight the cursor when crossing onto another computer.",
  },
  {
    id: "diagnostics_export",
    category: "diagnostics",
    title: "Export diagnostics",
    description: "Export OS capabilities, layout geometry, and link settings with zero private data.",
  },
  {
    id: "audit_export",
    category: "security",
    title: "Export audit log (JSON)",
    description: "Export BLAKE3-chained pairing, connection, and file transfer metadata.",
  },
  {
    id: "check_updates",
    category: "diagnostics",
    title: "Check GitHub Releases for updates",
    description: "Opt-in check against github.com/Jones-peter/DriftPad/releases (never runs automatically).",
  },
];

export function App() {
  // Desktop-wide always-on-top frameless Identify overlay window mode (?identify=N&name=...)
  const overlayParams =
    typeof window !== "undefined" ? new URLSearchParams(window.location.search) : null;
  const overlayIdentifyNum = overlayParams?.get("identify");
  if (overlayIdentifyNum) {
    const overlayName = overlayParams?.get("name") ?? "Driftpad";
    return (
      <div className="dp-overlay-window" role="status" aria-live="assertive">
        <span className="dp-identify-digit">{overlayIdentifyNum}</span>
        <span className="dp-identify-label">{overlayName}</span>
      </div>
    );
  }

  return <MainApp />;
}

function MainApp() {
  const [isLoading, setIsLoading] = useState(true);
  const [snapshot, setSnapshot] = useState<UiSnapshotData>(() => createFallbackSnapshot());
  const [discoveredPeers, setDiscoveredPeers] = useState<DiscoveredLanPeer[]>([]);
  const [liveMetrics, setLiveMetrics] = useState<LivePeerMetric[]>([]);
  const [transfersPaused, setTransfersPausedState] = useState(false);
  const [sendPathInput, setSendPathInput] = useState("");
  const [transferNotice, setTransferNotice] = useState<string | null>(null);
  const [activeTab, setActiveTab] = useState<ActiveTab>("home");
  const [remoteNumberInput, setRemoteNumberInput] = useState("");
  const [manualIpInput, setManualIpInput] = useState("");
  const [connectNotice, setConnectNotice] = useState<{ kind: "ok" | "warn"; text: string } | null>(
    null,
  );
  const [connecting, setConnecting] = useState(false);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [identifyToast, setIdentifyToast] = useState<{
    screen_number: number;
    machine_name: string;
  } | null>(null);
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
  const [updateStatus, setUpdateStatus] = useState<string | null>(null);
  const [transfers, setTransfers] = useState<QueuedTransfer[]>([]);
  const [transferTarget, setTransferTarget] = useState("Screen 2");

  useEffect(() => {
    let active = true;
    const minDelay = new Promise((resolve) => window.setTimeout(resolve, 350));
    void Promise.all([fetchUiSnapshot(), fetchDiscoveredLanPeers(), minDelay]).then(
      ([loaded, nearby]) => {
        if (!active) return;
        setSnapshot(loaded);
        setDiscoveredPeers(nearby);
        setIsLoading(false);
      },
    );

    const pollId = window.setInterval(() => {
      void fetchDiscoveredLanPeers().then((nearby) => {
        if (active) setDiscoveredPeers(nearby);
      });
      void fetchLivePeerMetrics().then((metrics) => {
        if (active) setLiveMetrics(metrics);
      });
    }, 1500);

    let unlistenIdentify: (() => void) | undefined;
    void subscribeIdentifyEvents((payload) => {
      setIdentifyToast(payload);
      window.setTimeout(() => setIdentifyToast(null), 3500);
    }).then((fn) => {
      unlistenIdentify = fn;
    });

    let unlistenTransfer: (() => void) | undefined;
    void subscribeTransferProgress((ev: TransferProgressEvent) => {
      setTransfers((prev) => {
        const pct = ev.total_bytes > 0 ? Math.round((ev.bytes_done * 100) / ev.total_bytes) : 100;
        const status: QueuedTransfer["status"] =
          ev.status === "verified" ? "verified" : ev.status === "paused" ? "paused" : "queued";
        const idx = prev.findIndex((tItem) => tItem.id === ev.id);
        const updated: QueuedTransfer = {
          id: ev.id,
          name: ev.file_name,
          sizeBytes: ev.total_bytes,
          target: ev.target,
          progress: pct,
          status,
        };
        if (idx >= 0) {
          const copy = [...prev];
          copy[idx] = updated;
          return copy;
        }
        return [updated, ...prev];
      });
    }).then((fn) => {
      unlistenTransfer = fn;
    });

    return () => {
      active = false;
      window.clearInterval(pollId);
      if (unlistenIdentify) unlistenIdentify();
      if (unlistenTransfer) unlistenTransfer();
    };
  }, []);

  useEffect(() => {
    if (!previewCursor) return;
    const id = window.setInterval(() => {
      setCursorPhase((prev) => (prev + 4) % 100);
    }, 60);
    return () => window.clearInterval(id);
  }, [previewCursor]);

  const copyText = (key: string, value: string) => {
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      void navigator.clipboard.writeText(value);
    }
    setCopiedKey(key);
    window.setTimeout(() => setCopiedKey((prev) => (prev === key ? null : prev)), 1500);
  };

  const triggerIdentify = () => {
    setIdentifyToast({ screen_number: 1, machine_name: snapshot.config.machine_name });
    window.setTimeout(() => setIdentifyToast(null), 3500);
    void triggerIdentifyBroadcast();
  };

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

  const handleConnect = async (overrideNumber?: string, overrideIp?: string) => {
    const rawNum = (overrideNumber ?? remoteNumberInput).trim();
    const digits = rawNum.replace(/\D/g, "");
    if (digits.length !== 9) {
      setConnectNotice({ kind: "warn", text: t("error.invalidNumber") });
      return;
    }
    setConnecting(true);
    setConnectNotice(null);
    try {
      const msg = await connectByConnectionNumber(rawNum, overrideIp ?? manualIpInput);
      setConnectNotice({ kind: "ok", text: msg });
      setRemoteNumberInput("");
      setSnapshot(await fetchUiSnapshot());
    } catch (err) {
      setConnectNotice({
        kind: "warn",
        text: err instanceof Error ? err.message : "Connection failed.",
      });
    } finally {
      setConnecting(false);
    }
  };

  if (isLoading) {
    return (
      <div className="dp-splash" role="status" aria-live="polite">
        <DriftpadLogo size={52} />
        <h1 className="dp-splash-title">{t("loading.title")}</h1>
        <p className="dp-splash-status">{t("loading.status")}</p>
        <div className="dp-splash-bar" aria-hidden="true" />
      </div>
    );
  }

  const firstSeam = seams[0];
  const activePeers = snapshot.peers.filter((p) => !p.revoked);

  return (
    <div className="dp-shell">
      <header className="dp-header">
        <div className="dp-brand">
          <DriftpadLogo size={26} />
          <h1 className="dp-brand-name">{t("app.title")}</h1>

          <nav className="dp-nav" role="tablist" aria-label="Primary navigation">
            {(["home", "arrange", "transfers", "settings"] as const).map((tab) => (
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
          <button
            type="button"
            className="dp-button dp-button--sm"
            onClick={triggerIdentify}
          >
            {t("action.identify")}
          </button>

          <button
            type="button"
            className="dp-button dp-button--warn dp-button--sm"
            onClick={() => void panicRelease()}
          >
            {t("action.panicRelease")}
          </button>
        </div>
      </header>

      <div className="dp-main-scroll">
        {activeTab === "home" && (
          <main className="dp-page">
            {snapshot.quic_error && (
              <div className="dp-notice dp-notice--warn" style={{ marginBottom: "1rem" }}>
                <strong>Listener error:</strong> {snapshot.quic_error}
              </div>
            )}

            <section className="dp-home-grid" aria-label="Connection workspace">
              <div className="dp-home-col">
                <span className="dp-section-label">{t("home.thisComputer")}</span>

                <div>
                  <div className="dp-setting-desc">{t("home.connectionNumber")}</div>
                  <div className="dp-conn-number-row">
                    <span className="dp-conn-number">{snapshot.connection_number}</span>
                    <button
                      type="button"
                      className="dp-button dp-button--sm"
                      onClick={() => copyText("conn", snapshot.connection_number)}
                    >
                      {copiedKey === "conn" ? t("action.copied") : t("action.copy")}
                    </button>
                  </div>
                </div>

                <p className="dp-setting-desc">{t("home.thisComputerHint")}</p>

                <div className="dp-inline-meta">
                  <span className="dp-setting-desc">{t("home.lanAddress")}</span>
                  <div className="dp-controls">
                    <span className="dp-mono">{snapshot.local_lan_address}</span>
                    <button
                      type="button"
                      className="dp-button dp-button--sm"
                      onClick={() => copyText("lan", snapshot.local_lan_address)}
                    >
                      {copiedKey === "lan" ? t("action.copied") : t("action.copy")}
                    </button>
                  </div>
                </div>
              </div>

              <div className="dp-home-col">
                <span className="dp-section-label">{t("home.connectRemote")}</span>
                <p className="dp-setting-desc">{t("home.connectHint")}</p>

                <div className="dp-field-stack">
                  <label className="dp-section-label" htmlFor="remote-conn-number">
                    {t("home.remoteNumberLabel")}
                  </label>
                  <div className="dp-field-row">
                    <input
                      id="remote-conn-number"
                      className="dp-input dp-mono"
                      maxLength={11}
                      value={remoteNumberInput}
                      onChange={(e) => setRemoteNumberInput(e.target.value)}
                      placeholder="482 194 703"
                    />
                    <button
                      type="button"
                      className="dp-button dp-button--primary"
                      disabled={connecting}
                      onClick={() => void handleConnect()}
                    >
                      {connecting ? "Connecting..." : t("action.connect")}
                    </button>
                  </div>
                </div>

                {discoveredPeers.length > 0 && (
                  <div className="dp-nearby-list">
                    <span className="dp-section-label">{t("home.nearbyLan")}</span>
                    {discoveredPeers.map((peer) => (
                      <div key={peer.connection_digits} className="dp-nearby-row">
                        <span>
                          <strong>{peer.display_name}</strong>{" "}
                          <span className="dp-mono">{peer.connection_number}</span>
                        </span>
                        <button
                          type="button"
                          className="dp-button dp-button--sm"
                          onClick={() => {
                            setRemoteNumberInput(peer.connection_number);
                            void handleConnect(peer.connection_number, peer.lan_address);
                          }}
                        >
                          {t("action.connect")}
                        </button>
                      </div>
                    ))}
                  </div>
                )}

                <details className="dp-details">
                  <summary>{t("home.manualIpSummary")}</summary>
                  <div className="dp-field-stack" style={{ marginTop: "0.5rem" }}>
                    <label htmlFor="manual-ip-input">{t("home.manualIpLabel")}</label>
                    <input
                      id="manual-ip-input"
                      className="dp-input dp-mono"
                      value={manualIpInput}
                      onChange={(e) => setManualIpInput(e.target.value)}
                      placeholder="192.168.1.42:24800"
                    />
                  </div>
                </details>

                {connectNotice && (
                  <div
                    className={`dp-notice ${
                      connectNotice.kind === "ok" ? "dp-notice--ok" : "dp-notice--warn"
                    }`}
                    role="status"
                  >
                    {connectNotice.text}
                  </div>
                )}
              </div>
            </section>

            <section aria-label={t("home.recentSystems")}>
              <div className="dp-section-head">
                <h2 className="dp-page-title" style={{ margin: 0 }}>
                  {t("home.recentSystems")}
                </h2>
                <span className="dp-setting-desc">
                  Screen 1 (this computer) + {activePeers.length} connected
                </span>
              </div>

              {snapshot.peers.length === 0 ? (
                <div className="dp-notice">{t("home.recentEmpty")}</div>
              ) : (
                <table className="dp-table">
                  <thead>
                    <tr>
                      <th>Screen</th>
                      <th>Computer</th>
                      <th>{t("devices.fingerprint")}</th>
                      <th>Status</th>
                      <th>Actions</th>
                    </tr>
                  </thead>
                  <tbody>
                    {snapshot.peers.map((peer, idx) => {
                      const metric = liveMetrics.find((m) => m.peer_id_hex === peer.peer_id_hex);
                      return (
                        <tr key={peer.peer_id_hex}>
                          <td>
                            <span className="dp-screen-num">
                              {metric ? metric.screen_number : idx + 2}
                            </span>
                          </td>
                          <td>
                            <strong>{peer.display_name}</strong>
                          </td>
                          <td className="dp-mono">{peer.peer_id_hex.slice(0, 12)}</td>
                          <td>
                            {peer.revoked ? (
                              <span className="dp-tag">{t("devices.status.revoked")}</span>
                            ) : metric?.connected ? (
                              <span className="dp-tag dp-tag--ok">
                                Connected · {metric.rtt_ms} ms
                              </span>
                            ) : metric ? (
                              <span className="dp-tag dp-tag--lock">Reconnecting...</span>
                            ) : (
                              <span className="dp-tag dp-tag--ok">{t("devices.status.pinned")}</span>
                            )}
                          </td>
                          <td>
                            <div className="dp-controls">
                              {!peer.revoked && (
                                <>
                                  <button
                                    type="button"
                                    className="dp-button dp-button--sm"
                                    onClick={() => setActiveTab("arrange")}
                                  >
                                    {t("action.arrange")}
                                  </button>
                                  <button
                                    type="button"
                                    className="dp-button dp-button--warn dp-button--sm"
                                    onClick={async () => {
                                      await revokePeer(peer.peer_id_hex);
                                      setSnapshot(await fetchUiSnapshot());
                                    }}
                                  >
                                    {t("action.revoke")}
                                  </button>
                                </>
                              )}
                              <button
                                type="button"
                                className="dp-button dp-button--sm"
                                onClick={async () => {
                                  await deletePeer(peer.peer_id_hex);
                                  setSnapshot(await fetchUiSnapshot());
                                }}
                              >
                                {t("action.delete")}
                              </button>
                            </div>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              )}
            </section>
          </main>
        )}

        {activeTab === "arrange" && (
          <main style={{ display: "flex", flexDirection: "column", flex: 1 }}>
            <section
              className="dp-desk-stage"
              aria-label={t("desk.ariaLabel")}
              onPointerUp={() => setDragState(null)}
            >
              {monitors.map((mon, idx) => {
                const { widthDip, heightDip } = computeDipDimensions(
                  mon.phys_width,
                  mon.phys_height,
                  mon.scale_percent,
                );
                return (
                  <button
                    key={mon.key}
                    type="button"
                    className="dp-monitor"
                    data-local={mon.is_local}
                    style={{
                      left: `${CANVAS_ORIGIN_X + mon.desk_x_dip * CANVAS_SCALE}px`,
                      top: `${CANVAS_ORIGIN_Y + mon.desk_y_dip * CANVAS_SCALE}px`,
                      width: `${Math.max(128, widthDip * CANVAS_SCALE)}px`,
                      height: `${Math.max(82, heightDip * CANVAS_SCALE)}px`,
                    }}
                    onPointerDown={(e) => handleMonitorPointerDown(mon, e)}
                    onPointerMove={handleMonitorPointerMove}
                    onPointerUp={() => setDragState(null)}
                    onKeyDown={(e) => handleMonitorKeyDown(mon, e)}
                  >
                    <div className="dp-monitor-head">
                      <span className="dp-screen-num">{idx + 1}</span>
                      <span>{mon.machine_name}</span>
                    </div>
                    <div className="dp-monitor-sub dp-mono">
                      {mon.phys_width}x{mon.phys_height} · {mon.scale_percent}%
                    </div>
                  </button>
                );
              })}

              {seams.map((seam) => (
                <div
                  key={seam.id}
                  className="dp-seam-line"
                  style={
                    seam.orientation === "vertical"
                      ? {
                          left: `${CANVAS_ORIGIN_X + seam.x1 * CANVAS_SCALE - 2}px`,
                          top: `${CANVAS_ORIGIN_Y + seam.y1 * CANVAS_SCALE}px`,
                          width: "4px",
                          height: `${Math.max(12, (seam.y2 - seam.y1) * CANVAS_SCALE)}px`,
                        }
                      : {
                          left: `${CANVAS_ORIGIN_X + seam.x1 * CANVAS_SCALE}px`,
                          top: `${CANVAS_ORIGIN_Y + seam.y1 * CANVAS_SCALE - 2}px`,
                          width: `${Math.max(12, (seam.x2 - seam.x1) * CANVAS_SCALE)}px`,
                          height: "4px",
                        }
                  }
                />
              ))}

              {previewCursor && firstSeam && (
                <div
                  className="dp-ghost-cursor"
                  style={{
                    left: `${
                      CANVAS_ORIGIN_X + (firstSeam.x1 + (cursorPhase - 50) * 6) * CANVAS_SCALE
                    }px`,
                    top: `${CANVAS_ORIGIN_Y + ((firstSeam.y1 + firstSeam.y2) / 2) * CANVAS_SCALE}px`,
                  }}
                />
              )}
            </section>

            <div className="dp-desk-toolbar">
              <span>
                {t("desk.hint")} · <strong>{seams.length}</strong> {t("desk.seamCount")}
              </span>
              <div className="dp-controls">
                <button
                  type="button"
                  className="dp-button dp-button--sm"
                  onClick={triggerIdentify}
                >
                  {t("action.identify")}
                </button>
                <button
                  type="button"
                  className="dp-button dp-button--sm"
                  onClick={() => setPreviewCursor((v) => !v)}
                >
                  {previewCursor ? t("action.stopPreview") : t("action.previewCursor")}
                </button>
              </div>
            </div>
          </main>
        )}

        {activeTab === "transfers" && (
          <main className="dp-page">
            <h2 className="dp-page-title">{t("transfers.title")}</h2>
            <section className="dp-shelf-zone" aria-label={t("transfers.shelfTitle")}>
              <div
                className="dp-controls"
                style={{ justifyContent: "space-between", marginBottom: "0.75rem" }}
              >
                <strong>{t("transfers.shelfTitle")}</strong>
                <label className="dp-setting-desc">
                  {t("transfers.targetLabel")}{" "}
                  <select
                    className="dp-select"
                    value={transferTarget}
                    onChange={(e) => setTransferTarget(e.target.value)}
                  >
                    <option value="Screen 2">Screen 2</option>
                    {activePeers.map((p, idx) => (
                      <option key={p.peer_id_hex} value={p.display_name}>
                        Screen {idx + 2} · {p.display_name}
                      </option>
                    ))}
                  </select>
                </label>
              </div>
              <p className="dp-setting-desc" style={{ marginBottom: "0.75rem" }}>
                {t("transfers.shelfHint")}
              </p>
              <div className="dp-field-row" style={{ marginBottom: "0.75rem" }}>
                <input
                  type="text"
                  className="dp-input dp-mono"
                  placeholder="Local file or folder path (e.g. C:\Users\You\report.pdf)"
                  value={sendPathInput}
                  onChange={(e) => setSendPathInput(e.target.value)}
                />
                <button
                  type="button"
                  className="dp-button dp-button--primary"
                  onClick={async () => {
                    const targetPeer = activePeers.find(
                      (p) => p.display_name === transferTarget || p.peer_id_hex === transferTarget,
                    ) ?? activePeers[0];
                    if (!targetPeer) {
                      setTransferNotice("Connect a remote computer first.");
                      return;
                    }
                    if (!sendPathInput.trim()) return;
                    try {
                      const msg = await sendPathsToPeer(targetPeer.peer_id_hex, [
                        sendPathInput.trim(),
                      ]);
                      setTransferNotice(msg);
                      setSendPathInput("");
                    } catch (err) {
                      setTransferNotice(err instanceof Error ? err.message : "Transfer failed.");
                    }
                  }}
                >
                  Send over QUIC
                </button>
                <button
                  type="button"
                  className="dp-button"
                  onClick={async () => {
                    const next = !transfersPaused;
                    setTransfersPausedState(next);
                    await setTransfersPaused(next);
                  }}
                >
                  {transfersPaused ? "Resume all" : "Pause all"}
                </button>
              </div>
              {transferNotice && <div className="dp-notice">{transferNotice}</div>}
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
                          className="dp-button dp-button--sm"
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

        {activeTab === "settings" && (
          <main className="dp-page">
            <h2 className="dp-page-title">{t("settings.title")}</h2>

            <div className="dp-setting-list" style={{ marginBottom: "1rem" }}>
              <div className="dp-setting-row">
                <div className="dp-setting-meta">
                  <span className="dp-setting-cat">{t("settings.networkSummary")}</span>
                  <strong>
                    {t("home.lanAddress")}:{" "}
                    <span className="dp-mono">{snapshot.local_lan_address}</span>
                  </strong>
                  <span className="dp-setting-desc">
                    {t("home.connectionNumber")}:{" "}
                    <span className="dp-mono">{snapshot.connection_number}</span> · UDP{" "}
                    <span className="dp-mono">{snapshot.config.settings.listen_port}</span> ·{" "}
                    {snapshot.quic_listening ? t("status.listening") : t("status.offline")}
                  </span>
                </div>
                <button
                  type="button"
                  className="dp-button dp-button--sm"
                  onClick={() => copyText("settings-lan", snapshot.local_lan_address)}
                >
                  {copiedKey === "settings-lan" ? t("action.copied") : t("action.copy")}
                </button>
              </div>
            </div>

            {snapshot.locked_settings.length > 0 && (
              <div
                className="dp-notice dp-notice--warn"
                role="status"
                style={{ marginBottom: "1rem" }}
              >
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
              <div className="dp-setting-list">
                {filteredSettings.map((item) => {
                  const locked = isSettingLocked(item.id, snapshot.locked_settings);
                  return (
                    <div key={item.id} className="dp-setting-row" aria-disabled={locked}>
                      <div className="dp-setting-meta">
                        <span className="dp-setting-cat">{t(`settings.cat.${item.category}`)}</span>
                        <strong>
                          {item.title}
                          {locked && (
                            <span className="dp-tag dp-tag--lock">
                              {t("settings.lockedBadge")}
                            </span>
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
                                settings: {
                                  ...cfg.settings,
                                  clipboard_direction: e.target.value,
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
                            className="dp-button dp-button--sm"
                            onClick={async () =>
                              setDiagnosticsJson(await exportRedactedDiagnostics(snapshot))
                            }
                          >
                            {t("action.exportDiagnostics")}
                          </button>
                        )}
                        {item.id === "audit_export" && (
                          <button
                            type="button"
                            className="dp-button dp-button--sm"
                            onClick={async () =>
                              setDiagnosticsJson(await exportAuditLogJson(snapshot))
                            }
                          >
                            {t("action.exportAuditLog")}
                          </button>
                        )}
                        {item.id === "check_updates" && (
                          <button
                            type="button"
                            className="dp-button dp-button--sm"
                            onClick={async () => {
                              setUpdateStatus("Checking GitHub Releases...");
                              try {
                                const info = await checkForGithubUpdate(snapshot.version);
                                const stamp = info.publishedAt
                                  ? ` (published ${info.publishedAt.slice(0, 10)})`
                                  : "";
                                setUpdateStatus(
                                  info.hasUpdate
                                    ? `Latest build on GitHub: ${info.latestTag}${stamp} — download at ${info.releaseUrl}`
                                    : `Up to date (v${info.currentVersion}, latest tag ${info.latestTag}${stamp}).`,
                                );
                              } catch (err) {
                                setUpdateStatus(
                                  err instanceof Error ? err.message : "Update check failed.",
                                );
                              }
                            }}
                          >
                            {t("action.checkUpdates")}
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

            {updateStatus && (
              <div className="dp-notice" style={{ marginTop: "0.75rem" }} role="status">
                {updateStatus}
              </div>
            )}

            {diagnosticsJson && <pre className="dp-diag-pre">{diagnosticsJson}</pre>}
          </main>
        )}
      </div>

      {identifyToast !== null && (
        <div
          className="dp-identify-toast"
          role="status"
          aria-live="assertive"
          aria-label={`Screen ${identifyToast.screen_number}`}
        >
          <span className="dp-identify-digit">{identifyToast.screen_number}</span>
          <span className="dp-identify-label">{identifyToast.machine_name}</span>
        </div>
      )}

      <footer className="dp-statusbar" role="contentinfo" aria-label="Application status bar">
        <div className="dp-status-group">
          <span className="dp-status-item">
            <span
              className={`dp-dot ${snapshot.quic_listening ? "" : "dp-dot--warn"}`}
              aria-hidden="true"
            />
            {snapshot.quic_listening ? t("status.listening") : t("status.offline")}
          </span>
          <span className="dp-sep" aria-hidden="true" />
          <span className="dp-status-item">
            LAN <strong className="dp-mono">{snapshot.local_lan_address}</strong>
          </span>
          <span className="dp-sep" aria-hidden="true" />
          <span className="dp-status-item">
            ID <strong className="dp-mono">{snapshot.connection_number}</strong>
          </span>
        </div>

        <div className="dp-status-group">
          <span className="dp-status-item">
            {activePeers.length > 0
              ? `Screen 1 (Server) · ${activePeers.length} connected`
              : "Ready on LAN"}
          </span>
          <span className="dp-sep" aria-hidden="true" />
          <span className="dp-status-item dp-mono">{snapshot.config.settings.panic_hotkey}</span>
          <span className="dp-sep" aria-hidden="true" />
          <span className="dp-status-item dp-mono">v{snapshot.version}</span>
        </div>
      </footer>
    </div>
  );
}
