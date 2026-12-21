import { useEffect, useMemo, useState, type KeyboardEvent, type PointerEvent } from "react";
import { DriftpadLogo } from "./components/DriftpadLogo";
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
    description: "Export tamper-evident BLAKE3-chained pairing, connection, and transfer metadata.",
  },
];

function deriveDefaultRemotePlaceholder(localLan: string): string {
  const parts = localLan.split(":");
  const ip = parts[0] ?? "192.168.1.42";
  const port = parts[1] ?? "24800";
  const octets = ip.split(".");
  if (octets.length === 4) {
    return `${octets[0]}.${octets[1]}.${octets[2]}.:${port}`;
  }
  return `192.168.1.42:${port}`;
}

export function App() {
  const [isLoading, setIsLoading] = useState(true);
  const [snapshot, setSnapshot] = useState<UiSnapshotData>(() => createFallbackSnapshot());
  const [activeTab, setActiveTab] = useState<ActiveTab>("home");
  const [pairingCode, setPairingCode] = useState<string | null>(null);
  const [peerAddress, setPeerAddress] = useState("");
  const [peerCodeInput, setPeerCodeInput] = useState("");
  const [pairNotice, setPairNotice] = useState<{ kind: "ok" | "warn"; text: string } | null>(null);
  const [connecting, setConnecting] = useState(false);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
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
    let active = true;
    const minDelay = new Promise((resolve) => window.setTimeout(resolve, 350));
    void Promise.all([fetchUiSnapshot(), minDelay]).then(([loaded]) => {
      if (!active) return;
      setSnapshot(loaded);
      if (loaded.active_pairing_code) {
        setPairingCode(loaded.active_pairing_code);
      }
      setIsLoading(false);
    });
    return () => {
      active = false;
    };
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

  const copyText = (key: string, value: string) => {
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      void navigator.clipboard.writeText(value);
    }
    setCopiedKey(key);
    window.setTimeout(() => setCopiedKey((prev) => (prev === key ? null : prev)), 1500);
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

  const handleGenerateCode = async () => {
    setPairNotice(null);
    try {
      const code = await requestPairingCode(60);
      setPairingCode(code);
      setPairNotice({
        kind: "ok",
        text: `Pairing window open for 60s. On the other computer, enter ${snapshot.local_lan_address} and code ${code.slice(0, 3)} ${code.slice(3)}.`,
      });
    } catch (err) {
      setPairNotice({
        kind: "warn",
        text: err instanceof Error ? err.message : "Could not generate pairing code.",
      });
    }
  };

  const handlePairConnect = async () => {
    const trimmedAddr = peerAddress.trim();
    const trimmedCode = peerCodeInput.replace(/\s+/g, "");
    if (!trimmedAddr.includes(":")) {
      setPairNotice({ kind: "warn", text: t("error.invalidAddress") });
      return;
    }
    if (!/^\d{6}$/.test(trimmedCode)) {
      setPairNotice({ kind: "warn", text: t("error.invalidCode") });
      return;
    }
    setConnecting(true);
    setPairNotice(null);
    try {
      const message = await connectToPeer(trimmedAddr, trimmedCode);
      setPairNotice({ kind: "ok", text: message });
      setPeerCodeInput("");
      const refreshed = await fetchUiSnapshot();
      setSnapshot(refreshed);
    } catch (err) {
      setPairNotice({
        kind: "warn",
        text: err instanceof Error ? err.message : "Pairing failed.",
      });
    } finally {
      setConnecting(false);
    }
  };

  if (isLoading) {
    return (
      <div className="dp-splash" role="status" aria-live="polite">
        <DriftpadLogo size={54} />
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
          <select
            className="dp-select"
            aria-label="Computer role"
            value={snapshot.config.role}
            onChange={(e) =>
              updateConfig((cfg) => ({
                ...cfg,
                role: e.target.value === "client" ? "client" : "server",
              }))
            }
          >
            <option value="server">{t("role.server.title")}</option>
            <option value="client">{t("role.client.title")}</option>
          </select>

          <button
            type="button"
            className="dp-button dp-button--sm"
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
                <strong>Network listener warning:</strong> {snapshot.quic_error}
              </div>
            )}

            <section className="dp-home-split" aria-label="Connection workspace">
              <div className="dp-home-pane">
                <span className="dp-label">{t("home.thisComputer")}</span>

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

                <div className="dp-kv-row">
                  <span>{t("home.lanAddress")}</span>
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

                <div className="dp-pairing-strip">
                  <div>
                    <div className="dp-label">{t("home.pairingCode")}</div>
                    {pairingCode ? (
                      <div className="dp-pairing-digits">
                        {pairingCode.slice(0, 3)} {pairingCode.slice(3)}
                      </div>
                    ) : (
                      <p className="dp-setting-desc">{t("onboarding.pair.expires")}</p>
                    )}
                  </div>
                  <button
                    type="button"
                    className="dp-button"
                    onClick={() => void handleGenerateCode()}
                  >
                    {t("action.generateCode")}
                  </button>
                </div>
              </div>

              <div className="dp-home-pane">
                <span className="dp-label">{t("home.connectRemote")}</span>
                <p className="dp-setting-desc">{t("home.connectHint")}</p>

                <div className="dp-field-stack">
                  <label className="dp-label" htmlFor="remote-lan-input">
                    {t("onboarding.pair.addressLabel")}
                  </label>
                  <input
                    id="remote-lan-input"
                    className="dp-input dp-mono"
                    value={peerAddress}
                    onChange={(e) => setPeerAddress(e.target.value)}
                    placeholder={deriveDefaultRemotePlaceholder(snapshot.local_lan_address)}
                  />
                </div>

                <div className="dp-field-stack">
                  <label className="dp-label" htmlFor="remote-code-input">
                    {t("onboarding.pair.codeLabel")}
                  </label>
                  <div className="dp-field-row">
                    <input
                      id="remote-code-input"
                      className="dp-input dp-mono"
                      maxLength={7}
                      value={peerCodeInput}
                      onChange={(e) => setPeerCodeInput(e.target.value)}
                      placeholder="482 915"
                    />
                    <button
                      type="button"
                      className="dp-button dp-button--primary"
                      disabled={connecting}
                      onClick={() => void handlePairConnect()}
                    >
                      {connecting ? "Connecting..." : t("action.connectPair")}
                    </button>
                  </div>
                </div>

                {pairNotice && (
                  <div
                    className={`dp-notice ${
                      pairNotice.kind === "ok" ? "dp-notice--ok" : "dp-notice--warn"
                    }`}
                    role="status"
                  >
                    {pairNotice.text}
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
                  {activePeers.length} active · {snapshot.peers.length} total
                </span>
              </div>

              {snapshot.peers.length === 0 ? (
                <div className="dp-notice">{t("home.recentEmpty")}</div>
              ) : (
                <table className="dp-table">
                  <thead>
                    <tr>
                      <th>Computer</th>
                      <th>{t("devices.fingerprint")}</th>
                      <th>Status</th>
                      <th>Actions</th>
                    </tr>
                  </thead>
                  <tbody>
                    {snapshot.peers.map((peer) => (
                      <tr key={peer.peer_id_hex}>
                        <td>
                          <strong>{peer.display_name}</strong>
                        </td>
                        <td className="dp-mono">{peer.peer_id_hex.slice(0, 12)}</td>
                        <td>
                          <span className={`dp-badge ${peer.revoked ? "" : "dp-badge--ok"}`}>
                            {peer.revoked ? t("devices.status.revoked") : t("devices.status.pinned")}
                          </span>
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
                          </div>
                        </td>
                      </tr>
                    ))}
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
              {monitors.map((mon) => {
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
                      width: `${Math.max(120, widthDip * CANVAS_SCALE)}px`,
                      height: `${Math.max(76, heightDip * CANVAS_SCALE)}px`,
                    }}
                    onPointerDown={(e) => handleMonitorPointerDown(mon, e)}
                    onPointerMove={handleMonitorPointerMove}
                    onPointerUp={() => setDragState(null)}
                    onKeyDown={(e) => handleMonitorKeyDown(mon, e)}
                  >
                    <div className="dp-monitor-head">
                      <span>{mon.machine_name}</span>
                      <span
                        className={`dp-dot ${mon.online ? "" : "dp-dot--warn"}`}
                        aria-hidden="true"
                      />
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
                    <option value="Laptop (unpaired preview)">Laptop (unpaired preview)</option>
                    {activePeers.map((p) => (
                      <option key={p.peer_id_hex} value={p.display_name}>
                        {p.display_name}
                      </option>
                    ))}
                  </select>
                </label>
              </div>
              <p className="dp-setting-desc" style={{ marginBottom: "0.75rem" }}>
                {t("transfers.shelfHint")}
              </p>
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

            <section className="dp-setting-row" aria-label={t("settings.networkSummary")}>
              <div className="dp-setting-meta">
                <span className="dp-setting-cat">{t("settings.networkSummary")}</span>
                <strong>
                  {t("home.lanAddress")}:{" "}
                  <span className="dp-mono">{snapshot.local_lan_address}</span>
                </strong>
                <span className="dp-setting-desc">
                  {t("home.connectionNumber")}:{" "}
                  <span className="dp-mono">{snapshot.connection_number}</span> · UDP Port{" "}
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
            </section>

            {snapshot.locked_settings.length > 0 && (
              <div
                className="dp-notice dp-notice--warn"
                role="status"
                style={{ marginBottom: "0.75rem" }}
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
              <div>
                {filteredSettings.map((item) => {
                  const locked = isSettingLocked(item.id, snapshot.locked_settings);
                  return (
                    <div key={item.id} className="dp-setting-row" aria-disabled={locked}>
                      <div className="dp-setting-meta">
                        <span className="dp-setting-cat">{t(`settings.cat.${item.category}`)}</span>
                        <strong>
                          {item.title}
                          {locked && (
                            <span className="dp-badge dp-badge--lock">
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
      </div>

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
          <span className="dp-status-item">{activePeers.length} paired</span>
          <span className="dp-sep" aria-hidden="true" />
          <span className="dp-status-item dp-mono">{snapshot.config.settings.panic_hotkey}</span>
          <span className="dp-sep" aria-hidden="true" />
          <span className="dp-status-item dp-mono">v{snapshot.version}</span>
        </div>
      </footer>
    </div>
  );
}
