import { useMemo } from "react";
import { DriftpadLogo } from "../DriftpadLogo";
import { t } from "../../i18n";
import { DeviceIllustration, deviceVariantFor } from "../ui/Illustrations";
import {
  avatarToneFor,
  isOnlineRadarPeer,
  isRadarReadyPeer,
  placeRadarPeers,
  placeRadarTiles,
  type RadarPeer,
} from "./radarLayout";

interface NearbyRadarProps {
  ownName: string;
  /** Formatted own platform, e.g. "Windows". Empty when unknown. */
  ownPlatform: string;
  listening: boolean;
  discoveryEnabled: boolean;
  /** All known peers; the radar itself only ever shows ready ones. */
  peers: RadarPeer[];
  /** Key of the peer currently connecting, if any. */
  connectingPeerKey: string | null;
  /**
   * True while this computer already controls a system (one-to-one):
   * ready tiles stay visible but cannot start another connection.
   */
  connectBlocked: boolean;
  /** A ready tile was tapped; the caller confirms before connecting. */
  onSelectPeer: (peer: RadarPeer) => void;
}

/**
 * Round-5 radar: gentle pulse rings (no sweep wedge, no rotation),
 * this computer in the centre, and small tappable tiles for systems
 * that are online and ready to pair only. Offline, busy/connected,
 * revoked and update-required systems live in the side device list
 * with their status; its Connect buttons remain as before.
 */
export function NearbyRadar({
  ownName,
  ownPlatform,
  listening,
  discoveryEnabled,
  peers,
  connectingPeerKey,
  connectBlocked,
  onSelectPeer,
}: NearbyRadarProps) {
  const readyPeers = useMemo(() => peers.filter(isRadarReadyPeer), [peers]);
  const anyOnline = useMemo(() => peers.some(isOnlineRadarPeer), [peers]);

  const tilePlacements = useMemo(
    () => placeRadarTiles(readyPeers.map((peer) => peer.key)),
    [readyPeers],
  );
  const ringPlacements = useMemo(
    () => (tilePlacements ? null : placeRadarPeers(readyPeers.map((peer) => peer.key))),
    [readyPeers, tilePlacements],
  );
  const placementFor = (key: string) =>
    tilePlacements?.get(key) ?? ringPlacements?.get(key);

  return (
    <section className="dp-radar" aria-label={t("home.radarTitle")}>
      <div
        className={`dp-radar-stage dp-radar-stage--count-${Math.min(readyPeers.length, 7)}`}
      >
        {/* static rings plus a slow pulse — deliberately no sweep */}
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
        {listening && discoveryEnabled && (
          <span className="dp-radar-pulses" aria-hidden="true">
            <span className="dp-radar-pulse" />
            <span className="dp-radar-pulse dp-radar-pulse--2" />
            <span className="dp-radar-pulse dp-radar-pulse--3" />
          </span>
        )}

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

        {/* ready peer tiles: tap to confirm, then connect */}
        {readyPeers.map((peer) => {
          const placement = placementFor(peer.key);
          if (!placement) return null;
          const connecting = connectingPeerKey === peer.key;
          const label = connecting
            ? t("home.radarConnecting")
            : connectBlocked
              ? t("home.busy")
              : t("home.radarReady");
          return (
            <button
              key={peer.key}
              type="button"
              className={`dp-radar-tile${connecting ? " dp-radar-tile--connecting" : ""}`}
              style={{ left: `${placement.xPercent}%`, top: `${placement.yPercent}%` }}
              disabled={connectBlocked || connectingPeerKey !== null}
              onClick={() => onSelectPeer(peer)}
              aria-label={`${t("home.confirmConnectTo")} ${peer.name}. ${label}.`}
              title={
                connectBlocked
                  ? t("home.busyHint")
                  : `${t("home.confirmConnectTo")} ${peer.name} — ${label}`
              }
            >
              <span className="dp-tile-art" aria-hidden="true">
                <DeviceIllustration
                  tone={avatarToneFor(peer.key)}
                  size={46}
                  variant={deviceVariantFor(peer.name, peer.key)}
                />
                <span
                  className={`dp-status-dot dp-tile-dot ${connecting ? "dp-status-dot--busy" : "dp-status-dot--on"}`}
                />
              </span>
              <span className="dp-tile-name">{peer.name}</span>
            </button>
          );
        })}

        {readyPeers.length === 0 && (
          <p className="dp-radar-empty" aria-live="polite">
            {!discoveryEnabled
              ? t("home.radarDiscoveryOff")
              : anyOnline
                ? t("home.radarNoneReady")
                : t("home.radarSearching")}
          </p>
        )}
      </div>
    </section>
  );
}
