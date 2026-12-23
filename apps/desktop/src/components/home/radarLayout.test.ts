import { describe, expect, it } from "vitest";
import { peerIdHexToConnectionNumber } from "../../daemonClient";
import { buildRadarPeers, isOnlineRadarPeer, isRadarReadyPeer, isRadarVisiblePeer, monogramFor, placeRadarPeers, placeRadarTiles } from "./radarLayout";

const TRUSTED_HEX = "a1b2c3d4e5f60718293a4b5c6d7e8f90";

function discoveredFor(name: string, hex = TRUSTED_HEX) {
  const connectionNumber = peerIdHexToConnectionNumber(hex);
  return {
    connection_number: connectionNumber,
    connection_digits: connectionNumber.replace(/\D/g, ""),
    display_name: name,
    lan_address: "192.168.1.24:24800",
    supports_consent_pairing: true,
  };
}

describe("buildRadarPeers", () => {
  it("shows a discovered-only device as online and tappable by number", () => {
    const peers = buildRadarPeers({
      discovered: [
        {
          connection_number: "731 905 442",
          connection_digits: "731905442",
          display_name: "Studio Laptop",
          lan_address: "192.168.1.42:24800",
          supports_consent_pairing: true,
        },
      ],
      trusted: [],
      metrics: [],
    });
    expect(peers).toHaveLength(1);
    expect(peers[0]?.status).toBe("online");
    expect(peers[0]?.peerIdHex).toBeUndefined();
  });

  it("merges discovered + trusted + live views of one computer into one peer", () => {
    const peers = buildRadarPeers({
      discovered: [discoveredFor("Home PC")],
      trusted: [
        { peer_id_hex: TRUSTED_HEX, display_name: "Home PC (old name)", paired_at_unix_s: 1, revoked: false },
      ],
      metrics: [
        {
          peer_id_hex: TRUSTED_HEX,
          screen_number: 2,
          connected: true,
          rtt_ms: 4,
          motion_coalesced: 0,
          enter_acked: true,
          injection_failures: 0,
        },
      ],
    });
    expect(peers).toHaveLength(1);
    expect(peers[0]?.status).toBe("connected");
    expect(peers[0]?.name).toBe("Home PC");
    expect(peers[0]?.peerIdHex).toBe(TRUSTED_HEX);
    expect(peers[0]?.rttMs).toBe(4);
  });

  it("marks trusted-but-undiscovered peers offline and revoked peers revoked", () => {
    const peers = buildRadarPeers({
      discovered: [],
      trusted: [
        { peer_id_hex: TRUSTED_HEX, display_name: "Home PC", paired_at_unix_s: 1, revoked: false },
        {
          peer_id_hex: "11223344556677889900aabbccddeeff",
          display_name: "Old Laptop",
          paired_at_unix_s: 1,
          revoked: true,
        },
      ],
      metrics: [],
    });
    expect(peers.map((p) => p.status)).toEqual(["paired-offline", "revoked"]);
  });

  it("surfaces a live session missing from the trusted list instead of hiding it", () => {
    const peers = buildRadarPeers({
      discovered: [],
      trusted: [],
      metrics: [
        {
          peer_id_hex: TRUSTED_HEX,
          screen_number: 3,
          connected: false,
          rtt_ms: 0,
          motion_coalesced: 0,
          enter_acked: false,
          injection_failures: 0,
        },
      ],
    });
    expect(peers).toHaveLength(1);
    expect(peers[0]?.name).toBe("Screen 3");
    expect(peers[0]?.status).toBe("reconnecting");
    expect(peers[0]?.peerIdHex).toBe(TRUSTED_HEX);
  });

  it("returns nothing when no real data exists (no invented devices)", () => {
    expect(buildRadarPeers({ discovered: [], trusted: [], metrics: [] })).toEqual([]);
  });
});

