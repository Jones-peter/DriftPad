import { useEffect, useMemo, useState } from "react";
import { NearbyRadar } from "../components/home/NearbyRadar";
import { SystemStatusCard } from "../components/SystemStatusCard";
import {
  avatarToneFor,
  buildRadarPeers,
  isOnlineRadarPeer,
  isRadarReadyPeer,
  type RadarPeer,
} from "../components/home/radarLayout";
import { ActionButton } from "../components/ui/ActionButton";
import {
  ArrowRightIcon,
  CheckIcon,
  ChevronRightIcon,
  CopyIcon,
  NetworkIcon,
  RadarIcon,
  SearchIcon,
} from "../components/ui/Icons";
import {
  DeskIllustration,
  DeviceIllustration,
  deviceVariantFor,
} from "../components/ui/Illustrations";
import { Mascot, MASCOT_SIZE } from "../components/ui/Mascot";
import { NoticeBanner } from "../components/ui/NoticeBanner";
import type { ToastKind } from "../components/ui/ToastStack";
import type {
  DiscoveredLanPeer,
  LivePeerMetric,
  PeerPreviews,
  UiSnapshotData,
} from "../daemonClient";
import { resolveEffectiveMode, type DiscoverMode } from "../discoverMode";
import { t } from "../i18n";
import { deriveSessionRole } from "../sessionRole";

interface HomePageProps {
  snapshot: UiSnapshotData;
  discoveredPeers: DiscoveredLanPeer[];
  liveMetrics: LivePeerMetric[];
  /** Opt-in preview thumbnails per connected system. */
  screenPreviews?: PeerPreviews[];
  copiedKey: string | null;
  onCopy: (key: string, value: string) => void;
  onConnect: (connectionNumber: string, manualIp?: string) => Promise<string>;
  onArrange: () => void;
  onDisconnectPeer: (peerIdHex: string) => Promise<void>;
  onRevokePeer: (peerIdHex: string) => Promise<void>;
  onDeletePeer: (peerIdHex: string) => Promise<void>;
  onToast: (kind: ToastKind, title: string, message?: string) => void;
  /** Stored Discover mode (Connect / Get connected); session overrides it. */
  mode: DiscoverMode;
  onModeChange: (mode: DiscoverMode) => void;
  // Inbound connection requests are NOT rendered here: App.tsx shows
  // the approval modal over every page and mode, Get connected included.
}

type DeviceFilter = "all" | "online" | "offline";

/** Mirrors the backend cap (driftpad_net::MAX_OUTBOUND_CLIENTS). */
const MAX_CONTROLLED_SYSTEMS = 8;

function formatPlatform(os: string): string {
  const known: Record<string, string> = {
    windows: "Windows",
    macos: "macOS",
    darwin: "macOS",
    linux: "Linux",
  };
  return known[os.toLowerCase()] ?? (os ? os[0]?.toUpperCase() + os.slice(1) : "");
}

