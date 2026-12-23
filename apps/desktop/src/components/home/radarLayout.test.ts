import { describe, expect, it } from "vitest";
import { peerIdHexToConnectionNumber } from "../../daemonClient";
import { buildRadarPeers, isOnlineRadarPeer, isRadarReadyPeer, monogramFor, placeRadarPeers, placeRadarTiles } from "./radarLayout";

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
  });
});

describe("isRadarReadyPeer", () => {
  const ready = {
    key: "731905442",
    name: "Studio Laptop",
    connectionNumber: "731 905 442",
    connectionDigits: "731905442",
    status: "online" as const,
    supportsConsentPairing: true,
  };

  it("shows online and online-paired systems that can approve pairing", () => {
    expect(isRadarReadyPeer(ready)).toBe(true);
    expect(isRadarReadyPeer({ ...ready, status: "online-paired" })).toBe(true);
    // Unreported Discover mode (old client / mDNS) is not held against it.
    expect(isRadarReadyPeer({ ...ready, discoverMode: undefined })).toBe(true);
    expect(isRadarReadyPeer({ ...ready, discoverMode: "get-connected" })).toBe(true);
  });

  it("keeps offline, busy/connected, revoked and update-required off the radar", () => {
    expect(isRadarReadyPeer({ ...ready, status: "paired-offline" })).toBe(false);
    expect(isRadarReadyPeer({ ...ready, status: "connected" })).toBe(false);
    expect(isRadarReadyPeer({ ...ready, status: "reconnecting" })).toBe(false);
    expect(isRadarReadyPeer({ ...ready, status: "revoked" })).toBe(false);
    expect(isRadarReadyPeer({ ...ready, supportsConsentPairing: false })).toBe(false);
    expect(isRadarReadyPeer({ ...ready, connectionNumber: "" })).toBe(false);
  });

  it("keeps a system advertising Connect mode in the side list only", () => {
    expect(isRadarReadyPeer({ ...ready, discoverMode: "connect" })).toBe(false);
  });

  it("carries the advertised Discover mode through buildRadarPeers", () => {
    const peers = buildRadarPeers({
      discovered: [{ ...discoveredFor("Waiting PC"), discover_mode: "get-connected" }],
      trusted: [],
      metrics: [],
    });
    expect(peers[0]?.discoverMode).toBe("get-connected");
    expect(peers[0] && isRadarReadyPeer(peers[0])).toBe(true);
  });
});
