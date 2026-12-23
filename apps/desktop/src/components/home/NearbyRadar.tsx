import { useMemo, useState } from "react";
import { t } from "../../i18n";
import { ActionButton } from "../ui/ActionButton";
import {
  avatarToneFor,
  monogramFor,
  placeRadarPeers,
  type RadarPeer,
  type RadarPeerStatus,
} from "./radarLayout";

interface NearbyRadarProps {
  ownName: string;
  /** Formatted own platform, e.g. "Windows". Empty when unknown. */
  ownPlatform: string;
  ownConnectionNumber: string;
  listening: boolean;
  discoveryEnabled: boolean;
  listenPort: number;
  peers: RadarPeer[];
  /** Key of the peer currently connecting, if any. */
  connectingPeerKey: string | null;
  /** True only for the explicit dev-preview mock (?radarMock=1 in dev). */
  devPreview?: boolean;
  onConnectPeer: (peer: RadarPeer) => void;
  onDisconnectPeer: (peer: RadarPeer) => void;
  onArrange: () => void;
  onCopyOwnNumber: () => void;
}

function statusLabel(peer: RadarPeer, connecting: boolean): string {
  if (connecting) return t("home.radarConnecting");
  switch (peer.status) {
    case "connected":
      return peer.rttMs !== undefined
        ? `${t("home.radarConnected")} · ${peer.rttMs} ms`
        : t("home.radarConnected");
    case "reconnecting":
      return t("home.radarReconnecting");
    case "online-paired":
      return t("home.radarPairedOnline");
    case "online":
      if (peer.supportsConsentPairing === false) return t("home.radarUpdateRequired");
      return peer.platform ? `${peer.platform} · ${t("home.radarOnline")}` : t("home.radarOnline");
    case "paired-offline":
      return t("home.radarPairedOffline");
    case "revoked":
      return t("home.radarRevoked");
  }
}

function dotClass(status: RadarPeerStatus, connecting: boolean): string {
  if (connecting || status === "reconnecting") return "dp-radar-dot--busy";
  switch (status) {
    case "connected":
      return "dp-radar-dot--connected";
    case "online":
    case "online-paired":
      return "dp-radar-dot--online";
    default:
      return "dp-radar-dot--offline";
  }
}

/** Tap-to-connect is the primary gesture; a live link is never re-dialled. */
function canTapToConnect(peer: RadarPeer): boolean {
  if (peer.status === "connected" || peer.status === "reconnecting") return false;
  if (peer.supportsConsentPairing === false) return false;
  return peer.connectionNumber.length > 0;
}

