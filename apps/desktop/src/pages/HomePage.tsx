import { useMemo, useState } from "react";
import { NearbyRadar } from "../components/home/NearbyRadar";
import { buildRadarPeers, type RadarPeer } from "../components/home/radarLayout";
import { ActionButton } from "../components/ui/ActionButton";
import { GroupedIconBadge, GroupedSection } from "../components/ui/GroupedSection";
import { ComputerIcon, NetworkIcon } from "../components/ui/Icons";
import { NoticeBanner } from "../components/ui/NoticeBanner";
import { StatusBadge } from "../components/ui/StatusBadge";
import type { ToastKind } from "../components/ui/ToastStack";
import {
  peerIdHexToConnectionNumber,
  type DiscoveredLanPeer,
  type LivePeerMetric,
  type TrustedPeer,
  type UiSnapshotData,
} from "../daemonClient";
import { t } from "../i18n";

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
  const [connectingKey, setConnectingKey] = useState<string | null>(null);

  const radarMock = useMemo(devRadarMock, []);
  // In dev-preview mode the saved-systems cards show the same mock peers as
  // the radar, so the preview is coherent. Identical to props otherwise.
  const effectiveTrusted = radarMock?.trusted ?? snapshot.peers;
  const effectiveMetrics = radarMock?.metrics ?? liveMetrics;
  const liveConnectedCount = effectiveMetrics.filter((m) => m.connected).length;
  const radarPeers = useMemo(
    () =>
      buildRadarPeers({
        discovered: radarMock?.discovered ?? discoveredPeers,
        trusted: radarMock?.trusted ?? snapshot.peers,
        metrics: radarMock?.metrics ?? liveMetrics,
      }),
    [radarMock, discoveredPeers, snapshot.peers, liveMetrics],
  );
  const connectingPeerKey = connectingKey?.startsWith("radar:")
    ? connectingKey.slice("radar:".length)
    : null;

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
      // Only the manual form may use the typed fallback IP; a tapped radar/card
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

  return (
    <main className="dp-page">
      <div className="dp-page-header-row">
        <div>
          <h2 className="dp-page-heading" style={{ marginBottom: "0.15rem" }}>
            {snapshot.config.machine_name}
          </h2>
          <p className="dp-row-desc">
            {liveConnectedCount > 0
              ? `Screen 1 (Server) · ${liveConnectedCount} connected on LAN`
              : "Ready on local network · Tap a nearby device to connect"}
          </p>
        </div>
        <StatusBadge tone={snapshot.quic_listening ? "ok" : "warn"}>
          {snapshot.quic_listening ? t("status.listening") : t("status.offline")}
        </StatusBadge>
      </div>

      {snapshot.quic_error && (
        <div style={{ marginBottom: "1rem" }}>
          <NoticeBanner tone="warn">
            <strong>Listener error:</strong> {snapshot.quic_error}
          </NoticeBanner>
        </div>
      )}

      <NearbyRadar
        ownName={snapshot.config.machine_name}
        ownPlatform={formatPlatform(snapshot.platform_report.os)}
        ownConnectionNumber={snapshot.connection_number}
        listening={snapshot.quic_listening}
        discoveryEnabled={snapshot.config.settings.lan_discovery_enabled}
        listenPort={snapshot.config.settings.listen_port}
        peers={radarPeers}
        connectingPeerKey={connectingPeerKey}
        devPreview={radarMock !== null}
        onConnectPeer={(peer: RadarPeer) => {
          setRemoteNumberInput(peer.connectionNumber);
          void submitConnect(peer.connectionNumber, peer.lanAddress, `radar:${peer.key}`);
        }}
        onDisconnectPeer={(peer: RadarPeer) => {
          if (peer.peerIdHex) void onDisconnectPeer(peer.peerIdHex);
        }}
        onArrange={onArrange}
        onCopyOwnNumber={() => onCopy("conn", snapshot.connection_number)}
      />

      <GroupedSection title="Connection">
        <div className="dp-home-split">
          <div className="dp-home-pane">
            <div className="dp-pane-title-row">
              <GroupedIconBadge tone="slate">
                <ComputerIcon size={15} />
              </GroupedIconBadge>
              <span className="dp-group-title">{t("home.thisComputer")}</span>
            </div>

            <div>
              <p className="dp-row-desc" style={{ marginBottom: "0.2rem" }}>
                {t("home.connectionNumber")}
              </p>
              <div className="dp-conn-number-row">
                <span className="dp-conn-number">{snapshot.connection_number}</span>
                <ActionButton
                  size="sm"
                  onClick={() => onCopy("conn", snapshot.connection_number)}
                >
                  {copiedKey === "conn" ? t("action.copied") : t("action.copy")}
                </ActionButton>
              </div>
            </div>

            <p className="dp-row-desc">{t("home.thisComputerHint")}</p>

            <div className="dp-inline-meta">
              <span className="dp-row-desc">{t("home.lanAddress")}</span>
              <div className="dp-row-right">
                <span className="dp-mono">{snapshot.local_lan_address}</span>
                <ActionButton
                  size="sm"
                  onClick={() => onCopy("lan", snapshot.local_lan_address)}
                >
                  {copiedKey === "lan" ? t("action.copied") : t("action.copy")}
                </ActionButton>
              </div>
            </div>
          </div>

          <div className="dp-home-pane">
            <div className="dp-pane-title-row">
              <GroupedIconBadge tone="blue">
                <NetworkIcon size={15} />
              </GroupedIconBadge>
              <span className="dp-group-title">{t("home.connectRemote")}</span>
            </div>
            <p className="dp-row-desc">{t("home.connectHint")}</p>

            <div className="dp-field-stack">
              <label className="dp-group-title" htmlFor="remote-conn-number">
                {t("home.remoteNumberLabel")}
              </label>
              <div className="dp-field-row">
                <input
                  id="remote-conn-number"
                  className="dp-input dp-mono"
                  maxLength={11}
                  value={remoteNumberInput}
                  onChange={(e) => setRemoteNumberInput(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") void submitConnect();
                  }}
                  placeholder="482 194 703"
                />
                <ActionButton
                  variant="primary"
                  disabled={connectingKey !== null}
                  onClick={() => void submitConnect()}
                >
                  {connectingKey === "manual" ? "Connecting..." : t("action.connect")}
                </ActionButton>
              </div>
            </div>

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
          </div>
        </div>
      </GroupedSection>

      <section className="dp-group" aria-label={t("home.recentSystems")}>
        <div className="dp-group-header">
          <h3 className="dp-group-title">{t("home.recentSystems")}</h3>
          <span className="dp-group-meta">
            {liveConnectedCount} connected · {effectiveTrusted.length} saved
          </span>
        </div>

        {effectiveTrusted.length === 0 ? (
          <div className="dp-group-surface">
            <div className="dp-empty-state">{t("home.recentEmpty")}</div>
          </div>
        ) : (
          <div className="dp-device-grid">
            {effectiveTrusted.map((peer, idx) => {
              const metric = effectiveMetrics.find((m) => m.peer_id_hex === peer.peer_id_hex);
              const isConnected = Boolean(metric?.connected);
              const isReconnecting = Boolean(metric && !metric.connected);
              const screenNum = metric ? metric.screen_number : idx + 2;
              const derivedConnNum = peerIdHexToConnectionNumber(peer.peer_id_hex);
              const digits = derivedConnNum.replace(/\D/g, "");
              const nearbyMatch = (radarMock?.discovered ?? discoveredPeers).find(
                (d) => d.connection_digits === digits,
              );
              const displayName = nearbyMatch?.display_name ?? peer.display_name;
              const cardBusy =
                connectingKey === `peer:${peer.peer_id_hex}` ||
                connectingKey === `radar:${digits}`;

              return (
                <article key={peer.peer_id_hex} className="dp-device-card">
                  <div className="dp-device-card-head">
                    <div className="dp-device-card-ident">
                      <span
                        className={`dp-screen-num ${isConnected ? "dp-screen-num--active" : ""}`}
                      >
                        {screenNum}
                      </span>
                      <div className="dp-row-text">
                        <strong className="dp-device-name">{displayName}</strong>
                        <span className="dp-row-desc dp-mono">
                          {derivedConnNum || peer.peer_id_hex.slice(0, 12)}
                        </span>
                      </div>
                    </div>

                    {peer.revoked ? (
                      <StatusBadge tone="neutral">{t("devices.status.revoked")}</StatusBadge>
                    ) : isConnected && metric ? (
                      <StatusBadge tone="ok">Connected · {metric.rtt_ms} ms</StatusBadge>
                    ) : isReconnecting ? (
                      <StatusBadge tone="warn">Reconnecting...</StatusBadge>
                    ) : (
                      <StatusBadge tone="neutral">Offline</StatusBadge>
                    )}
                  </div>

                  <div className="dp-device-card-meta">
                    <span>
                      {t("devices.fingerprint")}:{" "}
                      <span className="dp-mono">{peer.peer_id_hex.slice(0, 12)}</span>
                    </span>
                    {nearbyMatch && !isConnected && (
                      <span className="dp-mono" style={{ color: "var(--dp-green)" }}>
                        Available on LAN
                      </span>
                    )}
                  </div>

                  <div className="dp-device-card-actions">
                    {!isConnected && (
                      <ActionButton
                        variant="primary"
                        size="sm"
                        disabled={connectingKey !== null || !derivedConnNum}
                        onClick={() =>
                          void submitConnect(
                            derivedConnNum,
                            nearbyMatch?.lan_address,
                            `peer:${peer.peer_id_hex}`,
                          )
                        }
                      >
                        {cardBusy ? "Connecting..." : t("action.connect")}
                      </ActionButton>
                    )}

                    {!peer.revoked && isConnected && (
                      <ActionButton size="sm" onClick={onArrange}>
                        {t("action.arrange")}
                      </ActionButton>
                    )}

                    {!peer.revoked && (isConnected || isReconnecting) && (
                      <ActionButton
                        size="sm"
                        onClick={() => void onDisconnectPeer(peer.peer_id_hex)}
                      >
                        Disconnect
                      </ActionButton>
                    )}

                    <div className="dp-device-card-secondary">
                      {!peer.revoked && (
                        <ActionButton
                          size="sm"
                          onClick={() => void onRevokePeer(peer.peer_id_hex)}
                        >
                          {t("action.revoke")}
                        </ActionButton>
                      )}
                      <ActionButton
                        variant="danger"
                        size="sm"
                        onClick={() => void onDeletePeer(peer.peer_id_hex)}
                      >
                        {t("action.delete")}
                      </ActionButton>
                    </div>
                  </div>
                </article>
              );
            })}
          </div>
        )}
      </section>
    </main>
  );
}
