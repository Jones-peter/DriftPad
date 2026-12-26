import { useMemo } from "react";
import { DriftpadLogo } from "../DriftpadLogo";
import { t } from "../../i18n";
import { DeviceIllustration, deviceVariantFor } from "../ui/Illustrations";
import {
  avatarToneFor,
  isRadarReadyPeer,
  isRadarVisiblePeer,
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
  /** All known peers; the radar shows every online one, whatever its mode. */
  peers: RadarPeer[];
  /** Keys of peers currently connecting (parallel connects allowed). */
  connectingPeerKeys: ReadonlySet<string>;
  /**
   * True only at the controlled-systems cap: online tiles stay
   * visible but cannot start another connection. Controlling other
   * systems otherwise never blocks adding another client.
   */
  connectBlocked: boolean;
  /** A connectable tile was tapped; the caller confirms before connecting. */
  onSelectPeer: (peer: RadarPeer) => void;
}

/**
 * Radar: gentle pulse rings (no sweep wedge, no rotation), this
 * computer in the centre, and a small tile for every online system —
 * whatever Discover mode it advertises. Connectable tiles are tappable
 * (tap to confirm, then connect); connected, reconnecting,
 * busy-elsewhere, revoked and update-required systems show as disabled
 * tiles carrying their status. Only offline systems stay off the
 * radar, in the side device list.
 */
export function NearbyRadar({
  ownName,
  ownPlatform,
  listening,
  discoveryEnabled,
  peers,
  connectingPeerKeys,
  connectBlocked,
  onSelectPeer,
}: NearbyRadarProps) {
  const visiblePeers = useMemo(() => peers.filter(isRadarVisiblePeer), [peers]);

  const tilePlacements = useMemo(
    () => placeRadarTiles(visiblePeers.map((peer) => peer.key)),
    [visiblePeers],
  );
  const ringPlacements = useMemo(
    () => (tilePlacements ? null : placeRadarPeers(visiblePeers.map((peer) => peer.key))),
    [visiblePeers, tilePlacements],
  );
  const placementFor = (key: string) =>
    tilePlacements?.get(key) ?? ringPlacements?.get(key);

  return (
    <section className="dp-radar" aria-label={t("home.radarTitle")}>
      <div
        className={`dp-radar-stage dp-radar-stage--count-${Math.min(visiblePeers.length, 7)}`}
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

        {/* online peer tiles: connectable ones tap to confirm, then connect */}
        {visiblePeers.map((peer) => {
          const placement = placementFor(peer.key);
          if (!placement) return null;
          const connecting = connectingPeerKeys.has(peer.key);
          const ready = isRadarReadyPeer(peer);
          const label = connecting
            ? t("home.radarConnecting")
            : peer.status === "connected"
              ? t("home.radarConnected")
              : peer.status === "reconnecting"
                ? t("home.radarReconnecting")
                : peer.busy
                  ? t("home.busy")
                  : peer.status === "revoked"
                    ? t("home.radarRevoked")
                    : peer.supportsConsentPairing === false
                      ? t("home.radarUpdateRequired")
                      : connectBlocked
                        ? t("home.atMax")
                        : t("home.radarOnline");
          // Only this tile's own in-flight connect disables it;
          // adding another client in parallel stays possible.
          const tileDisabled = !ready || connectBlocked || connecting;
          return (
            <button
              key={peer.key}
              type="button"
              className={`dp-radar-tile${connecting ? " dp-radar-tile--connecting" : ""}${peer.status === "connected" ? " dp-radar-tile--connected" : ""}`}
              style={{ left: `${placement.xPercent}%`, top: `${placement.yPercent}%` }}
              disabled={tileDisabled}
              onClick={() => onSelectPeer(peer)}
              aria-label={
                ready && !connectBlocked
                  ? `${t("home.confirmConnectTo")} ${peer.name}. ${label}.`
                  : `${peer.name}. ${label}.`
              }
              title={
                ready && connectBlocked
                  ? t("home.maxClients")
                  : ready
                    ? `${t("home.confirmConnectTo")} ${peer.name} — ${label}`
                    : `${peer.name} — ${label}`
              }
            >
              <span className="dp-tile-art" aria-hidden="true">
                <DeviceIllustration
                  tone={avatarToneFor(peer.key)}
                  size={46}
                  variant={deviceVariantFor(peer.name, peer.key)}
                />
                <span
                  className={`dp-status-dot dp-tile-dot ${connecting || peer.busy || peer.status === "reconnecting" ? "dp-status-dot--busy" : "dp-status-dot--on"}`}
                />
              </span>
              <span className="dp-tile-name">{peer.name}</span>
              {(!ready || connecting || connectBlocked) && (
                <span className="dp-tile-status-line">{label}</span>
              )}
            </button>
          );
        })}

        {visiblePeers.length === 0 && (
          <p className="dp-radar-empty" aria-live="polite">
            {discoveryEnabled ? t("home.radarSearching") : t("home.radarDiscoveryOff")}
          </p>
        )}
      </div>
    </section>
  );
}
