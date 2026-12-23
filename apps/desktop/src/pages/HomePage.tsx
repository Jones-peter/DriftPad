import { useEffect, useMemo, useState } from "react";
import { NearbyRadar } from "../components/home/NearbyRadar";
import {
  avatarToneFor,
  buildRadarPeers,
  type RadarPeer,
} from "../components/home/radarLayout";
import { ActionButton } from "../components/ui/ActionButton";
import { DeviceIllustration } from "../components/ui/Illustrations";
import { NoticeBanner } from "../components/ui/NoticeBanner";
import type { ToastKind } from "../components/ui/ToastStack";
import {
  peerIdHexToConnectionNumber,
  type DiscoveredLanPeer,
  type LivePeerMetric,
  type TrustedPeer,
  type UiSnapshotData,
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

function formatPlatform(os: string): string {
  const known: Record<string, string> = {
    windows: "Windows",
    macos: "macOS",
    darwin: "macOS",
    linux: "Linux",
  };
  return known[os.toLowerCase()] ?? (os ? os[0]?.toUpperCase() + os.slice(1) : "");
}

/**
 * Dev-only radar preview data, behind an explicit flag: open the Vite dev
 * server with `?radarMock=1`. `import.meta.env.DEV` is false in production
 * builds, so these devices can never appear in a shipped app.
 */
function devRadarMock(): {
  discovered: DiscoveredLanPeer[];
  trusted: TrustedPeer[];
  metrics: LivePeerMetric[];
} | null {
  if (!import.meta.env.DEV || typeof window === "undefined") return null;
  if (new URLSearchParams(window.location.search).get("radarMock") !== "1") return null;

  const trusted: TrustedPeer[] = [
    { peer_id_hex: "a1b2c3d4e5f60718293a4b5c6d7e8f90", display_name: "Home PC", paired_at_unix_s: 0, revoked: false },
    { peer_id_hex: "11223344556677889900aabbccddeeff", display_name: "Office Desktop", paired_at_unix_s: 0, revoked: false },
    { peer_id_hex: "ffeeddccbbaa00998877665544332211", display_name: "Old ThinkPad", paired_at_unix_s: 0, revoked: false },
  ];
  const discoveredFor = (peer: TrustedPeer, lanAddress: string): DiscoveredLanPeer => {
    const connectionNumber = peerIdHexToConnectionNumber(peer.peer_id_hex);
    return {
      connection_number: connectionNumber,
      connection_digits: connectionNumber.replace(/\D/g, ""),
      display_name: peer.display_name,
      lan_address: lanAddress,
      supports_consent_pairing: true,
    };
  };
  return {
    trusted,
    discovered: [
      discoveredFor(trusted[0] as TrustedPeer, "192.168.1.24:24800"),
      discoveredFor(trusted[1] as TrustedPeer, "192.168.1.31:24800"),
      {
        connection_number: "731 905 442",
        connection_digits: "731905442",
        display_name: "Studio Laptop",
        lan_address: "192.168.1.42:24800",
        supports_consent_pairing: true,
      },
      {
        connection_number: "208 664 917",
        connection_digits: "208664917",
        display_name: "Priya's MacBook",
        lan_address: "192.168.1.57:24800",
        supports_consent_pairing: true,
      },
    ],
    metrics: [
      {
        peer_id_hex: (trusted[0] as TrustedPeer).peer_id_hex,
        screen_number: 2,
        connected: true,
        rtt_ms: 4,
        motion_coalesced: 0,
        enter_acked: true,
        injection_failures: 0,
      },
    ],
  };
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
  const [connectingKey, setConnectingKey] = useState<string | null>(null);
  const [openMenuKey, setOpenMenuKey] = useState<string | null>(null);

  const radarMock = useMemo(devRadarMock, []);
  // In dev-preview mode the saved list shows the same mock peers as the
  // radar, so the preview is coherent. Identical to props otherwise.
  const effectiveTrusted = radarMock?.trusted ?? snapshot.peers;
  const effectiveDiscovered = radarMock?.discovered ?? discoveredPeers;
  const effectiveMetrics = radarMock?.metrics ?? liveMetrics;
  const radarPeers = useMemo(
    () =>
      buildRadarPeers({
        discovered: effectiveDiscovered,
        trusted: effectiveTrusted,
        metrics: effectiveMetrics,
      }),
    [effectiveDiscovered, effectiveTrusted, effectiveMetrics],
  );
  const connectingPeerKey = connectingKey?.startsWith("device:")
    ? connectingKey.slice("device:".length)
    : null;

  // Who controls whom. While another computer controls this one, connect
  // options are hidden and the session state takes their place.
  const session = useMemo(
    () =>
      deriveSessionRole({
        configRole: snapshot.config.role,
        peers: effectiveTrusted,
        metrics: effectiveMetrics,
        discovered: effectiveDiscovered,
      }),
    [snapshot.config.role, effectiveTrusted, effectiveMetrics, effectiveDiscovered],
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
        return peer.rttMs !== undefined
          ? `${t("home.radarConnected")} · ${peer.rttMs} ms`
          : t("home.radarConnected");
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

  return (
    <main className="dp-page dp-home">
      <div className="dp-home-head">
        <h2 className="dp-home-name">{snapshot.config.machine_name}</h2>
        <span
          className={`dp-home-ready ${snapshot.quic_listening ? "" : "dp-home-ready--off"}`}
        >
          <span className="dp-home-ready-dot" aria-hidden="true" />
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
            <DeviceIllustration tone={avatarToneFor(controlledBy[0]?.peerIdHex ?? "")} size={44} />
            <span className="dp-radar-dot dp-radar-dot--connected" />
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
              size={40}
            />
            <span className="dp-radar-dot dp-radar-dot--connected" />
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
                      peer.connected ? ` · ${peer.rttMs} ms` : ` · ${t("home.radarReconnecting")}`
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

      <div className="dp-home-grid">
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

        <div className="dp-home-side">
          {!isControlled && (
            <form
              className="dp-connect-bar"
              onSubmit={(e) => {
                e.preventDefault();
                void submitConnect();
              }}
            >
              <h3 className="dp-connect-title">{t("home.connectTitle")}</h3>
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
                  {connectingKey === "manual" ? t("home.radarConnecting") : t("action.connect")}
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

          <section className="dp-saved" aria-label={t("home.devices")}>
            <h3 className="dp-saved-title">{t("home.devices")}</h3>
            {radarPeers.length === 0 ? (
              <div className="dp-devices-empty">
                <DeviceIllustration tone={4} size={56} />
                <p>{t("home.devicesEmpty")}</p>
              </div>
            ) : (
              <ul className="dp-saved-list">
                {radarPeers.map((peer) => {
                  const live = peer.status === "connected" || peer.status === "reconnecting";
                  const busy = connectingKey === `device:${peer.key}`;
                  const canConnect =
                    !isControlled &&
                    !live &&
                    peer.supportsConsentPairing !== false &&
                    peer.connectionNumber.length > 0;
                  const menuOpen = peer.peerIdHex !== undefined && openMenuKey === peer.peerIdHex;
                  return (
                    <li key={peer.key} className="dp-saved-row">
                      <span
                        className={`dp-saved-avatar dp-radar-avatar--${avatarToneFor(peer.key)}`}
                        aria-hidden="true"
                      >
                        <DeviceIllustration tone={avatarToneFor(peer.key)} size={30} />
                        <span
                          className={`dp-radar-dot ${
                            peer.status === "connected"
                              ? "dp-radar-dot--connected"
                              : peer.status === "online" || peer.status === "online-paired"
                                ? "dp-radar-dot--online"
                                : peer.status === "reconnecting" || busy
                                  ? "dp-radar-dot--busy"
                                  : "dp-radar-dot--offline"
                          }`}
                        />
                      </span>

                      <span className="dp-saved-text">
                        <strong className="dp-saved-name">{peer.name}</strong>
                        <span className="dp-saved-sub">
                          {peer.connectionNumber && (
                            <>
                              <span className="dp-mono">{peer.connectionNumber}</span>
                              <span aria-hidden="true"> · </span>
                            </>
                          )}
                          {deviceStatusText(peer)}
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
                        </ActionButton>
                      ) : null}

                      {peer.peerIdHex && (
                        <span className="dp-saved-menu-root" data-menu-root>
                          <button
                            type="button"
                            className="dp-saved-menu-btn"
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
                            <span className="dp-saved-menu" role="menu">
                              {peer.status === "connected" && !isControlled && (
                                <button
                                  type="button"
                                  role="menuitem"
                                  className="dp-saved-menu-item"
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
                                  className="dp-saved-menu-item"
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
                                className="dp-saved-menu-item dp-saved-menu-item--danger"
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
          </section>
        </div>
      </div>
    </main>
  );
}