describe("placeRadarPeers", () => {
  const keys = ["731905442", "208664917", "555123890", "901234567", "123456789", "987654321"];

  it("is deterministic for the same peer set regardless of input order", () => {
    const a = placeRadarPeers(keys);
    const b = placeRadarPeers([...keys].reverse());
    for (const key of keys) expect(b.get(key)).toEqual(a.get(key));
  });

  it("keeps nodes inside the stage and clear of the centre device", () => {
    for (const placement of placeRadarPeers(keys).values()) {
      expect(placement.xPercent).toBeGreaterThanOrEqual(11);
      expect(placement.xPercent).toBeLessThanOrEqual(89);
      expect(placement.yPercent).toBeGreaterThanOrEqual(10);
      expect(placement.yPercent).toBeLessThanOrEqual(90);
      const distFromCentre = Math.hypot(placement.xPercent - 50, placement.yPercent - 50) / 100;
      expect(distFromCentre).toBeGreaterThan(0.24);
    }
  });

  it("separates neighbouring nodes so labels do not overlap", () => {
    const placements = [...placeRadarPeers(keys).values()];
    for (let i = 0; i < placements.length; i++) {
      for (let j = i + 1; j < placements.length; j++) {
        const a = placements[i] as (typeof placements)[number];
        const b = placements[j] as (typeof placements)[number];
        const dist = Math.hypot(a.xPercent - b.xPercent, a.yPercent - b.yPercent) / 100;
        expect(dist).toBeGreaterThanOrEqual(0.2);
      }
    }
  });
});

describe("monogramFor", () => {
  it("builds initials from device names", () => {
    expect(monogramFor("Studio Laptop")).toBe("SL");
    expect(monogramFor("Priya's MacBook")).toBe("PM");
    expect(monogramFor("DESKTOP-7F3K")).toBe("D7");
    expect(monogramFor("")).toBe("?");
  });
});

describe("placeRadarTiles", () => {
  it("puts up to six peers in corner slots clear of the centre device", () => {
    const keys = ["a", "b", "c", "d", "e"];
    const placements = placeRadarTiles(keys);
    expect(placements?.size).toBe(5);
    for (const placement of placements?.values() ?? []) {
      const dist = Math.hypot(placement.xPercent - 50, placement.yPercent - 50);
      expect(dist).toBeGreaterThan(24);
    }
    // First (highest-status) peer claims the top-left corner.
    expect(placements?.get("a")).toEqual({ xPercent: 21, yPercent: 26 });
  });

  it("returns null beyond six peers so the caller uses compact ring tiles", () => {
    expect(placeRadarTiles(["1", "2", "3", "4", "5", "6", "7"])).toBeNull();
    expect(placeRadarTiles([])).toBeNull();
  });
});

describe("isOnlineRadarPeer", () => {
  it("keeps only reachable peers on the radar", () => {
    const base = { key: "k", name: "PC", connectionNumber: "", connectionDigits: "" };
    expect(isOnlineRadarPeer({ ...base, status: "online" })).toBe(true);
    expect(isOnlineRadarPeer({ ...base, status: "online-paired" })).toBe(true);
    expect(isOnlineRadarPeer({ ...base, status: "connected" })).toBe(true);
    expect(isOnlineRadarPeer({ ...base, status: "reconnecting" })).toBe(true);
    expect(isOnlineRadarPeer({ ...base, status: "paired-offline" })).toBe(false);
    expect(isOnlineRadarPeer({ ...base, status: "revoked" })).toBe(false);
    // Revoked is a trust state: seen by discovery right now = online.
    expect(isOnlineRadarPeer({ ...base, status: "revoked", discovered: true })).toBe(true);
  });
});

