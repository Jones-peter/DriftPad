import { useMemo } from "react";
import { DriftpadLogo } from "../DriftpadLogo";
import { t } from "../../i18n";
import { DeviceIllustration, deviceVariantFor } from "../ui/Illustrations";
import {
  avatarToneFor,
  isOnlineRadarPeer,
  placeRadarPeers,
  placeRadarTiles,
  type RadarPeer,
  type RadarPeerStatus,
} from "./radarLayout";

interface NearbyRadarProps {
  ownName: string;
  /** Formatted own platform, e.g. "Windows". Empty when unknown. */
  ownPlatform: string;
  listening: boolean;
  discoveryEnabled: boolean;
  /** All known peers; the radar itself only ever shows online ones. */
  peers: RadarPeer[];
  /** Key of the peer currently connecting, if any. */
  connectingPeerKey: string | null;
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
  return "dp-status-dot--on";
}

/**
 * Round-4 radar: static subtle rings (no sweep, no rotation), this
 * computer in the centre, and small tiles for ONLINE systems only.
 * A tile is illustration + name + status dot — no buttons here; every
 * action (Connect / Disconnect / …) lives in the side device list.
 */
export function NearbyRadar({
  ownName,
  ownPlatform,
  listening,
  discoveryEnabled,
  peers,
  connectingPeerKey,
}: NearbyRadarProps) {
  const onlinePeers = useMemo(() => peers.filter(isOnlineRadarPeer), [peers]);

  const tilePlacements = useMemo(
    () => placeRadarTiles(onlinePeers.map((peer) => peer.key)),
    [onlinePeers],
  );
  const ringPlacements = useMemo(
    () => (tilePlacements ? null : placeRadarPeers(onlinePeers.map((peer) => peer.key))),
    [onlinePeers, tilePlacements],
  );
  const placementFor = (key: string) =>
    tilePlacements?.get(key) ?? ringPlacements?.get(key);

  return (
    <section className="dp-radar" aria-label={t("home.radarTitle")}>
      <div
        className={`dp-radar-stage dp-radar-stage--count-${Math.min(onlinePeers.length, 7)}`}
      >
        {/* static rings only — deliberately no sweep / rotation */}
        <svg
          className="dp-radar-rings"
          viewBox="0 0 100 100"
          preserveAspectRatio="none"
          aria-hidden="true"
        >
          <ellipse cx="50" cy="50" rx="18" ry="22" />
          <ellipse cx="50" cy="50" rx="31" ry="37" />
          <ellipse cx="50" cy="50" rx="43" ry="49" />
        </svg>

        {/* own device, centre */}
        <div className="dp-radar-self">
          <span className="dp-radar-self-badge" aria-hidden="true">
            <DriftpadLogo size={34} />
            <span
              className={`dp-status-dot dp-radar-self-dot ${listening ? "dp-status-dot--on" : "dp-status-dot--busy"}`}
            />
          </span>
          <span className="dp-radar-self-name">{ownName}</span>
          <span className="dp-radar-self-platform">
            {ownName === t("home.thisComputer")
              ? ownPlatform
              : `${t("home.thisComputer")}${ownPlatform ? ` · ${ownPlatform}` : ""}`}
          </span>
        </div>

        {/* online peer tiles: illustration + name + status dot only */}
        {onlinePeers.map((peer) => {
          const placement = placementFor(peer.key);
          if (!placement) return null;
          const connecting = connectingPeerKey === peer.key;
          const label = statusLabel(peer, connecting);
          return (
            <div
              key={peer.key}
              className={`dp-radar-tile${peer.status === "connected" ? " dp-radar-tile--connected" : ""}${connecting ? " dp-radar-tile--connecting" : ""}`}
              style={{ left: `${placement.xPercent}%`, top: `${placement.yPercent}%` }}
              role="img"
              aria-label={`${peer.name}. ${label}.`}
              title={`${peer.name} — ${label}`}
            >
              <span className="dp-tile-art" aria-hidden="true">
                <DeviceIllustration
                  tone={avatarToneFor(peer.key)}
                  size={46}
                  variant={deviceVariantFor(peer.name, peer.key)}
                />
                <span
                  className={`dp-status-dot dp-tile-dot ${dotClass(peer.status, connecting)}`}
                />
              </span>
              <span className="dp-tile-name">{peer.name}</span>
            </div>
          );
        })}

        {onlinePeers.length === 0 && (
          <p className="dp-radar-empty" aria-live="polite">
            {discoveryEnabled ? t("home.radarSearching") : t("home.radarDiscoveryOff")}
          </p>
        )}
      </div>
    </section>
  );
}