export function NearbyRadar({
  ownName,
  ownPlatform,
  ownConnectionNumber,
  listening,
  discoveryEnabled,
  listenPort,
  peers,
  connectingPeerKey,
  devPreview = false,
  onConnectPeer,
  onDisconnectPeer,
  onArrange,
  onCopyOwnNumber,
}: NearbyRadarProps) {
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const placements = useMemo(() => placeRadarPeers(peers.map((peer) => peer.key)), [peers]);

  const selected =
    peers.find((peer) => peer.key === selectedKey) ??
    peers.find((peer) => peer.status === "connected") ??
    null;
  const onlineCount = peers.filter(
    (peer) => peer.status === "online" || peer.status === "online-paired",
  ).length;
  const connectedCount = peers.filter((peer) => peer.status === "connected").length;
  const anyConnecting = connectingPeerKey !== null;

  const handlePeerTap = (peer: RadarPeer) => {
    setSelectedKey(peer.key);
    if (canTapToConnect(peer)) onConnectPeer(peer);
  };

  return (
    <section className="dp-group" aria-label={t("home.radarTitle")}>
      <div className="dp-group-header">
        <h3 className="dp-group-title">{t("home.radarTitle")}</h3>
        <span className="dp-group-meta" aria-live="polite">
          {devPreview
            ? t("home.radarDevPreview")
            : connectedCount > 0
              ? `${connectedCount} ${t("home.radarConnected").toLowerCase()} · ${onlineCount} ${t("home.radarOnline").toLowerCase()}`
              : onlineCount > 0
                ? `${onlineCount} ${t("home.radarOnline").toLowerCase()}`
                : t("home.radarSearchingShort")}
        </span>
      </div>

      <div className="dp-radar-card">
        <div className="dp-radar-stage">
          <svg className="dp-radar-rings" viewBox="0 0 100 100" aria-hidden="true">
            <circle cx="50" cy="50" r="16.25" />
            <circle cx="50" cy="50" r="32.5" />
            <circle cx="50" cy="50" r="42.5" />
            <circle cx="50" cy="50" r="49" className="dp-radar-ring-outer" />
            <line x1="50" y1="1" x2="50" y2="4.5" />
            <line x1="50" y1="95.5" x2="50" y2="99" />
            <line x1="1" y1="50" x2="4.5" y2="50" />
            <line x1="95.5" y1="50" x2="99" y2="50" />
          </svg>
          {discoveryEnabled && listening && (
            <>
              <div className="dp-radar-pulse" aria-hidden="true" />
              <svg className="dp-radar-sweep" viewBox="0 0 100 100" aria-hidden="true">
                <path d="M50 50 L50 7.5 A42.5 42.5 0 0 1 71.25 13.2 Z" />
                <line x1="50" y1="50" x2="50" y2="7.5" />
              </svg>
            </>
          )}

          <button
            type="button"
            className="dp-radar-self"
            onClick={onCopyOwnNumber}
            aria-label={`${t("home.thisComputer")}: ${ownName}${ownPlatform ? `, ${ownPlatform}` : ""}. ${t("home.connectionNumber")} ${ownConnectionNumber}. ${t("home.radarCopyOwn")}`}
            title={t("home.radarCopyOwn")}
          >
            <span className="dp-radar-avatar dp-radar-avatar--self" aria-hidden="true">
              {monogramFor(ownName)}
              <span
                className={`dp-radar-dot ${listening ? "dp-radar-dot--connected" : "dp-radar-dot--busy"}`}
              />
            </span>
            <span className="dp-radar-name">{ownName}</span>
            <span className="dp-radar-sub">
              {ownPlatform ? `${ownPlatform} · ` : ""}
              <span className="dp-mono">{ownConnectionNumber}</span>
            </span>
          </button>

          {peers.map((peer) => {
            const placement = placements.get(peer.key);
            if (!placement) return null;
            const connecting = connectingPeerKey === peer.key;
            const label = statusLabel(peer, connecting);
            const actionHint = canTapToConnect(peer)
              ? peer.status === "revoked"
                ? t("home.radarTapToRepair")
                : t("home.radarTapToConnect")
              : peer.status === "connected" || peer.status === "reconnecting"
                ? t("home.radarTapForActions")
                : "";
            return (
              <button
                key={peer.key}
                type="button"
                className={[
                  "dp-radar-peer",
                  peer.status === "connected" ? "dp-radar-peer--connected" : "",
                  selected?.key === peer.key ? "dp-radar-peer--selected" : "",
                ]
                  .filter(Boolean)
                  .join(" ")}
                style={{ left: `${placement.xPercent}%`, top: `${placement.yPercent}%` }}
                disabled={anyConnecting && !connecting}
                aria-pressed={selected?.key === peer.key}
                aria-label={`${peer.name}${peer.platform ? `, ${peer.platform}` : ""}. ${label}.${peer.connectionNumber ? ` ${t("home.connectionNumber")} ${peer.connectionNumber}.` : ""}${actionHint ? ` ${actionHint}` : ""}`}
                onClick={() => handlePeerTap(peer)}
              >
                <span
                  className={`dp-radar-avatar dp-radar-avatar--${avatarToneFor(peer.key)}`}
                  aria-hidden="true"
                >
                  {monogramFor(peer.name)}
                  <span className={`dp-radar-dot ${dotClass(peer.status, connecting)}`} />
                </span>
                <span className="dp-radar-name">{peer.name}</span>
                <span className="dp-radar-sub">{label}</span>
              </button>
            );
          })}
        </div>

        <div className="dp-radar-footer">
          {peers.length === 0 ? (
            <div className="dp-radar-empty" aria-live="polite">
              <p className="dp-radar-empty-title">
                {discoveryEnabled ? t("home.radarSearching") : t("home.radarDiscoveryOff")}
              </p>
              <p className="dp-row-desc">
                {discoveryEnabled
                  ? `${t("home.radarHint")} UDP ${listenPort} + UDP 24801.`
                  : t("home.radarDiscoveryOffHint")}
              </p>
            </div>
          ) : (
            <>
              {selected && (
                <div className="dp-radar-selected">
                  <div className="dp-row-text">
                    <strong className="dp-device-name">{selected.name}</strong>
                    <span className="dp-row-desc">
                      {statusLabel(selected, connectingPeerKey === selected.key)}
                      {selected.platform ? ` · ${selected.platform}` : ""}
                      {selected.connectionNumber ? (
                        <>
                          {" · "}
                          <span className="dp-mono">{selected.connectionNumber}</span>
                        </>
                      ) : null}
                      {selected.lanAddress ? (
                        <>
                          {" · "}
                          <span className="dp-mono">{selected.lanAddress}</span>
                        </>
                      ) : null}
                    </span>
                  </div>
                  <div className="dp-radar-selected-actions">
                    {(selected.status === "connected" || selected.status === "reconnecting") &&
                      selected.peerIdHex && (
                        <>
                          {selected.status === "connected" && (
                            <ActionButton size="sm" onClick={onArrange}>
                              {t("action.arrange")}
                            </ActionButton>
                          )}
                          <ActionButton
                            size="sm"
                            onClick={() => onDisconnectPeer(selected)}
                          >
                            {t("home.radarDisconnect")}
                          </ActionButton>
                        </>
                      )}
                    {canTapToConnect(selected) && (
                      <ActionButton
                        variant="primary"
                        size="sm"
                        disabled={anyConnecting}
                        onClick={() => onConnectPeer(selected)}
                      >
                        {connectingPeerKey === selected.key
                          ? t("home.radarConnecting")
                          : selected.status === "revoked"
                            ? t("home.radarRepair")
                            : t("action.connect")}
                      </ActionButton>
                    )}
                    {selected.supportsConsentPairing === false &&
                      selected.status !== "connected" && (
                        <span className="dp-row-desc">{t("home.radarUpdateHint")}</span>
                      )}
                  </div>
                </div>
              )}
              <p className="dp-row-desc dp-radar-hint">
                {onlineCount > 0 || connectedCount === 0
                  ? t("home.radarTapHint")
                  : `${t("home.radarSearching")} ${t("home.radarHint")} UDP ${listenPort} + UDP 24801.`}
              </p>
              <ul className="dp-radar-legend" aria-label={t("home.radarLegend")}>
                <li>
                  <span className="dp-radar-dot dp-radar-dot--connected" aria-hidden="true" />
                  {t("home.radarConnected")}
                </li>
                <li>
                  <span className="dp-radar-dot dp-radar-dot--online" aria-hidden="true" />
                  {t("home.radarOnline")}
                </li>
                <li>
                  <span className="dp-radar-dot dp-radar-dot--offline" aria-hidden="true" />
                  {t("home.radarOffline")}
                </li>
              </ul>
            </>
          )}
        </div>
      </div>
    </section>
  );
}
