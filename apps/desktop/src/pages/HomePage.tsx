import { useState } from "react";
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

  const liveConnectedCount = liveMetrics.filter((m) => m.connected).length;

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
      const msg = await onConnect(rawNum, overrideIp ?? manualIpInput);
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
              : "Ready on local network · Enter a 9-digit number to connect"}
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

            {discoveredPeers.length > 0 && (
              <div className="dp-nearby-list">
                <span className="dp-group-title">{t("home.nearbyLan")}</span>
                {discoveredPeers.map((peer) => (
                  <div key={peer.connection_digits} className="dp-nearby-row">
                    <span>
                      <strong>{peer.display_name}</strong>{" "}
                      <span className="dp-mono" style={{ color: "var(--dp-muted)" }}>
                        {peer.connection_number}
                      </span>
                    </span>
                    <ActionButton
                      size="sm"
                      disabled={connectingKey !== null}
                      onClick={() => {
                        setRemoteNumberInput(peer.connection_number);
                        void submitConnect(
                          peer.connection_number,
                          peer.lan_address,
                          `nearby:${peer.connection_digits}`,
                        );
                      }}
                    >
                      {connectingKey === `nearby:${peer.connection_digits}`
                        ? "Connecting..."
                        : t("action.connect")}
                    </ActionButton>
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
          </div>
        </div>
      </GroupedSection>

      <section className="dp-group" aria-label={t("home.recentSystems")}>
        <div className="dp-group-header">
          <h3 className="dp-group-title">{t("home.recentSystems")}</h3>
          <span className="dp-group-meta">
            {liveConnectedCount} connected · {snapshot.peers.length} saved
          </span>
        </div>

        {snapshot.peers.length === 0 ? (
          <div className="dp-group-surface">
            <div className="dp-empty-state">{t("home.recentEmpty")}</div>
          </div>
        ) : (
          <div className="dp-device-grid">
            {snapshot.peers.map((peer, idx) => {
              const metric = liveMetrics.find((m) => m.peer_id_hex === peer.peer_id_hex);
              const isConnected = Boolean(metric?.connected);
              const isReconnecting = Boolean(metric && !metric.connected);
              const screenNum = metric ? metric.screen_number : idx + 2;
              const derivedConnNum = peerIdHexToConnectionNumber(peer.peer_id_hex);
              const digits = derivedConnNum.replace(/\D/g, "");
              const nearbyMatch = discoveredPeers.find((d) => d.connection_digits === digits);
              const displayName = nearbyMatch?.display_name ?? peer.display_name;
              const cardBusy = connectingKey === `peer:${peer.peer_id_hex}`;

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
