import { useMemo, useState } from "react";
import { DriftpadLogo } from "../DriftpadLogo";
import { t } from "../../i18n";
import { ActionButton } from "../ui/ActionButton";
import { CheckIcon, CopyIcon, NetworkIcon } from "../ui/Icons";
import { DeviceIllustration, deviceVariantFor } from "../ui/Illustrations";
import {
  avatarToneFor,
  placeRadarPeers,
  placeRadarTiles,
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
      return t("home.radarConnected");
    case "reconnecting":
      return t("home.radarReconnecting");
    case "online-paired":
    case "online":
      return peer.supportsConsentPairing === false
        ? t("home.radarUpdateRequired")
        : t("home.radarOnline");
    case "paired-offline":
      return t("home.radarOffline");
    case "revoked":
      return t("home.radarRevoked");
  }
}

function dotClass(status: RadarPeerStatus, connecting: boolean): string {
  if (connecting || status === "reconnecting") return "dp-status-dot--busy";
  switch (status) {
    case "connected":
    case "online":
    case "online-paired":
      return "dp-status-dot--on";
    default:
      return "dp-status-dot--off";
  }
}

/** Tap-to-connect is the primary gesture; a live link is never re-dialled. */
function canTapToConnect(peer: RadarPeer): boolean {
  if (peer.status === "connected" || peer.status === "reconnecting") return false;
  if (peer.supportsConsentPairing === false) return false;
  return peer.connectionNumber.length > 0;
}

/** "192.168.1.24:24800" -> "192.168.1.24" (real discovery data only). */
function ipOf(lanAddress?: string): string {
  if (!lanAddress) return "";
  const host = lanAddress.replace(/^\[(.*)\](?::\d+)?$/, "$1");
  const lastColon = host.lastIndexOf(":");
  return lastColon > 0 && /^\d+$/.test(host.slice(lastColon + 1))
    ? host.slice(0, lastColon)
    : host;
}

