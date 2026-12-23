import { useEffect, useMemo, useState } from "react";
import { NearbyRadar } from "../components/home/NearbyRadar";
import {
  avatarToneFor,
  buildRadarPeers,
  type RadarPeer,
} from "../components/home/radarLayout";
import { ActionButton } from "../components/ui/ActionButton";
import {
  ArrowRightIcon,
  ChevronRightIcon,
  LockIcon,
  NetworkIcon,
  RadarIcon,
  SearchIcon,
} from "../components/ui/Icons";
import { DeviceIllustration, deviceVariantFor } from "../components/ui/Illustrations";
import { NoticeBanner } from "../components/ui/NoticeBanner";
import type { ToastKind } from "../components/ui/ToastStack";
import type {
  DiscoveredLanPeer,
  LivePeerMetric,
  UiSnapshotData,
} from "../daemonClient";
import { t } from "../i18n";
import { deriveSessionRole } from "../sessionRole";

interface HomePageProps {
  snapshot: UiSnapshotData;
  discoveredPeers: DiscoveredLanPeer[];
  liveMetrics: LivePeerMetric[];
  copiedKey: string | null;
  onCopy: (key: string, value: string) => void;
  onConnect: (connectionNumber: string, manualIp?: string) => Promise<string>;
  onArrange: () => void;
  onDisconnectPeer: (peerIdHex: string) => Promise<void>;
  onRevokePeer: (peerIdHex: string) => Promise<void>;
  onDeletePeer: (peerIdHex: string) => Promise<void>;
  onToast: (kind: ToastKind, title: string, message?: string) => void;
}

type DeviceFilter = "all" | "online" | "offline";

function formatPlatform(os: string): string {
  const known: Record<string, string> = {
    windows: "Windows",
    macos: "macOS",
    darwin: "macOS",
    linux: "Linux",
  };
  return known[os.toLowerCase()] ?? (os ? os[0]?.toUpperCase() + os.slice(1) : "");
}

function isOnlinePeer(peer: RadarPeer): boolean {
  return (
    peer.status === "connected" ||
    peer.status === "reconnecting" ||
    peer.status === "online" ||
    peer.status === "online-paired"
  );
}

