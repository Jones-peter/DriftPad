import { useMemo, useState } from "react";
import { t } from "../../i18n";
import { ActionButton } from "../ui/ActionButton";
import { DeviceIllustration } from "../ui/Illustrations";
import {
  avatarToneFor,
  placeRadarPeers,
  type RadarPeer,
  type RadarPeerStatus,
} from "./radarLayout";

interface NearbyRadarProps {
  ownName: string;
  /** Formatted own platform, e.g. "Windows". Empty when unknown. */
  ownPlatform: string;
  ownConnectionNumber: string;
  /** True briefly after the own number was copied. */
  ownNumberCopied?: boolean;
  listening: boolean;
  discoveryEnabled: boolean;
  peers: RadarPeer[];
  /** Key of the peer currently connecting, if any. */
  connectingPeerKey: string | null;
  /**
   * True while another computer controls this one: tap-to-connect and
   * Arrange are hidden (the controlling computer owns the session).
   */
  controlled?: boolean;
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
      return t("home.radarOnline");
    case "online":
      if (peer.supportsConsentPairing === false) return t("home.radarUpdateRequired");
      return peer.platform ? `${peer.platform} · ${t("home.radarOnline")}` : t("home.radarOnline");
    case "paired-offline":
      return t("home.radarOffline");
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

function CopyIcon() {
  return (
    <svg
      width="13"
      height="13"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <rect x="9" y="9" width="12" height="12" rx="2" />
      <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1" />
    </svg>
  );
}

function CheckIcon() {
  return (
    <svg
      width="13"
      height="13"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M20 6L9 17l-5-5" />
    </svg>
  );
}

export function NearbyRadar({
  ownName,
  ownPlatform,
  ownConnectionNumber,
  ownNumberCopied = false,
  listening,
  discoveryEnabled,
  peers,
  connectingPeerKey,
  controlled = false,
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
  const selectedLive =
    selected !== null &&
    (selected.status === "connected" || selected.status === "reconnecting") &&
    selected.peerIdHex !== undefined;
  const selectedNeedsUpdate =
    selected !== null &&
    selected.supportsConsentPairing === false &&
    selected.status !== "connected";

  const handlePeerTap = (peer: RadarPeer) => {
    setSelectedKey(peer.key);
    if (!controlled && canTapToConnect(peer)) onConnectPeer(peer);
  };

  return (
    <section className="dp-radar-card" aria-label={t("home.radarTitle")}>
      <div className="dp-radar-head">
        <h3 className="dp-radar-title">{t("home.radarTitle")}</h3>
        <span className="dp-radar-count" aria-live="polite">
          {connectedCount > 0
            ? `${connectedCount} ${t("home.radarConnected").toLowerCase()}`
            : onlineCount > 0
              ? `${onlineCount} ${t("home.radarOnline").toLowerCase()}`
              : discoveryEnabled
                ? t("home.radarSearchingShort")
                : t("home.radarDiscoveryOff")}
        </span>
      </div>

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
            <DeviceIllustration tone="self" size={46} variant="monitor" />
            <span
              className={`dp-radar-dot ${listening ? "dp-radar-dot--connected" : "dp-radar-dot--busy"}`}
            />
          </span>
          <span className="dp-radar-name">{ownName}</span>
          <span className="dp-radar-own-number">
            <span className="dp-mono">{ownConnectionNumber}</span>
            {ownNumberCopied ? <CheckIcon /> : <CopyIcon />}
          </span>
        </button>

        {peers.map((peer) => {
          const placement = placements.get(peer.key);
          if (!placement) return null;
          const connecting = connectingPeerKey === peer.key;
          const label = statusLabel(peer, connecting);
          const actionHint = !controlled && canTapToConnect(peer)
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
                <DeviceIllustration tone={avatarToneFor(peer.key)} size={36} />
                <span className={`dp-radar-dot ${dotClass(peer.status, connecting)}`} />
              </span>
              <span className="dp-radar-name">{peer.name}</span>
              <span className="dp-radar-sub">{label}</span>
            </button>
          );
        })}
      </div>

      {peers.length === 0 ? (
        <p className="dp-radar-empty" aria-live="polite">
          {discoveryEnabled ? t("home.radarSearching") : t("home.radarDiscoveryOff")}
        </p>
      ) : selectedLive && selected ? (
        <div className="dp-radar-livebar">
          <span className="dp-radar-livebar-text">
            <strong>{selected.name}</strong>
            <span>{statusLabel(selected, false)}</span>
          </span>
          <span className="dp-radar-livebar-actions">
            {selected.status === "connected" && !controlled && (
              <ActionButton size="sm" onClick={onArrange}>
                {t("action.arrange")}
              </ActionButton>
            )}
            <ActionButton size="sm" onClick={() => onDisconnectPeer(selected)}>
              {t("home.radarDisconnect")}
            </ActionButton>
          </span>
        </div>
      ) : selectedNeedsUpdate ? (
        <p className="dp-radar-empty">{t("home.radarUpdateHint")}</p>
      ) : null}
    </section>
  );
}
