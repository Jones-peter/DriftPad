import {
  peerIdHexToConnectionNumber,
  type DiscoveredLanPeer,
  type LivePeerMetric,
  type TrustedPeer,
} from "../../daemonClient";

/**
 * Pure model + placement logic for the nearby-devices radar.
 *
 * Data comes only from the real daemon surfaces already wired in App.tsx:
 * LAN discovery (`list_discovered_lan_peers`), the trusted-peer list from
 * `get_ui_snapshot`, and live session metrics (`list_live_peer_metrics`).
 * Nothing here invents devices; merging just deduplicates the same computer
 * seen through more than one of those surfaces.
 */

export type RadarPeerStatus =
  | "connected"
  | "reconnecting"
  | "online-paired"
  | "online"
  | "paired-offline"
  | "revoked";

export interface RadarPeer {
  /** Stable identity for placement/selection: connection digits when known. */
  key: string;
  name: string;
  /** Formatted "XXX XXX XXX", or "" when it cannot be derived. */
  connectionNumber: string;
  connectionDigits: string;
  lanAddress?: string;
  /** Only shown when discovery actually advertises it; never guessed. */
  platform?: string;
  /** Trusted/live peer id, required for disconnect. */
  peerIdHex?: string;
  status: RadarPeerStatus;
  rttMs?: number;
  screenNumber?: number;
  /** False for old clients that cannot do consent pairing (must upgrade). */
  supportsConsentPairing?: boolean;
  /**
   * Advertised Discover mode from the beacon ("connect" /
   * "get-connected"); undefined when discovery does not report it
   * (old clients, mDNS-only sightings).
   */
  discoverMode?: string;
  /**
   * Advertised busy state: the peer cannot accept a controller
   * (already controlled by another system, or controlling others
   * itself). Still online (shown on the radar), but not
   * connectable until that session ends.
   */
  busy?: boolean;
  /** Seen by LAN discovery right now (beacon/mDNS), whatever its status. */
  discovered?: boolean;
}

/** Online = reachable right now: discovered on the LAN, or in a live session. */
export function isOnlineRadarPeer(peer: RadarPeer): boolean {
  return (
    peer.status === "connected" ||
    peer.status === "reconnecting" ||
    peer.status === "online" ||
    peer.status === "online-paired" ||
    // Revoked is a trust state, not a presence state: a revoked system
    // discovery can see right now is still online.
    (peer.status === "revoked" && peer.discovered === true)
  );
}

/**
 * Shown on the radar = any online (discoverable) system, whatever mode
 * it advertises. A peer in "Connect to systems" mode is just as online
 * as one in "Get connected" mode, so Discover mode never hides a tile;
 * connected, reconnecting, busy-elsewhere, revoked-but-seen and
 * update-required systems stay visible too, as disabled tiles carrying
 * their status. Only offline systems (trusted but not discovered, not
 * in a live session) stay off the radar, in the side list.
 */
export function isRadarVisiblePeer(peer: RadarPeer): boolean {
  return isOnlineRadarPeer(peer);
}

/**
 * Ready to pair = a radar tile that can actually start a connection:
 * online, able to approve a consent pairing, dialable by number, and
 * not busy in a session with another computer. The peer's advertised
 * Discover mode does not matter — approval on the other side is what
 * gates the connection, and a system in Connect mode can still be
 * asked (it approves or declines like any other request).
 */
export function isRadarReadyPeer(peer: RadarPeer): boolean {
  return (
    (peer.status === "online" || peer.status === "online-paired") &&
    peer.supportsConsentPairing !== false &&
    peer.connectionNumber.length > 0 &&
    peer.busy !== true
  );
}

const STATUS_RANK: Record<RadarPeerStatus, number> = {
  connected: 0,
  reconnecting: 1,
  "online-paired": 2,
  online: 3,
  "paired-offline": 4,
  revoked: 5,
};

