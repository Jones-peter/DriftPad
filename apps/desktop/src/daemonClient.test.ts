import { describe, expect, it } from "vitest";
import {
  isSessionRequest,
  isShareAccessAllowed,
  joinRelPath,
  normalizeBrowseResult,
  parseUpdateChannel,
  resolveFileAccessByDefault,
  type PendingPairingRequest,
  type SharedItemInfo,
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

describe("normalizeBrowseResult", () => {
  it("accepts snake_case serde fields", () => {
    expect(
      normalizeBrowseResult({
        entries: [
          { name: "trips", is_dir: true, size_bytes: 0 },
          { name: "a.jpg", is_dir: false, size_bytes: 123 },
        ],
        truncated: true,
      }),
    ).toEqual({
      entries: [
        { name: "trips", is_dir: true, size_bytes: 0 },
        { name: "a.jpg", is_dir: false, size_bytes: 123 },
      ],
      truncated: true,
    });
  });

  it("accepts camelCase fields and defaults", () => {
    expect(
      normalizeBrowseResult({
        entries: [{ name: "b.txt", isDir: false, sizeBytes: 7 }, { name: "sub", isDir: true }],
      }),
    ).toEqual({
      entries: [
        { name: "b.txt", is_dir: false, size_bytes: 7 },
        { name: "sub", is_dir: true, size_bytes: 0 },
      ],
      truncated: false,
    });
  });

  it("drops malformed entries and survives garbage replies", () => {
    expect(normalizeBrowseResult(null)).toEqual({ entries: [], truncated: false });
    expect(normalizeBrowseResult("nope")).toEqual({ entries: [], truncated: false });
    expect(
      normalizeBrowseResult({ entries: [null, {}, { name: "" }, { name: "ok", size_bytes: "x" }] }),
    ).toEqual({ entries: [{ name: "ok", is_dir: false, size_bytes: 0 }], truncated: false });
  });
});

describe("joinRelPath", () => {
  it("joins from root and nested levels", () => {
    expect(joinRelPath("", "trips")).toBe("trips");
    expect(joinRelPath("trips", "2026")).toBe("trips/2026");
  });
});

describe("resolveFileAccessByDefault", () => {
  it("backend setting wins, then local mirror, then checked", () => {
    expect(resolveFileAccessByDefault(true, "false")).toBe(true);
    expect(resolveFileAccessByDefault(false, "true")).toBe(false);
    expect(resolveFileAccessByDefault(undefined, "false")).toBe(false);
    expect(resolveFileAccessByDefault(undefined, "true")).toBe(true);
    expect(resolveFileAccessByDefault(undefined, null)).toBe(true);
    expect(resolveFileAccessByDefault(undefined, "junk")).toBe(true);
  });
});

describe("isShareAccessAllowed", () => {
  const item: SharedItemInfo = {
    id: "i1",
    name: "docs",
    size_bytes: 0,
    is_dir: true,
    file_count: 1,
  };
  it("defaults to allowed with no access info", () => {
    expect(isShareAccessAllowed(item, "aa")).toBe(true);
    expect(isShareAccessAllowed({ ...item, allowed_peer_ids: [] }, "aa")).toBe(true);
  });
  it("honours denied list, allow-list and access entries", () => {
    expect(isShareAccessAllowed({ ...item, denied_peer_ids: ["aa"] }, "aa")).toBe(false);
    expect(isShareAccessAllowed({ ...item, allowed_peer_ids: ["bb"] }, "aa")).toBe(false);
    expect(isShareAccessAllowed({ ...item, allowed_peer_ids: ["bb"] }, "bb")).toBe(true);
    expect(
      isShareAccessAllowed(
        { ...item, access: [{ peer_id_hex: "aa", allowed: false }] },
        "aa",
      ),
    ).toBe(false);
    expect(
      isShareAccessAllowed({ ...item, access: [{ peerIdHex: "aa", allowed: true }] }, "aa"),
    ).toBe(true);
  });
});
