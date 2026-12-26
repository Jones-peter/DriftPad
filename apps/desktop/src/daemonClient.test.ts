import { describe, expect, it } from "vitest";
import {
  isSessionRequest,
  parseUpdateChannel,
  type PendingPairingRequest,
} from "./daemonClient";

const base: PendingPairingRequest = {
  id: 1,
  peer_name: "Studio Laptop",
  fingerprint_hex: "ab".repeat(32),
  remote_address: "192.168.1.42:24800",
  confirmation_code: "418207",
  expires_at_unix_s: 0,
};

describe("isSessionRequest", () => {
  it("is true only for already-paired session requests (no code comparison)", () => {
    expect(isSessionRequest({ ...base, kind: "session" })).toBe(true);
    expect(isSessionRequest({ ...base, kind: "pairing" })).toBe(false);
    // Old backends omit kind: treat as a new pairing request.
    expect(isSessionRequest(base)).toBe(false);
    expect(isSessionRequest({ ...base, kind: "bogus" })).toBe(false);
  });
});

describe("parseUpdateChannel", () => {
  it("defaults to stable and only accepts beta explicitly", () => {
    expect(parseUpdateChannel(undefined)).toBe("stable");
    expect(parseUpdateChannel(null)).toBe("stable");
    expect(parseUpdateChannel("stable")).toBe("stable");
    expect(parseUpdateChannel("nightly")).toBe("stable");
    expect(parseUpdateChannel("beta")).toBe("beta");
  });
});