/**
 * Concept-2 radar: soft blue sweep + dashed rings, own device in the
 * centre, and peers as large premium white device tiles. All data is
 * real daemon data (discovery / trusted / live metrics merged upstream).
 */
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

  // Large corner tiles for up to six peers; compact ring tiles beyond.
  const tilePlacements = useMemo(
    () => placeRadarTiles(peers.map((peer) => peer.key)),
    [peers],
  );
  const ringPlacements = useMemo(
    () => (tilePlacements ? null : placeRadarPeers(peers.map((peer) => peer.key))),
    [peers, tilePlacements],
  );
  const placementFor = (key: string) =>
    tilePlacements?.get(key) ?? ringPlacements?.get(key);

  const selected =
    peers.find((peer) => peer.key === selectedKey) ??
    peers.find((peer) => peer.status === "connected") ??
    null;
  const anyConnecting = connectingPeerKey !== null;
  const selectedNeedsUpdate =
    selected !== null &&
    selected.supportsConsentPairing === false &&
    selected.status !== "connected";
  const compact = peers.length > 6;

  const handlePeerTap = (peer: RadarPeer) => {
    setSelectedKey(peer.key);
    if (!controlled && canTapToConnect(peer)) onConnectPeer(peer);
  };

  return (
    <section className="dp-radar" aria-label={t("home.radarTitle")}>
      <div className={`dp-radar-stage dp-radar-stage--count-${Math.min(peers.length, 7)} ${compact ? "dp-radar-stage--compact" : ""}`}>
        {/* rings + connector lines + sweep */}
        <svg
          className="dp-radar-rings"
          viewBox="0 0 100 100"
          preserveAspectRatio="none"
          aria-hidden="true"
        >
          <ellipse cx="50" cy="50" rx="17" ry="21" />
          <ellipse cx="50" cy="50" rx="30" ry="36" />
          <ellipse cx="50" cy="50" rx="41" ry="47" />
          <ellipse cx="50" cy="50" rx="49" ry="55" className="dp-radar-ring-outer" />
          {peers.map((peer) => {
            const placement = placementFor(peer.key);
            if (!placement) return null;
            return (
              <line
                key={peer.key}
                className="dp-radar-link"
                x1="50"
                y1="50"
                x2={placement.xPercent}
                y2={placement.yPercent}
              />
            );
          })}
        </svg>
        {discoveryEnabled && listening && (
          <svg
            className="dp-radar-sweep"
            viewBox="0 0 100 100"
            preserveAspectRatio="none"
            aria-hidden="true"
          >
            <g className="dp-radar-sweep-rotor">
              <path d="M50 50 L50 2 A48 48 0 0 1 84 16 Z" className="dp-radar-sweep-wedge" />
              <path d="M50 50 L50 2 A48 48 0 0 1 66 7.5 Z" className="dp-radar-sweep-wedge dp-radar-sweep-wedge--strong" />
              <line x1="50" y1="50" x2="50" y2="2" className="dp-radar-sweep-edge" />
            </g>
          </svg>
        )}
        <span className="dp-radar-glow" aria-hidden="true" />
        <span className="dp-radar-ring-dot" style={{ left: "71%", top: "18%" }} aria-hidden="true" />
        <span className="dp-radar-ring-dot" style={{ left: "26%", top: "62%" }} aria-hidden="true" />
        <span className="dp-radar-ring-dot" style={{ left: "63%", top: "78%" }} aria-hidden="true" />
        <span className="dp-radar-ring-dot" style={{ left: "38%", top: "24%" }} aria-hidden="true" />

        {/* own device, centre */}
        <div className="dp-radar-self">
          <span className="dp-radar-self-badge" aria-hidden="true">
            <DriftpadLogo size={56} />
            <span
              className={`dp-status-dot dp-radar-self-dot ${listening ? "dp-status-dot--on" : "dp-status-dot--busy"}`}
            />
          </span>
          <span className="dp-radar-self-name">{ownName}</span>
          {ownPlatform && <span className="dp-radar-self-platform">{ownPlatform}</span>}
          <button
            type="button"
            className="dp-radar-own-number"
            onClick={onCopyOwnNumber}
            title={t("home.radarCopyOwn")}
            aria-label={`${t("home.thisComputer")}: ${ownName}. ${t("home.connectionNumber")} ${ownConnectionNumber}. ${t("home.radarCopyOwn")}`}
          >
            <span className="dp-mono">{ownConnectionNumber}</span>
            {ownNumberCopied ? <CheckIcon size={12} /> : <CopyIcon size={12} />}
          </button>
        </div>

        {/* peer tiles */}
        {peers.map((peer, peerIndex) => {
          const placement = placementFor(peer.key);
          if (!placement) return null;
          const connecting = connectingPeerKey === peer.key;
          const label = statusLabel(peer, connecting);
          const ip = ipOf(peer.lanAddress);
          const subline = [peer.platform, ip].filter(Boolean).join(" · ");
          const live = peer.status === "connected" || peer.status === "reconnecting";
          const offline = peer.status === "paired-offline" || peer.status === "revoked";
          const tappable = !controlled && canTapToConnect(peer);
          const actionHint = tappable
            ? peer.status === "revoked"
              ? t("home.radarTapToRepair")
              : t("home.radarTapToConnect")
            : live
              ? t("home.radarTapForActions")
              : "";

          const tileBody = (
            <>
              <span className="dp-tile-status">
                <span
                  className={`dp-status-dot ${dotClass(peer.status, connecting)}`}
                  aria-hidden="true"
                />
                {label}
              </span>
              <span className="dp-tile-art" aria-hidden="true">
                <DeviceIllustration
                  tone={avatarToneFor(peer.key)}
                  size={compact ? 84 : 118}
                  variant={deviceVariantFor(peer.name, peer.key)}
                  muted={offline}
                />
              </span>
              <span className="dp-tile-name">{peer.name}</span>
              {subline && <span className="dp-tile-sub">{subline}</span>}
              <span className="dp-tile-foot">
                {peer.status === "connected" && peer.rttMs !== undefined ? (
                  <>
                    <NetworkIcon size={13} />
                    <span className="dp-mono">{peer.rttMs} ms</span>
                  </>
                ) : peer.connectionNumber ? (
                  <span className="dp-mono dp-tile-number">{peer.connectionNumber}</span>
                ) : null}
                {tappable && (
                  <span className="dp-tile-cta">
                    {peer.status === "revoked" ? t("home.radarRepair") : t("action.connect")}
                  </span>
                )}
              </span>
              {live && peer.peerIdHex && (
                <span className="dp-tile-actions">
                  {peer.status === "connected" && !controlled && (
                    <ActionButton size="sm" onClick={onArrange}>
                      {t("action.arrange")}
                    </ActionButton>
                  )}
                  <ActionButton size="sm" onClick={() => onDisconnectPeer(peer)}>
                    {t("home.radarDisconnect")}
                  </ActionButton>
                </span>
              )}
            </>
          );

          const className = [
            "dp-radar-tile",
            peer.status === "connected" ? "dp-radar-tile--connected" : "",
            offline ? "dp-radar-tile--offline" : "",
            selected?.key === peer.key ? "dp-radar-tile--selected" : "",
            connecting ? "dp-radar-tile--connecting" : "",
          ]
            .filter(Boolean)
            .join(" ");
          const style = { left: `${placement.xPercent}%`, top: `${placement.yPercent}%` };
          const ariaLabel = `${peer.name}${peer.platform ? `, ${peer.platform}` : ""}. ${label}.${
            peer.connectionNumber
              ? ` ${t("home.connectionNumber")} ${peer.connectionNumber}.`
              : ""
          }${actionHint ? ` ${actionHint}` : ""}`;

          return tappable || (!live && peer.supportsConsentPairing !== false) ? (
            <button
              key={peer.key}
              type="button"
              className={className}
              style={style}
              disabled={(anyConnecting && !connecting) || controlled}
              data-slot={peerIndex}
              aria-pressed={selected?.key === peer.key}
              aria-label={ariaLabel}
              onClick={() => handlePeerTap(peer)}
            >
              {tileBody}
            </button>
          ) : (
            <div
              key={peer.key}
              className={className}
              style={style}
              data-slot={peerIndex}
              role="group"
              aria-label={ariaLabel}
              onClick={() => setSelectedKey(peer.key)}
            >
              {tileBody}
            </div>
          );
        })}

        {peers.length === 0 && (
          <p className="dp-radar-empty" aria-live="polite">
            {discoveryEnabled ? t("home.radarSearching") : t("home.radarDiscoveryOff")}
          </p>
        )}
      </div>

      {selectedNeedsUpdate && <p className="dp-radar-note">{t("home.radarUpdateHint")}</p>}
    </section>
  );
}
