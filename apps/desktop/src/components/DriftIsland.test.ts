import { describe, expect, it } from "vitest";
import { deriveIslandState } from "./DriftIsland";

const metric = (name?: string) => ({
  peer_id_hex: "a1b2",
  screen_number: 2,
  connected: true,
  rtt_ms: 4,
  display_name: name,
  motion_coalesced: 0,
  enter_acked: true,
  injection_failures: 0,
});

describe("deriveIslandState", () => {
  it("approval beats transfer and connected", () => {
    const state = deriveIslandState({
      pending: {
        id: 1,
        peer_name: "Studio Laptop",
        fingerprint_hex: "",
        remote_address: "",
        confirmation_code: "1",
        expires_at_unix_s: 0,
      },
      transfer: {
        id: "t",
        file_name: "a.zip",
        target: "Home PC",
        bytes_done: 1,
        total_bytes: 2,
        status: "transferring",
      },
      metrics: [metric("Home PC")],
    });
    expect(state.kind).toBe("approval");
    expect(state.pose).toBe("approval");
  });

  it("transfer shows progress and finishes back to connected", () => {
    const active = deriveIslandState({
      pending: null,
      transfer: {
        id: "t",
        file_name: "a.zip",
        target: "Home PC",
        bytes_done: 72,
        total_bytes: 100,
        status: "transferring",
      },
      metrics: [metric("Home PC")],
    });
    expect(active.kind).toBe("transfer");
    expect(active.progress).toBe(72);
    const done = deriveIslandState({
      pending: null,
      transfer: {
        id: "t",
        file_name: "a.zip",
        target: "Home PC",
        bytes_done: 100,
        total_bytes: 100,
        status: "verified",
      },
      metrics: [metric("Home PC")],
    });
    expect(done.kind).toBe("connected");
    expect(done.title).toContain("Home PC");
  });

  it("chat-channel-only system is not shown as connected", () => {
    const state = deriveIslandState({
      pending: null, transfer: null,
      metrics: [{ ...metric("Home PC"), direction: "office" }],
    });
    expect(state.kind).toBe("idle");
  });

  it("idle when nothing is connected", () => {
    expect(
      deriveIslandState({ pending: null, transfer: null, metrics: [] }).kind,
    ).toBe("idle");
  });
});