describe("isRadarVisiblePeer / isRadarReadyPeer", () => {
  const ready = {
    key: "731905442",
    name: "Studio Laptop",
    connectionNumber: "731 905 442",
    connectionDigits: "731905442",
    status: "online" as const,
    supportsConsentPairing: true,
  };

  it("shows every online system on the radar, whatever mode it advertises", () => {
    expect(isRadarVisiblePeer(ready)).toBe(true);
    expect(isRadarVisiblePeer({ ...ready, discoverMode: "connect" })).toBe(true);
    expect(isRadarVisiblePeer({ ...ready, discoverMode: "get-connected" })).toBe(true);
    expect(isRadarVisiblePeer({ ...ready, discoverMode: undefined })).toBe(true);
    // Connected / reconnecting / busy / revoked-seen / update-required
    // are online too: visible as disabled tiles, not hidden.
    expect(isRadarVisiblePeer({ ...ready, status: "connected" })).toBe(true);
    expect(isRadarVisiblePeer({ ...ready, status: "reconnecting" })).toBe(true);
    expect(isRadarVisiblePeer({ ...ready, busy: true })).toBe(true);
    expect(isRadarVisiblePeer({ ...ready, status: "revoked", discovered: true })).toBe(true);
    expect(isRadarVisiblePeer({ ...ready, supportsConsentPairing: false })).toBe(true);
    // Only offline systems stay off the radar.
    expect(isRadarVisiblePeer({ ...ready, status: "paired-offline" })).toBe(false);
    expect(isRadarVisiblePeer({ ...ready, status: "revoked" })).toBe(false);
  });

  it("makes an online system connectable regardless of its Discover mode", () => {
    expect(isRadarReadyPeer(ready)).toBe(true);
    expect(isRadarReadyPeer({ ...ready, status: "online-paired" })).toBe(true);
    expect(isRadarReadyPeer({ ...ready, discoverMode: "connect" })).toBe(true);
    expect(isRadarReadyPeer({ ...ready, discoverMode: "get-connected" })).toBe(true);
    expect(isRadarReadyPeer({ ...ready, discoverMode: undefined })).toBe(true);
  });

  it("keeps offline, connected, busy, revoked and update-required not connectable", () => {
    expect(isRadarReadyPeer({ ...ready, status: "paired-offline" })).toBe(false);
    expect(isRadarReadyPeer({ ...ready, status: "connected" })).toBe(false);
    expect(isRadarReadyPeer({ ...ready, status: "reconnecting" })).toBe(false);
    expect(isRadarReadyPeer({ ...ready, busy: true })).toBe(false);
    expect(isRadarReadyPeer({ ...ready, status: "revoked", discovered: true })).toBe(false);
    expect(isRadarReadyPeer({ ...ready, supportsConsentPairing: false })).toBe(false);
    expect(isRadarReadyPeer({ ...ready, connectionNumber: "" })).toBe(false);
  });

  it("carries advertised mode and busy through buildRadarPeers", () => {
    const peers = buildRadarPeers({
      discovered: [
        { ...discoveredFor("Connect-Mode PC"), discover_mode: "connect" },
        {
          connection_number: "208 664 917",
          connection_digits: "208664917",
          display_name: "Busy PC",
          lan_address: "192.168.1.57:24800",
          supports_consent_pairing: true,
          discover_mode: "get-connected",
          busy: true,
        },
      ],
      trusted: [],
      metrics: [],
    });
    const connectMode = peers.find((p) => p.name === "Connect-Mode PC");
    const busy = peers.find((p) => p.name === "Busy PC");
    expect(connectMode?.discoverMode).toBe("connect");
    expect(connectMode?.discovered).toBe(true);
    expect(connectMode && isRadarVisiblePeer(connectMode)).toBe(true);
    expect(connectMode && isRadarReadyPeer(connectMode)).toBe(true);
    expect(busy?.busy).toBe(true);
    expect(busy && isRadarVisiblePeer(busy)).toBe(true);
    expect(busy && isRadarReadyPeer(busy)).toBe(false);
  });

  it("marks a discovered revoked peer online and a live peer not busy-elsewhere", () => {
    const peers = buildRadarPeers({
      discovered: [{ ...discoveredFor("Revoked PC"), busy: true }],
      trusted: [
        { peer_id_hex: TRUSTED_HEX, display_name: "Revoked PC", paired_at_unix_s: 1, revoked: true },
      ],
      metrics: [],
    });
    expect(peers[0]?.status).toBe("revoked");
    expect(peers[0] && isOnlineRadarPeer(peers[0])).toBe(true);
    expect(peers[0] && isRadarVisiblePeer(peers[0])).toBe(true);

    const live = buildRadarPeers({
      discovered: [{ ...discoveredFor("Home PC"), busy: true }],
      trusted: [
        { peer_id_hex: TRUSTED_HEX, display_name: "Home PC", paired_at_unix_s: 1, revoked: false },
      ],
      metrics: [
        {
          peer_id_hex: TRUSTED_HEX,
          screen_number: 2,
          connected: true,
          rtt_ms: 4,
          motion_coalesced: 0,
          enter_acked: true,
          injection_failures: 0,
        },
      ],
    });
    expect(live[0]?.status).toBe("connected");
    expect(live[0]?.busy).toBe(false);
    expect(live[0] && isRadarVisiblePeer(live[0])).toBe(true);
  });
});