export function HomePage({
  snapshot,
  discoveredPeers,
  liveMetrics,
  copiedKey,
  onCopy,
  onConnect,
  onArrange,
  onDisconnectPeer,
  onRevokePeer,
  onDeletePeer,
  onToast,
}: HomePageProps) {
  const [remoteNumberInput, setRemoteNumberInput] = useState("");
  const [manualIpInput, setManualIpInput] = useState("");
  const [showManualIp, setShowManualIp] = useState(false);
  const [showManualConnect, setShowManualConnect] = useState(false);
  const [connectingKey, setConnectingKey] = useState<string | null>(null);
  const [openMenuKey, setOpenMenuKey] = useState<string | null>(null);
  const [deviceQuery, setDeviceQuery] = useState("");
  const [deviceFilter, setDeviceFilter] = useState<DeviceFilter>("all");

  const radarPeers = useMemo(
    () =>
      buildRadarPeers({
        discovered: discoveredPeers,
        trusted: snapshot.peers,
        metrics: liveMetrics,
      }),
    [discoveredPeers, snapshot.peers, liveMetrics],
  );
  const connectingPeerKey = connectingKey?.startsWith("device:")
    ? connectingKey.slice("device:".length)
    : null;
  const onlineCount = radarPeers.filter(isOnlinePeer).length;

  const visiblePeers = useMemo(() => {
    const query = deviceQuery.trim().toLowerCase();
    return radarPeers.filter((peer) => {
      if (deviceFilter === "online" && !isOnlinePeer(peer)) return false;
      if (deviceFilter === "offline" && isOnlinePeer(peer)) return false;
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

  // Who controls whom. While another computer controls this one, connect
  // options are hidden and the session state takes their place.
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
  const isControlled = controlledBy.length > 0;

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
    setConnectingKey(sourceKey);
    try {
      // Only the manual form may use the typed fallback IP; a tapped radar/list
      // peer must resolve through discovery or the trusted-peer address cache,
      // never through a stale IP typed for a different computer.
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
      setConnectingKey(null);
    }
  };

  const deviceStatusText = (peer: RadarPeer): string => {
    if (connectingKey === `device:${peer.key}`) return t("home.radarConnecting");
    switch (peer.status) {
      case "connected":
        return t("home.radarConnected");
      case "reconnecting":
        return t("home.radarReconnecting");
      case "online-paired":
      case "online":
        return peer.supportsConsentPairing === false
          ? t("home.radarUpdateRequired")
          : t("home.radarOnline");
      case "revoked":
        return t("home.radarRevoked");
      default:
        return t("home.radarOffline");
    }
  };

  const filterPills: Array<{ value: DeviceFilter; label: string }> = [
    { value: "all", label: t("home.filterAll") },
    { value: "online", label: t("home.filterOnline") },
    { value: "offline", label: t("home.filterOffline") },
  ];

  return (
    <main className="dp-home">
      <div className="dp-home-centre">
        <div className="dp-home-head">
          <div>
            <h2 className="dp-page-heading">{t("home.radarTitle")}</h2>
            <p className="dp-page-subtitle">{t("home.nearbySubtitle")}</p>
          </div>
          <span
            className={`dp-home-ready ${snapshot.quic_listening ? "" : "dp-home-ready--off"}`}
          >
            <span
              className={`dp-status-dot ${snapshot.quic_listening ? "dp-status-dot--on" : "dp-status-dot--off"}`}
              aria-hidden="true"
            />
            {snapshot.quic_listening ? t("home.ready") : t("status.offline")}
          </span>
        </div>

        {snapshot.quic_error && (
          <NoticeBanner tone="warn">
            <strong>Listener error:</strong> {snapshot.quic_error}
          </NoticeBanner>
        )}

        {isControlled && (
          <section className="dp-session-banner dp-session-banner--controlled" role="status">
            <span className="dp-session-banner-avatar" aria-hidden="true">
              <DeviceIllustration
                tone={avatarToneFor(controlledBy[0]?.peerIdHex ?? "")}
                size={58}
              />
              <span className="dp-status-dot dp-status-dot--on dp-session-dot" />
            </span>
            <span className="dp-session-banner-text">
              <strong>
                {t("home.connectedTo")} {controlledBy.map((peer) => peer.name).join(", ")}
              </strong>
              <span>
                {t("home.controlledBy")} {controlledBy.map((peer) => peer.name).join(", ")}.{" "}
                {t("home.controlledHint")}
              </span>
            </span>
            <span className="dp-session-banner-actions">
              {controlledBy.map((peer) => (
                <ActionButton
                  key={peer.peerIdHex}
                  variant="primary"
                  onClick={() => void onDisconnectPeer(peer.peerIdHex)}
                >
                  {t("home.radarDisconnect")}
                </ActionButton>
              ))}
            </span>
          </section>
        )}

        {!isControlled && session.controlling.length > 0 && (
          <section className="dp-session-banner dp-session-banner--controlling" role="status">
            <span className="dp-session-banner-avatar" aria-hidden="true">
              <DeviceIllustration
                tone={avatarToneFor(session.controlling[0]?.peerIdHex ?? "")}
                size={58}
              />
              <span className="dp-status-dot dp-status-dot--on dp-session-dot" />
            </span>
            <span className="dp-session-banner-text">
              <strong>
                {t("home.controlling")}{" "}
                {session.controlling.map((peer) => peer.name).join(", ")}
              </strong>
              <span>
                {session.controlling
                  .map(
                    (peer) =>
                      `${peer.name} · Screen ${peer.screenNumber}${
                        peer.connected
                          ? ` · ${peer.rttMs} ms`
                          : ` · ${t("home.radarReconnecting")}`
                      }`,
                  )
                  .join("  ·  ")}
              </span>
            </span>
            <span className="dp-session-banner-actions">
              <ActionButton size="sm" onClick={onArrange}>
                {t("action.arrange")}
              </ActionButton>
              {session.controlling.map((peer) => (
                <ActionButton
                  key={peer.peerIdHex}
                  size="sm"
                  onClick={() => void onDisconnectPeer(peer.peerIdHex)}
                >
                  {t("home.radarDisconnect")}
                </ActionButton>
              ))}
            </span>
          </section>
        )}

        <NearbyRadar
          ownName={snapshot.config.machine_name}
          ownPlatform={formatPlatform(snapshot.platform_report.os)}
          ownConnectionNumber={snapshot.connection_number}
          ownNumberCopied={copiedKey === "conn"}
          listening={snapshot.quic_listening}
          discoveryEnabled={snapshot.config.settings.lan_discovery_enabled}
          peers={radarPeers}
          connectingPeerKey={connectingPeerKey}
          controlled={isControlled}
          onConnectPeer={(peer: RadarPeer) => {
            void submitConnect(peer.connectionNumber, peer.lanAddress, `device:${peer.key}`);
          }}
          onDisconnectPeer={(peer: RadarPeer) => {
            if (peer.peerIdHex) void onDisconnectPeer(peer.peerIdHex);
          }}
          onArrange={onArrange}
          onCopyOwnNumber={() => onCopy("conn", snapshot.connection_number)}
        />

        <div className="dp-stat-row">
          <div className="dp-stat-card">
            <span className="dp-stat-icon dp-stat-icon--blue">
              <RadarIcon size={20} />
            </span>
            <span className="dp-stat-text">
              <strong>
                {discoveredPeers.length}{" "}
                {discoveredPeers.length === 1
                  ? t("home.deviceFound")
                  : t("home.devicesFound")}
              </strong>
              <span>{t("home.onThisNetwork")}</span>
            </span>
          </div>
          <div className="dp-stat-card">
            <span className="dp-stat-icon dp-stat-icon--blue">
              <NetworkIcon size={20} />
            </span>
            <span className="dp-stat-text">
              <strong>{t("home.localNetworkCard")}</strong>
              <span className="dp-mono">
                {snapshot.quic_listening
                  ? snapshot.local_lan_address
                  : t("nav.offline")}
              </span>
            </span>
          </div>
          <div className="dp-stat-card">
            <span className="dp-stat-icon dp-stat-icon--blue">
              <LockIcon size={20} />
            </span>
            <span className="dp-stat-text">
              <strong>{t("home.secureCard")}</strong>
              <span>{t("home.secureCardBody")}</span>
            </span>
          </div>
        </div>
      </div>

      <aside className="dp-devices-panel" aria-label={t("home.devices")}>
        <div className="dp-devices-head">
          <h3 className="dp-devices-title">{t("home.devices")}</h3>
          <span className="dp-devices-online-pill">
            {onlineCount} {t("home.devicesOnline")}
          </span>
        </div>

        <div className="dp-devices-search">
          <SearchIcon size={15} />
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
            <DeviceIllustration tone={4} size={86} variant="monitor" muted />
            <p>{t("home.devicesEmpty")}</p>
          </div>
        ) : visiblePeers.length === 0 ? (
          <div className="dp-devices-empty">
            <p>{t("home.noMatchingDevices")}</p>
          </div>
        ) : (
          <ul className="dp-device-list">
            {visiblePeers.map((peer) => {
              const live = peer.status === "connected" || peer.status === "reconnecting";
              const busy = connectingKey === `device:${peer.key}`;
              const canConnect =
                !isControlled &&
                !live &&
                peer.supportsConsentPairing !== false &&
                peer.connectionNumber.length > 0;
              const menuOpen =
                peer.peerIdHex !== undefined && openMenuKey === peer.peerIdHex;
              const ip = peer.lanAddress
                ? peer.lanAddress.replace(/:\d+$/, "")
                : "";
              const subline = [peer.platform, ip || peer.connectionNumber]
                .filter(Boolean)
                .join(" · ");
              return (
                <li key={peer.key} className="dp-device-row">
                  <span className="dp-device-thumb" aria-hidden="true">
                    <DeviceIllustration
                      tone={avatarToneFor(peer.key)}
                      size={52}
                      variant={deviceVariantFor(peer.name, peer.key)}
                      muted={!isOnlinePeer(peer)}
                    />
                  </span>

                  <span className="dp-device-text">
                    <strong className="dp-device-name">{peer.name}</strong>
                    {subline && (
                      <span className={`dp-device-sub ${ip || peer.platform ? "" : "dp-mono"}`}>
                        {subline}
                      </span>
                    )}
                    <span className="dp-device-status">
                      <span
                        className={`dp-status-dot ${
                          isOnlinePeer(peer) ? "dp-status-dot--on" : "dp-status-dot--off"
                        } ${busy || peer.status === "reconnecting" ? "dp-status-dot--busy" : ""}`}
                        aria-hidden="true"
                      />
                      {deviceStatusText(peer)}
                      {peer.status === "connected" && peer.rttMs !== undefined && (
                        <span className="dp-mono dp-device-rtt">{peer.rttMs} ms</span>
                      )}
                    </span>
                  </span>

                  {live && peer.peerIdHex ? (
                    <ActionButton
                      size="sm"
                      onClick={() => void onDisconnectPeer(peer.peerIdHex as string)}
                    >
                      {t("home.radarDisconnect")}
                    </ActionButton>
                  ) : canConnect ? (
                    <ActionButton
                      variant="primary"
                      size="sm"
                      disabled={connectingKey !== null}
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
                      {!busy && <ArrowRightIcon size={13} />}
                    </ActionButton>
                  ) : !isControlled ? (
                    <ActionButton size="sm" disabled>
                      {t("home.unavailable")}
                    </ActionButton>
                  ) : null}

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
                          width="16"
                          height="16"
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
                          {peer.status === "connected" && !isControlled && (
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

        {!isControlled && (
          <div className="dp-manual-connect">
            <button
              type="button"
              className="dp-manual-toggle"
              aria-expanded={showManualConnect}
              onClick={() => setShowManualConnect((open) => !open)}
            >
              <span>{t("home.connectByNumberToggle")}</span>
              <span
                className={`dp-manual-chevron ${showManualConnect ? "dp-manual-chevron--open" : ""}`}
              >
                <ChevronRightIcon size={15} />
              </span>
            </button>
            {showManualConnect && (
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
                      connectingKey !== null ||
                      remoteNumberInput.replace(/\D/g, "").length !== 9
                    }
                  >
                    {connectingKey === "manual"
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
        )}

        <div className="dp-oneclick-card">
          <span className="dp-oneclick-icon">
            <RadarIcon size={19} />
          </span>
          <span className="dp-oneclick-text">
            <strong>{t("home.oneClickTitle")}</strong>
            <span>{t("home.oneClickBody")}</span>
          </span>
        </div>
      </aside>
    </main>
  );
}