export function buildRadarPeers(input: {
  discovered: DiscoveredLanPeer[];
  trusted: TrustedPeer[];
  metrics: LivePeerMetric[];
}): RadarPeer[] {
  const byDigits = new Map<string, RadarPeer>();
  const byPeerId = new Map<string, RadarPeer>();

  for (const peer of input.discovered) {
    const entry: RadarPeer = {
      key: peer.connection_digits,
      name: peer.display_name,
      connectionNumber: peer.connection_number,
      connectionDigits: peer.connection_digits,
      lanAddress: peer.lan_address,
      platform: peer.platform,
      status: "online",
      supportsConsentPairing: peer.supports_consent_pairing,
      discoverMode: peer.discover_mode ?? undefined,
      busy: peer.busy === true,
      discovered: true,
    };
    byDigits.set(entry.connectionDigits, entry);
  }

  for (const peer of input.trusted) {
    const connectionNumber = peerIdHexToConnectionNumber(peer.peer_id_hex);
    const digits = connectionNumber.replace(/\D/g, "");
    const existing = digits ? byDigits.get(digits) : undefined;
    if (existing) {
      existing.peerIdHex = peer.peer_id_hex;
      existing.status = peer.revoked ? "revoked" : "online-paired";
      byPeerId.set(peer.peer_id_hex, existing);
    } else {
      const entry: RadarPeer = {
        key: digits || peer.peer_id_hex,
        name: peer.display_name,
        connectionNumber,
        connectionDigits: digits,
        peerIdHex: peer.peer_id_hex,
        status: peer.revoked ? "revoked" : "paired-offline",
      };
      if (digits) byDigits.set(digits, entry);
      byPeerId.set(peer.peer_id_hex, entry);
    }
  }

  for (const metric of input.metrics) {
    // Chat-only channel: peer stays "online-paired", not control-connected.
    if ((metric.direction ?? "").trim().toLowerCase() === "office") continue;
    let entry = byPeerId.get(metric.peer_id_hex);
    if (!entry) {
      // A live session whose trusted record has not reached the snapshot yet
      // (e.g. inbound connection). Show it by screen number rather than
      // hiding a real connected computer.
      const connectionNumber = peerIdHexToConnectionNumber(metric.peer_id_hex);
      const digits = connectionNumber.replace(/\D/g, "");
      entry = (digits ? byDigits.get(digits) : undefined) ?? {
        key: digits || metric.peer_id_hex,
        name: `Screen ${metric.screen_number}`,
        connectionNumber,
        connectionDigits: digits,
        status: "paired-offline",
      };
      entry.peerIdHex = metric.peer_id_hex;
      if (digits) byDigits.set(digits, entry);
      byPeerId.set(metric.peer_id_hex, entry);
    }
    // Duplicate metrics for one session: a stale reconnecting report
    // must not flip a connected tile back to reconnecting.
    if (entry.status === "connected" && !metric.connected) continue;
    entry.rttMs = metric.rtt_ms;
    entry.screenNumber = metric.screen_number;
    entry.status = metric.connected ? "connected" : "reconnecting";
    // In a session with us, not busy elsewhere.
    entry.busy = false;
  }

  const peers = new Set<RadarPeer>([...byDigits.values(), ...byPeerId.values()]);
  return [...peers].sort(
    (a, b) =>
      STATUS_RANK[a.status] - STATUS_RANK[b.status] ||
      a.name.localeCompare(b.name) ||
      a.key.localeCompare(b.key),
  );
}

/** FNV-1a 32-bit: small, stable across runs and platforms. */
export function hashString(value: string): number {
  let hash = 0x811c9dc5;
  for (let i = 0; i < value.length; i++) {
    hash ^= value.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193);
  }
  return hash >>> 0;
}