export function HomePage({
  snapshot,
  discoveredPeers,
  liveMetrics,
  screenPreviews = [],
  copiedKey,
  onCopy,
  onConnect,
  onArrange,
  onDisconnectPeer,
  onRevokePeer,
  onDeletePeer,
  onToast,
  mode,
  onModeChange,
}: HomePageProps) {
  const [remoteNumberInput, setRemoteNumberInput] = useState("");
  const [manualIpInput, setManualIpInput] = useState("");
  const [showManualIp, setShowManualIp] = useState(false);
  const [showManualConnect, setShowManualConnect] = useState(false);
  // Multi-client: connects to different systems may run in parallel
  // (each waits on its own approval), so track them per source key.
  const [connectingKeys, setConnectingKeys] = useState<ReadonlySet<string>>(new Set());
  const [disconnectingKeys, setDisconnectingKeys] = useState<ReadonlySet<string>>(new Set());
  const [openMenuKey, setOpenMenuKey] = useState<string | null>(null);
  const [deviceQuery, setDeviceQuery] = useState("");
  const [deviceFilter, setDeviceFilter] = useState<DeviceFilter>("all");
  /** Radar tile awaiting connect confirmation, by peer key. */
  const [confirmPeerKey, setConfirmPeerKey] = useState<string | null>(null);

  const radarPeers = useMemo(
    () =>
      buildRadarPeers({
        discovered: discoveredPeers,
        trusted: snapshot.peers,
        metrics: liveMetrics,
      }),
    [discoveredPeers, snapshot.peers, liveMetrics],
  );
  const previewByPeer = useMemo(
    () => new Map(screenPreviews.map((preview) => [preview.peer_id_hex, preview])),
    [screenPreviews],
  );
  const connectingPeerKeys = new Set(
    [...connectingKeys]
      .filter((key) => key.startsWith("device:"))
      .map((key) => key.slice("device:".length)),
  );
  const onlineCount = radarPeers.filter(isOnlineRadarPeer).length;

  const visiblePeers = useMemo(() => {
    const query = deviceQuery.trim().toLowerCase();
    // Connected device first in the list (no big card above the radar).
    const ordered = [...radarPeers].sort((a, b) => {
      const rank = (peer: RadarPeer) =>
        peer.status === "connected" ? 0 : peer.status === "reconnecting" ? 1 : 2;
      return rank(a) - rank(b);
    });
    return ordered.filter((peer) => {
      if (deviceFilter === "online" && !isOnlineRadarPeer(peer)) return false;
      if (deviceFilter === "offline" && isOnlineRadarPeer(peer)) return false;
      if (!query) return true;
      const haystack = [
        peer.name,
        peer.platform ?? "",
        peer.connectionNumber,
        peer.lanAddress ?? "",
      ]
        .join(" ")
        .toLowerCase();
      return haystack.includes(query);
    });
  }, [radarPeers, deviceQuery, deviceFilter]);

  // Who controls whom. A live session forces the matching mode view:
  // controlled => client view only; controlling => connect view.
  const session = useMemo(
    () =>
      deriveSessionRole({
        configRole: snapshot.config.role,
        peers: snapshot.peers,
        metrics: liveMetrics,
        discovered: discoveredPeers,
      }),
    [snapshot.config.role, snapshot.peers, liveMetrics, discoveredPeers],
  );
  const controlledBy = session.controlledBy;
  const controlling = session.controlling;
  const isControlled = controlledBy.length > 0;
  const isControlling = controlling.length > 0;
  const effectiveMode = resolveEffectiveMode({
    stored: mode,
    controlled: isControlled,
    controlling: isControlling,
  });

  const confirmPeer =
    confirmPeerKey === null
      ? null
      : (radarPeers.find((peer) => peer.key === confirmPeerKey) ?? null);

  // The confirmation only stands while that system is still online and
  // connectable; discovery polls may change both. Already controlling
  // other systems does not block adding another client (multi-client),
  // only the client cap does.
  const atClientCap = controlling.length >= MAX_CONTROLLED_SYSTEMS;
  useEffect(() => {
    if (confirmPeerKey === null) return;
    if (!confirmPeer || !isRadarReadyPeer(confirmPeer) || atClientCap) {
      setConfirmPeerKey(null);
    }
  }, [confirmPeerKey, confirmPeer, atClientCap]);

  useEffect(() => {
    if (confirmPeerKey === null) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setConfirmPeerKey(null);
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [confirmPeerKey]);

  // Close the row overflow menu on outside click or Escape.
  useEffect(() => {
    if (openMenuKey === null) return;
    const onPointerDown = (event: PointerEvent) => {
      if (!(event.target as HTMLElement).closest("[data-menu-root]")) {
        setOpenMenuKey(null);
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpenMenuKey(null);
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [openMenuKey]);

  const submitConnect = async (
    overrideNumber?: string,
    overrideIp?: string,
    sourceKey = "manual",
  ) => {
    const rawNum = (overrideNumber ?? remoteNumberInput).trim();
    const digits = rawNum.replace(/\D/g, "");
    if (digits.length !== 9) {
      onToast("warn", "Invalid connection number", t("error.invalidNumber"));
      return;
    }
    if (connectingKeys.has(sourceKey)) return;
    setConnectingKeys((prev) => new Set(prev).add(sourceKey));
    try {
      // Only the manual form may use the typed fallback IP; a tapped list
      // peer must resolve through discovery or the trusted-peer address
      // cache, never through a stale IP typed for a different computer.
      // The other system approves every connection; a rejection or a
      // busy (already-connected) peer comes back as the error message.
      const ip = overrideIp ?? (sourceKey === "manual" ? manualIpInput : undefined);
      const msg = await onConnect(rawNum, ip);
      onToast("ok", "Connected", msg);
      if (sourceKey === "manual") setRemoteNumberInput("");
    } catch (err) {
      onToast(
        "error",
        "Connection failed",
        err instanceof Error ? err.message : "Could not reach remote computer.",
      );
    } finally {
      setConnectingKeys((prev) => {
        const next = new Set(prev);
        next.delete(sourceKey);
        return next;
      });
    }
  };

  // Per-system disconnect with its own pending state; other clients
  // stay connected and their buttons stay usable.
  const disconnectPeer = async (peerIdHex: string) => {
    if (disconnectingKeys.has(peerIdHex)) return;
    setDisconnectingKeys((prev) => new Set(prev).add(peerIdHex));
    try {
      await onDisconnectPeer(peerIdHex);
    } catch {
      // App.tsx surfaces the failure as a toast; keep the row usable.
    } finally {
      setDisconnectingKeys((prev) => {
        const next = new Set(prev);
        next.delete(peerIdHex);
        return next;
      });
    }
  };

  const deviceStatusText = (peer: RadarPeer): string => {
    if (connectingKeys.has(`device:${peer.key}`)) return t("home.radarConnecting");
    switch (peer.status) {
      case "connected":
        return t("home.radarConnected");
      case "reconnecting":
        return t("home.radarReconnecting");
      case "online-paired":
      case "online":
        if (peer.supportsConsentPairing === false) {
          return t("home.radarUpdateRequired");
        }
        // Online whatever mode it advertises. Busy (already controlled
        // by another system, or controlling others itself) says why it
        // cannot be connected to right now, not just "Online".
        if (peer.busy) {
          return `${t("home.radarOnline")} · ${t("home.busy")}`;
        }
        return t("home.radarReady");
      case "revoked":
        return peer.busy
          ? `${t("home.radarOnline")} · ${t("home.busy")}`
          : t("home.radarRevoked");
      default:
        return t("home.radarOffline");
    }
  };

  const filterPills: Array<{ value: DeviceFilter; label: string }> = [
    { value: "all", label: t("home.filterAll") },
    { value: "online", label: t("home.filterOnline") },
    { value: "offline", label: t("home.filterOffline") },
  ];

  const ownPlatform = formatPlatform(snapshot.platform_report.os);

  // ---- Client-connected: no radar, no connect options, disconnect only.
  if (isControlled) {
    const server = controlledBy[0] as (typeof controlledBy)[number];
    const reconnecting = !server.connected;
    return (
      <main className="dp-home dp-home--client">
        <section className="dp-client-card" role="status">
          <span className="dp-client-art" aria-hidden="true">
            <Mascot pose={reconnecting ? "searching" : "connected"} size={MASCOT_SIZE.hero} />
            <span
              className={`dp-status-dot ${reconnecting ? "dp-status-dot--busy" : "dp-status-dot--on"} dp-client-dot`}
            />
          </span>
          <h2 className="dp-client-title">
            {reconnecting ? t("home.reconnectingTo") : t("home.connectedTo")} {server.name}{" "}
            {t("home.clientConnectedAs")}
          </h2>
          <p className="dp-client-body">
            {reconnecting ? t("home.clientReconnectingBody") : t("home.clientConnectedBody")}
          </p>
          <dl className="dp-client-meta">
            <div>
              <dt>{t("home.thisComputer")}</dt>
              <dd>
                {snapshot.config.machine_name}
                {ownPlatform ? ` · ${ownPlatform}` : ""}
              </dd>
            </div>
            <div>
              <dt>{t("home.connectionNumber")}</dt>
              <dd className="dp-mono">{snapshot.connection_number}</dd>
            </div>
            {server.connected && server.rttMs > 0 && (
              <div>
                <dt>Link</dt>
                <dd className="dp-mono">{server.rttMs} ms</dd>
              </div>
            )}
          </dl>
          <ActionButton
            variant="danger"
            disabled={disconnectingKeys.has(server.peerIdHex)}
            onClick={() => void disconnectPeer(server.peerIdHex)}
          >
            {disconnectingKeys.has(server.peerIdHex)
              ? t("home.disconnecting")
              : t("action.disconnect")}
          </ActionButton>
          {controlling.length > 0 && (
            <>
              {/* Backend forbids controlling + controlled at once, but
                  if stale metrics ever report both, never strand the
                  outbound clients without a disconnect. */}
              <p className="dp-client-body">{t("home.alsoControlling")}</p>
              <ul className="dp-device-list">
                {controlling.map((peer) => (
                  <li key={peer.peerIdHex} className="dp-device-row dp-device-row--connected">
                    <span className="dp-device-text">
                      <strong className="dp-device-name">{peer.name}</strong>
                      <span className="dp-device-status">
                        {peer.connected
                          ? `${t("home.controlling")} · Screen ${peer.screenNumber}`
                          : t("home.radarReconnecting")}
                      </span>
                    </span>
                    <ActionButton
                      size="sm"
                      disabled={disconnectingKeys.has(peer.peerIdHex)}
                      onClick={() => void disconnectPeer(peer.peerIdHex)}
                    >
                      {disconnectingKeys.has(peer.peerIdHex)
                        ? t("home.disconnecting")
                        : t("home.radarDisconnect")}
                    </ActionButton>
                  </li>
                ))}
              </ul>
            </>
          )}
        </section>
      </main>
    );
  }

  const modeToggle = (
    <div className="dp-mode-toggle" role="tablist" aria-label={t("nav.home")}>
      <button
        type="button"
        role="tab"
        aria-selected={effectiveMode === "connect"}
        className="dp-mode-option"
        onClick={() => onModeChange("connect")}
      >
        <RadarIcon size={16} />
        <span className="dp-mode-option-text">
          <strong>{t("home.modeConnect")}</strong>
          <span>{t("home.modeConnectHint")}</span>
        </span>
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={effectiveMode === "get-connected"}
        className="dp-mode-option"
        disabled={isControlling}
        title={isControlling ? t("home.modeBusyControlling") : undefined}
        onClick={() => onModeChange("get-connected")}
      >
        <NetworkIcon size={16} />
        <span className="dp-mode-option-text">
          <strong>{t("home.modeGetConnected")}</strong>
          <span>
            {isControlling ? t("home.modeBusyControlling") : t("home.modeGetConnectedHint")}
          </span>
        </span>
      </button>
    </div>
  );

  // ---- Get connected: own number + waiting. Incoming requests
  // always pop up as the App.tsx approval modal — no side panel/list.
  if (effectiveMode === "get-connected") {
    return (
      <main className="dp-home dp-home--getconnected">
        <div className="dp-home-centre">
          {modeToggle}
          {snapshot.quic_error && (
            <NoticeBanner tone="warn">
              <strong>Listener error:</strong> {snapshot.quic_error}
            </NoticeBanner>
          )}
          <section className="dp-getconnected" aria-label={t("home.modeGetConnected")}>
            <span className="dp-getconnected-logo" aria-hidden="true">
              <Mascot pose={snapshot.quic_listening ? "idle" : "error"} size={MASCOT_SIZE.hero} />
            </span>
            <h2 className="dp-getconnected-name">{snapshot.config.machine_name}</h2>
            <p className="dp-getconnected-sub">
              {t("home.thisComputer")}
              {ownPlatform ? ` · ${ownPlatform}` : ""} ·{" "}
              <span className="dp-mono">{snapshot.local_lan_address}</span>
            </p>
            <span className="dp-getconnected-label">{t("home.yourNumber")}</span>
            <button
              type="button"
              className="dp-getconnected-number"
              onClick={() => onCopy("conn", snapshot.connection_number)}
              title={t("home.radarCopyOwn")}
              aria-label={`${t("home.connectionNumber")} ${snapshot.connection_number}. ${t("home.radarCopyOwn")}`}
            >
              <span className="dp-mono">{snapshot.connection_number}</span>
              {copiedKey === "conn" ? <CheckIcon size={16} /> : <CopyIcon size={16} />}
            </button>
            <p className="dp-waiting" role="status">
              <span
                className={`dp-status-dot ${snapshot.quic_listening ? "dp-status-dot--busy" : "dp-status-dot--off"}`}
                aria-hidden="true"
              />
              {snapshot.quic_listening ? t("home.waitingTitle") : t("status.offline")}
            </p>
            <p className="dp-getconnected-body">{t("home.waitingBody")}</p>
            {!snapshot.config.settings.lan_discovery_enabled && (
              <NoticeBanner tone="warn">{t("home.radarDiscoveryOffHint")}</NoticeBanner>
            )}
          </section>
          <SystemStatusCard localName={snapshot.config.machine_name} metrics={liveMetrics} />
        </div>
      </main>
    );
  }

  // ---- Connect to systems: radar (online only) + side list with actions.
  return (
    <main className="dp-home">
      <div className="dp-home-centre">
        {modeToggle}
        {snapshot.quic_error && (
          <NoticeBanner tone="warn">
            <span className="dp-notice-with-mascot">
              <Mascot pose="error" size={MASCOT_SIZE.inline} />
              <span>
                <strong>Listener error:</strong> {snapshot.quic_error}
              </span>
            </span>
          </NoticeBanner>
        )}

        {controlling.length > 0 && (
        <button
          type="button"
          className="dp-arrange-shortcut"
          onClick={onArrange}
          aria-label={`${t("nav.arrange")}. ${t("home.arrangeDeskBody")}`}
        >
          <span className="dp-arrange-shortcut-art" aria-hidden="true">
            <DeskIllustration size={104} />
          </span>
          <span className="dp-arrange-shortcut-text">
            <strong>
              {t("nav.arrange")}
              <span className="dp-arrange-shortcut-count">
                {controlling.length} {t("home.radarConnected").toLowerCase()}
              </span>
            </strong>
            <span>{t("home.arrangeDeskBody")}</span>
          </span>
          <span className="dp-arrange-shortcut-mascot" aria-hidden="true">
            <Mascot pose="connected" size={MASCOT_SIZE.empty} />
          </span>
          <span className="dp-arrange-shortcut-action">
            {t("home.arrangeDeskAction")}
            <ChevronRightIcon size={13} />
          </span>
        </button>
        )}

        <NearbyRadar
          ownName={snapshot.config.machine_name}
          ownPlatform={ownPlatform}
          listening={snapshot.quic_listening}
          discoveryEnabled={snapshot.config.settings.lan_discovery_enabled}
          peers={radarPeers}
          connectingPeerKeys={connectingPeerKeys}
          connectBlocked={atClientCap}
          onSelectPeer={(peer) => setConfirmPeerKey(peer.key)}
        />
      </div>

      <aside className="dp-devices-panel" aria-label={t("home.devices")}>
        <div className="dp-devices-head">
          <h3 className="dp-devices-title">{t("home.devices")}</h3>
          <span className="dp-devices-online-pill">
            {onlineCount} {t("home.devicesOnline")}
          </span>
        </div>
        <SystemStatusCard localName={snapshot.config.machine_name} metrics={liveMetrics} />

        {controlling.length > 0 && (
          <section aria-label={t("home.connectedSystems")}>
            <div className="dp-devices-head">
              <h3 className="dp-devices-title">
                {t("home.connectedSystems")} ({controlling.length})
              </h3>
              <span className="dp-devices-online-pill">
                {atClientCap ? t("home.maxClients") : t("home.addAnotherHint")}
              </span>
            </div>
            <ul className="dp-device-list">
              {controlling.map((peer) => (
                <li key={peer.peerIdHex} className="dp-device-row dp-device-row--connected">
                  {previewByPeer.get(peer.peerIdHex) && (
                    <img
                      className="dp-device-preview"
                      src={previewByPeer.get(peer.peerIdHex)?.latest.data_url}
                      alt={`${peer.name} ${previewByPeer.get(peer.peerIdHex)?.latest.kind ?? "preview"} preview`}
                      title={`${previewByPeer.get(peer.peerIdHex)?.latest.kind === "screen" ? "Live screen" : "Wallpaper"} preview`}
                    />
                  )}
                  <span className="dp-device-text">
                    <strong className="dp-device-name">{peer.name}</strong>
                    <span className="dp-device-status">
                      <span
                        className={`dp-status-dot ${peer.connected ? "dp-status-dot--on" : "dp-status-dot--busy"}`}
                        aria-hidden="true"
                      />
                      {peer.connected
                        ? `${t("home.controlling")} · Screen ${peer.screenNumber}`
                        : t("home.radarReconnecting")}
                      {peer.connected && peer.rttMs > 0 && (
                        <span className="dp-mono dp-device-rtt">{peer.rttMs} ms</span>
                      )}
                    </span>
                  </span>
                  <ActionButton
                    size="sm"
                    disabled={disconnectingKeys.has(peer.peerIdHex)}
                    onClick={() => void disconnectPeer(peer.peerIdHex)}
                  >
                    {disconnectingKeys.has(peer.peerIdHex)
                      ? t("home.disconnecting")
                      : t("home.radarDisconnect")}
                  </ActionButton>
                </li>
              ))}
            </ul>
          </section>
        )}

        <div className="dp-devices-search">
          <SearchIcon size={14} />
          <input
            type="search"
            value={deviceQuery}
            onChange={(e) => setDeviceQuery(e.target.value)}
            placeholder={t("home.searchDevices")}
            aria-label={t("home.searchDevices")}
          />
        </div>

        <div className="dp-filter-pills" role="group" aria-label={t("home.devices")}>
          {filterPills.map((pill) => (
            <button
              key={pill.value}
              type="button"
              className="dp-filter-pill"
              aria-pressed={deviceFilter === pill.value}
              onClick={() => setDeviceFilter(pill.value)}
            >
              {pill.label}
            </button>
          ))}
        </div>

        {radarPeers.length === 0 ? (
          <div className="dp-devices-empty">
            <Mascot pose={snapshot.quic_listening ? "searching" : "error"} size={MASCOT_SIZE.empty} />
            <p>{t("home.devicesEmpty")}</p>
          </div>
        ) : visiblePeers.length === 0 ? (
          <div className="dp-devices-empty">
            <Mascot pose="empty" size={MASCOT_SIZE.empty} />
            <p>{t("home.noMatchingDevices")}</p>
          </div>
        ) : (
          <ul className="dp-device-list">
            {visiblePeers.map((peer) => {
              const live = peer.status === "connected" || peer.status === "reconnecting";
              const busy = connectingKeys.has(`device:${peer.key}`);
              // Multi-client: controlling other systems never blocks
              // adding another client; only the cap does. Offline
              // systems cannot be connected to: their Connect button
              // stays visible but disabled until discovery (or a live
              // session) sees them online again. Same for a peer busy
              // (already controlled by another system).
              const canConnect =
                !live &&
                !atClientCap &&
                isOnlineRadarPeer(peer) &&
                peer.busy !== true &&
                peer.supportsConsentPairing !== false &&
                peer.connectionNumber.length > 0;
              const menuOpen =
                peer.peerIdHex !== undefined && openMenuKey === peer.peerIdHex;
              const ip = peer.lanAddress ? peer.lanAddress.replace(/:\d+$/, "") : "";
              const subline = [peer.platform, ip || peer.connectionNumber]
                .filter(Boolean)
                .join(" · ");
              return (
                <li
                  key={peer.key}
                  className={`dp-device-row${peer.status === "connected" ? " dp-device-row--connected" : ""}`}
                >
                  <span className="dp-device-thumb" aria-hidden="true">
                    {peer.peerIdHex && previewByPeer.get(peer.peerIdHex) ? (
                      <img
                        className="dp-device-preview"
                        src={previewByPeer.get(peer.peerIdHex)?.latest.data_url}
                        alt=""
                      />
                    ) : (
                      <DeviceIllustration
                        tone={avatarToneFor(peer.key)}
                        size={38}
                        variant={deviceVariantFor(peer.name, peer.key)}
                        muted={!isOnlineRadarPeer(peer)}
                      />
                    )}
                  </span>

                  <span className="dp-device-text">
                    <strong className="dp-device-name">{peer.name}</strong>
                    {subline && <span className="dp-device-sub">{subline}</span>}
                    <span className="dp-device-status">
                      <span
                        className={`dp-status-dot ${
                          isOnlineRadarPeer(peer)
                            ? "dp-status-dot--on"
                            : "dp-status-dot--off"
                        } ${busy || peer.status === "reconnecting" ? "dp-status-dot--busy" : ""}`}
                        aria-hidden="true"
                      />
                      {peer.status === "connected"
                        ? `${t("home.controlling")} · ${deviceStatusText(peer)}`
                        : deviceStatusText(peer)}
                      {peer.status === "connected" && peer.rttMs !== undefined && (
                        <span className="dp-mono dp-device-rtt">{peer.rttMs} ms</span>
                      )}
                    </span>
                  </span>

                  {live && peer.peerIdHex ? (
                    <ActionButton
                      size="sm"
                      disabled={disconnectingKeys.has(peer.peerIdHex)}
                      onClick={() => void disconnectPeer(peer.peerIdHex as string)}
                    >
                      {disconnectingKeys.has(peer.peerIdHex)
                        ? t("home.disconnecting")
                        : t("home.radarDisconnect")}
                    </ActionButton>
                  ) : canConnect ? (
                    <ActionButton
                      variant="primary"
                      size="sm"
                      disabled={busy}
                      onClick={() =>
                        void submitConnect(
                          peer.connectionNumber,
                          peer.lanAddress,
                          `device:${peer.key}`,
                        )
                      }
                    >
                      {busy
                        ? t("home.radarConnecting")
                        : peer.status === "revoked"
                          ? t("home.radarRepair")
                          : t("action.connect")}
                      {!busy && <ArrowRightIcon size={12} />}
                    </ActionButton>
                  ) : (
                    <ActionButton
                      size="sm"
                      disabled
                      title={
                        peer.busy
                          ? t("home.busyHint")
                          : atClientCap && isOnlineRadarPeer(peer)
                            ? t("home.maxClients")

                          : !isOnlineRadarPeer(peer)
                            ? t("home.radarOffline")
                            : peer.supportsConsentPairing === false
                              ? t("home.radarUpdateHint")
                              : undefined
                      }
                    >
                      {peer.busy
                        ? t("home.busy")
                        : atClientCap && isOnlineRadarPeer(peer)
                          ? t("home.atMax")
                          : peer.status === "revoked"
                            ? t("home.radarRepair")
                            : t("action.connect")}
                    </ActionButton>
                  )}

                  {peer.peerIdHex && (
                    <span className="dp-device-menu-root" data-menu-root>
                      <button
                        type="button"
                        className="dp-device-menu-btn"
                        aria-haspopup="menu"
                        aria-expanded={menuOpen}
                        aria-label={`${peer.name}: ${t("home.moreActions")}`}
                        onClick={() =>
                          setOpenMenuKey(menuOpen ? null : (peer.peerIdHex as string))
                        }
                      >
                        <svg
                          width="15"
                          height="15"
                          viewBox="0 0 24 24"
                          fill="currentColor"
                          aria-hidden="true"
                        >
                          <circle cx="12" cy="5" r="1.8" />
                          <circle cx="12" cy="12" r="1.8" />
                          <circle cx="12" cy="19" r="1.8" />
                        </svg>
                      </button>
                      {menuOpen && (
                        <span className="dp-device-menu" role="menu">
                          {peer.status === "connected" && (
                            <button
                              type="button"
                              role="menuitem"
                              className="dp-device-menu-item"
                              onClick={() => {
                                setOpenMenuKey(null);
                                onArrange();
                              }}
                            >
                              {t("action.arrange")}
                            </button>
                          )}
                          {live && peer.status !== "revoked" && (
                            <button
                              type="button"
                              role="menuitem"
                              className="dp-device-menu-item"
                              onClick={() => {
                                setOpenMenuKey(null);
                                void onRevokePeer(peer.peerIdHex as string);
                              }}
                            >
                              {t("action.revoke")}
                            </button>
                          )}
                          <button
                            type="button"
                            role="menuitem"
                            className="dp-device-menu-item dp-device-menu-item--danger"
                            onClick={() => {
                              setOpenMenuKey(null);
                              void onDeletePeer(peer.peerIdHex as string);
                            }}
                          >
                            {t("action.delete")}
                          </button>
                        </span>
                      )}
                    </span>
                  )}
                </li>
              );
            })}
          </ul>
        )}

        <div className="dp-manual-connect">
          <button
            type="button"
            className="dp-manual-toggle"
            aria-expanded={showManualConnect}
            disabled={atClientCap}
            title={atClientCap ? t("home.maxClients") : undefined}
            onClick={() => setShowManualConnect((open) => !open)}
          >
            <span>
              {t("home.connectByNumberToggle")}
              {atClientCap ? ` · ${t("home.atMax")}` : ""}
            </span>
            <span
              className={`dp-manual-chevron ${showManualConnect ? "dp-manual-chevron--open" : ""}`}
            >
              <ChevronRightIcon size={14} />
            </span>
          </button>
          {showManualConnect && !atClientCap && (
            <form
              className="dp-manual-form"
              onSubmit={(e) => {
                e.preventDefault();
                void submitConnect();
              }}
            >
              <div className="dp-connect-bar-row">
                <input
                  id="remote-conn-number"
                  className="dp-input dp-mono dp-connect-input"
                  aria-label={t("home.remoteNumberLabel")}
                  maxLength={11}
                  value={remoteNumberInput}
                  onChange={(e) => setRemoteNumberInput(e.target.value)}
                  placeholder={t("home.connectByNumber")}
                  autoComplete="off"
                  inputMode="numeric"
                />
                <ActionButton
                  variant="primary"
                  type="submit"
                  disabled={
                    connectingKeys.has("manual") ||
                    remoteNumberInput.replace(/\D/g, "").length !== 9
                  }
                >
                  {connectingKeys.has("manual")
                    ? t("home.radarConnecting")
                    : t("action.connect")}
                </ActionButton>
              </div>
              <button
                type="button"
                className="dp-connect-ip-toggle"
                aria-expanded={showManualIp}
                onClick={() => setShowManualIp((open) => !open)}
              >
                {t("home.manualIpToggle")}
              </button>
              {showManualIp && (
                <input
                  id="manual-ip-input"
                  className="dp-input dp-mono dp-connect-ip"
                  aria-label={t("home.manualIpLabel")}
                  value={manualIpInput}
                  onChange={(e) => setManualIpInput(e.target.value)}
                  placeholder="192.168.1.42:24800"
                  autoComplete="off"
                />
              )}
            </form>
          )}
        </div>
      </aside>

      {confirmPeer && (
        <div
          className="dp-modal-backdrop"
          onClick={(event) => {
            if (event.target === event.currentTarget) setConfirmPeerKey(null);
          }}
        >
          <div
            className="dp-modal dp-confirm-modal"
            role="alertdialog"
            aria-modal="true"
            aria-labelledby="dp-confirm-connect-title"
            aria-describedby="dp-confirm-connect-body"
          >
            <span aria-hidden="true">
              <DeviceIllustration
                tone={avatarToneFor(confirmPeer.key)}
                size={56}
                variant={deviceVariantFor(confirmPeer.name, confirmPeer.key)}
              />
            </span>
            <h2 className="dp-modal-title" id="dp-confirm-connect-title">
              {t("home.confirmConnectTo")} {confirmPeer.name}?
            </h2>
            <p className="dp-modal-sub" id="dp-confirm-connect-body">
              {[
                confirmPeer.platform,
                confirmPeer.lanAddress?.replace(/:\d+$/, ""),
                confirmPeer.connectionNumber,
              ]
                .filter(Boolean)
                .join(" · ")}
            </p>
            <p className="dp-modal-sub">{t("home.confirmConnectBody")}</p>
            <div className="dp-modal-actions">
              <ActionButton onClick={() => setConfirmPeerKey(null)}>
                {t("action.cancel")}
              </ActionButton>
              <ActionButton
                variant="primary"
                autoFocus
                disabled={connectingKeys.has(`device:${confirmPeer.key}`)}
                onClick={() => {
                  const peer = confirmPeer;
                  setConfirmPeerKey(null);
                  void submitConnect(
                    peer.connectionNumber,
                    peer.lanAddress,
                    `device:${peer.key}`,
                  );
                }}
              >
                {t("action.connect")}
              </ActionButton>
            </div>
          </div>
        </div>
      )}
    </main>
  );
}
