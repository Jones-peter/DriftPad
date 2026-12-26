import { describe, expect, it } from "vitest";
import type { LivePeerMetric, TrustedPeer } from "./daemonClient";
import { deriveSessionRole } from "./sessionRole";

const homePc: TrustedPeer = {
  peer_id_hex: "a1b2c3d4e5f60718293a4b5c6d7e8f90",
  display_name: "Home PC",
  paired_at_unix_s: 0,
  revoked: false,
};

function metric(over: Partial<LivePeerMetric>): LivePeerMetric {
  return {
    peer_id_hex: homePc.peer_id_hex,
    screen_number: 2,
    connected: true,
    rtt_ms: 4,
    motion_coalesced: 0,
    enter_acked: true,
    injection_failures: 0,
    ...over,
  };
}

describe("deriveSessionRole", () => {
  it("is idle with no live peers", () => {
    expect(deriveSessionRole({ configRole: "server", peers: [homePc], metrics: [] }).kind).toBe(
      "idle",
    );
  });

  it("treats an outbound metric as controlling (current backend shape)", () => {
    const role = deriveSessionRole({
      configRole: "server",
      peers: [homePc],
      metrics: [metric({})],
    });
    expect(role.kind).toBe("controlling");
    expect(role.controlling[0]?.name).toBe("Home PC");
    expect(role.controlledBy).toHaveLength(0);
  });

  it("treats an inbound-direction metric as controlled by that peer", () => {
    const role = deriveSessionRole({
      configRole: "server",
      peers: [homePc],
      metrics: [metric({ direction: "inbound" })],
    });
    expect(role.kind).toBe("controlled");
    expect(role.controlledBy[0]?.name).toBe("Home PC");
  });

  it("falls back to config role client when no direction is reported", () => {
    const role = deriveSessionRole({
      configRole: "client",
      peers: [homePc],
      metrics: [metric({})],
    });
    expect(role.kind).toBe("controlled");
    expect(role.controlledBy[0]?.name).toBe("Home PC");
  });

  it("prefers an explicit display_name and reports both directions", () => {
    const other = "11223344556677889900aabbccddeeff";
    const role = deriveSessionRole({
      configRole: "server",
      peers: [homePc],
      metrics: [
        metric({ direction: "inbound", display_name: "Studio Laptop" }),
        metric({ peer_id_hex: other, direction: "outbound", screen_number: 3 }),
      ],
    });
    expect(role.kind).toBe("both");
    expect(role.controlledBy[0]?.name).toBe("Studio Laptop");
    expect(role.controlling[0]?.name).toBe("Screen 3");
  });

  it("lists every controlled client in multi-client mode", () => {
    const role = deriveSessionRole({
      configRole: "server",
      peers: [homePc],
      metrics: [
        metric({ direction: "outbound", display_name: "System B", screen_number: 2 }),
        metric({
          peer_id_hex: "b".repeat(32),
          direction: "outbound",
          display_name: "System C",
          screen_number: 3,
        }),
        metric({
          peer_id_hex: "c".repeat(32),
          direction: "outbound",
          display_name: "System D",
          screen_number: 4,
          connected: false,
        }),
      ],
    });
    expect(role.kind).toBe("controlling");
    expect(role.controlling.map((peer) => peer.name)).toEqual([
      "System B",
      "System C",
      "System D",
    ]);
    expect(role.controlledBy).toHaveLength(0);
  });

  it("dedupes duplicate metrics and sorts clients by screen number", () => {
    const role = deriveSessionRole({
      configRole: "server",
      peers: [homePc],
      metrics: [
        metric({
          peer_id_hex: "b".repeat(32),
          direction: "outbound",
          display_name: "System C",
          screen_number: 3,
          connected: false,
        }),
        metric({ direction: "outbound", display_name: "System B", screen_number: 2 }),
        // Duplicate of System C, now connected: one row, connected wins.
        metric({
          peer_id_hex: "b".repeat(32),
          direction: "outbound",
          display_name: "System C",
          screen_number: 3,
          connected: true,
        }),
      ],
    });
    expect(role.controlling.map((peer) => peer.name)).toEqual(["System B", "System C"]);
    expect(role.controlling[1]?.connected).toBe(true);
  });

  it("keeps reconnecting peers in their role bucket", () => {
    const role = deriveSessionRole({
      configRole: "client",
      peers: [homePc],
      metrics: [metric({ connected: false })],
    });
    expect(role.controlledBy[0]?.connected).toBe(false);
  });
});