/** Up-to-two-letter monogram from a device name ("Studio Laptop" -> "SL"). */
export function monogramFor(name: string): string {
  const words = name
    .replace(/['’]s\b/gi, "")
    .split(/[^A-Za-z0-9]+/)
    .map((word) => word.trim())
    .filter(Boolean);
  if (words.length === 0) return "?";
  if (words.length === 1) return (words[0] ?? "?").slice(0, 2).toUpperCase();
  return `${words[0]?.[0] ?? ""}${words[1]?.[0] ?? ""}`.toUpperCase();
}

/** Number of solid avatar tones defined in tokens.css (.dp-radar-avatar--N). */
export const AVATAR_TONE_COUNT = 6;

export function avatarToneFor(key: string): number {
  return hashString(key) % AVATAR_TONE_COUNT;
}

export interface RadarPlacement {
  /** Centre of the peer node, as % of the square radar stage. */
  xPercent: number;
  yPercent: number;
  angleDeg: number;
  /** Distance from centre, as a fraction of the stage size. */
  radius: number;
}

const RADII = [0.325, 0.425] as const;

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function candidatePoint(angleDeg: number, radius: number): { x: number; y: number } {
  const rad = ((angleDeg - 90) * Math.PI) / 180;
  // Clamp so the avatar + name label stay inside the stage at the edges.
  return {
    x: clamp(0.5 + radius * Math.cos(rad), 0.115, 0.885),
    y: clamp(0.5 + radius * Math.sin(rad), 0.105, 0.895),
  };
}

/**
 * Deterministic placement: each peer's preferred angle/ring come from a hash
 * of its stable key, then a greedy pass nudges the angle (and finally the
 * ring) until the node clears its already-placed neighbours. The same set
 * of peers always lands in the same spots, so the 1.5s discovery poll does
 * not make avatars jump around.
 */
export function placeRadarPeers(keys: string[]): Map<string, RadarPlacement> {
  const ordered = [...new Set(keys)].sort();
  const placements = new Map<string, RadarPlacement>();
  const placed: Array<{ x: number; y: number }> = [];
  const count = ordered.length;
  const minSeparation = count <= 6 ? 0.235 : count <= 10 ? 0.205 : count <= 16 ? 0.175 : 0.145;
  const stepDeg = Math.max(10, 360 / Math.max(count * 2, 12));

  for (const key of ordered) {
    const hash = hashString(key);
    const preferredAngle = hash % 360;
    const preferredRing = (hash >> 9) % RADII.length;

    let best: { angleDeg: number; radius: number; x: number; y: number; clearance: number } | null =
      null;

    outer: for (const ringOffset of [0, 1]) {
      const radius = RADII[(preferredRing + ringOffset) % RADII.length] ?? RADII[0];
      for (let step = 0; step <= 36; step++) {
        const offsets = step === 0 ? [0] : [step * stepDeg, -step * stepDeg];
        for (const offset of offsets) {
          const angleDeg = (preferredAngle + offset + 360) % 360;
          const point = candidatePoint(angleDeg, radius);
          const clearance =
            placed.length === 0
              ? Number.POSITIVE_INFINITY
              : Math.min(...placed.map((p) => Math.hypot(p.x - point.x, p.y - point.y)));
          if (!best || clearance > best.clearance) {
            best = { angleDeg, radius, x: point.x, y: point.y, clearance };
          }
          if (clearance >= minSeparation) break outer;
        }
      }
    }

    // `best` is always set: the candidate loops run at least once.
    const chosen = best as NonNullable<typeof best>;
    placed.push({ x: chosen.x, y: chosen.y });
    placements.set(key, {
      xPercent: chosen.x * 100,
      yPercent: chosen.y * 100,
      angleDeg: chosen.angleDeg,
      radius: chosen.radius,
    });
  }

  return placements;
}

export interface RadarTilePlacement {
  xPercent: number;
  yPercent: number;
}

/**
 * Tile slots: small device tiles sit around the radar corners
 * (plus top/bottom centre for 5-6 peers) so they never cover the own
 * device in the middle. Peers arrive pre-sorted by status, so the
 * connected/online devices claim the prominent corner slots first and
 * the layout is stable across discovery polls. Beyond six peers the
 * caller falls back to the ring placement.
 */
const TILE_SLOTS: Record<number, RadarTilePlacement[]> = {
  1: [{ xPercent: 74, yPercent: 32 }],
  2: [
    { xPercent: 23, yPercent: 29 },
    { xPercent: 77, yPercent: 72 },
  ],
  3: [
    { xPercent: 23, yPercent: 28 },
    { xPercent: 77, yPercent: 28 },
    { xPercent: 50, yPercent: 79 },
  ],
  4: [
    { xPercent: 22, yPercent: 27 },
    { xPercent: 78, yPercent: 27 },
    { xPercent: 22, yPercent: 74 },
    { xPercent: 78, yPercent: 74 },
  ],
  5: [
    { xPercent: 21, yPercent: 26 },
    { xPercent: 79, yPercent: 26 },
    { xPercent: 21, yPercent: 72 },
    { xPercent: 79, yPercent: 72 },
    { xPercent: 50, yPercent: 83 },
  ],
  6: [
    { xPercent: 21, yPercent: 27 },
    { xPercent: 79, yPercent: 27 },
    { xPercent: 21, yPercent: 73 },
    { xPercent: 79, yPercent: 73 },
    { xPercent: 50, yPercent: 17 },
    { xPercent: 50, yPercent: 84 },
  ],
};

/** Slot per peer key, or null when there are too many peers for tiles. */
export function placeRadarTiles(keys: string[]): Map<string, RadarTilePlacement> | null {
  const slots = TILE_SLOTS[keys.length];
  if (!slots) return null;
  const placements = new Map<string, RadarTilePlacement>();
  keys.forEach((key, index) => {
    const slot = slots[index];
    if (slot) placements.set(key, slot);
  });
  return placements;
}
