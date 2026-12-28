import { describe, expect, it } from "vitest";
import {
  DEFAULT_APP_SETTINGS,
  estimateSpeedBps,
  isSessionRequest,
  isShareAccessAllowed,
  joinRelPath,
  normalizeBrowseResult,
  normalizeQrPendingRequest,
  normalizeQrShareInfo,
  normalizeSharedPreview,
  polledJsonEqual,
  parseUpdateChannel,
  resolveFileAccessByDefault,
  sharedPreviewKind,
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
    expect(isShareAccessAllowed({ ...item, allowed_peer_ids: null }, "aa")).toBe(true);
  });
  it("treats an explicit empty allow-list as nobody", () => {
    expect(isShareAccessAllowed({ ...item, allowed_peer_ids: [] }, "aa")).toBe(false);
  });
  it("treats restricted items as closed to unlisted systems", () => {
    const restricted = {
      ...item,
      access_restricted: true,
      access: [{ peer_id_hex: "bb", peer_name: "B", allowed: true }],
    };
    expect(isShareAccessAllowed(restricted, "bb")).toBe(true);
    expect(isShareAccessAllowed(restricted, "aa")).toBe(false);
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

describe("sharedPreviewKind", () => {
  it("classifies image and text extensions case-insensitively", () => {
    expect(sharedPreviewKind("photo.JPG")).toBe("image");
    expect(sharedPreviewKind("notes.md")).toBe("text");
    expect(sharedPreviewKind("setup.exe")).toBeNull();
    expect(sharedPreviewKind("noext")).toBeNull();
  });
});

describe("normalizeSharedPreview", () => {
  it("accepts text and image shapes", () => {
    expect(normalizeSharedPreview({ text: "hi", truncated: true })).toEqual({
      kind: "text",
      text: "hi",
      truncated: true,
    });
    expect(
      normalizeSharedPreview({ mime_type: "image/png", base64: "AAAA" }),
    ).toEqual({ kind: "image", dataUrl: "data:image/png;base64,AAAA", truncated: false });
    expect(normalizeSharedPreview({ dataUrl: "data:image/jpeg;base64,BB" })?.kind).toBe(
      "image",
    );
  });
  it("rejects non-image data URLs and garbage", () => {
    expect(normalizeSharedPreview({ data_url: "data:text/html;base64,PHNjcmlwdD4=" })).toBeNull();
    expect(normalizeSharedPreview(null)).toBeNull();
    expect(normalizeSharedPreview({})).toBeNull();
  });
});

describe("estimateSpeedBps", () => {
  it("needs two samples and smooths", () => {
    expect(estimateSpeedBps(undefined, 100, 1000)).toBeUndefined();
    expect(estimateSpeedBps({ bytesDone: 0, atMs: 0 }, 1000, 1000)).toBe(1000);
    expect(
      estimateSpeedBps({ bytesDone: 1000, atMs: 1000, speedBps: 1000 }, 3000, 2000),
    ).toBeCloseTo(1300);
  });
  it("resets on restart and ignores tiny intervals", () => {
    expect(
      estimateSpeedBps({ bytesDone: 5000, atMs: 1000, speedBps: 900 }, 10, 2000),
    ).toBeUndefined();
    expect(
      estimateSpeedBps({ bytesDone: 0, atMs: 1000, speedBps: 900 }, 100, 1010),
    ).toBe(900);
  });
});

describe("polledJsonEqual", () => {
  it("treats structurally identical poll replies as unchanged", () => {
    expect(polledJsonEqual(null, null)).toBe(true);
    expect(polledJsonEqual([], [])).toBe(true);
    expect(
      polledJsonEqual(
        { peers: [{ peer_id_hex: "ab", connected: true }], quic_listening: true },
        { peers: [{ peer_id_hex: "ab", connected: true }], quic_listening: true },
      ),
    ).toBe(true);
  });

  it("detects any displayed-field change", () => {
    expect(polledJsonEqual([{ rtt_ms: 3 }], [{ rtt_ms: 4 }])).toBe(false);
    expect(polledJsonEqual(null, { id: 1 })).toBe(false);
    expect(polledJsonEqual({ a: 1 }, { a: 1, b: 2 })).toBe(false);
  });
});

describe("QR file-share contract", () => {
  it("defaults QR sharing on with approval and uploads, PIN optional", () => {
    expect(DEFAULT_APP_SETTINGS.qr_share_enabled).toBe(true);
    expect(DEFAULT_APP_SETTINGS.qr_share_expiry_minutes).toBe(10);
    expect(DEFAULT_APP_SETTINGS.qr_share_pin_required).toBe(false);
    expect(DEFAULT_APP_SETTINGS.qr_share_approval_required).toBe(true);
    expect(DEFAULT_APP_SETTINGS.qr_share_upload_enabled).toBe(true);
  });

  it("normalizes a live share with sessions (snake_case)", () => {
    const info = normalizeQrShareInfo({
      url: "http://192.168.1.10:24801/s/token",
      pin: "482913",
      expires_at_unix_s: 123,
      file_count: 2,
      total_bytes: 10,
      allow_upload: true,
      require_approval: true,
      received_files: ["photo.jpg"],
      sessions: [
        {
          id: "s1",
          device: "Pixel 8",
          browser: "Chrome",
          ip: "192.168.1.57",
          approved_at_unix_s: 100,
        },
        { device: "no id" },
      ],
    });
    expect(info?.pin).toBe("482913");
    expect(info?.require_approval).toBe(true);
    expect(info?.allow_upload).toBe(true);
    expect(info?.received_files).toEqual(["photo.jpg"]);
    expect(info?.sessions).toHaveLength(1);
    expect(info?.sessions[0]?.approved_at_unix_s).toBe(100);
  });

  it("accepts camelCase and older approval/session spellings", () => {
    const info = normalizeQrShareInfo({
      url: "http://x/s/t",
      approvalRequired: true,
      allowUpload: true,
      sessions: [{ id: 1, connectedAtUnixS: 42 }],
    });
    expect(info?.require_approval).toBe(true);
    expect(info?.sessions[0]?.approved_at_unix_s).toBe(42);
  });

  it("a bare reply reads as a plain file share with safe defaults", () => {
    const info = normalizeQrShareInfo({ url: "http://x/s/t" });
    expect(info?.pin).toBeNull();
    expect(info?.require_approval).toBe(false);
    expect(info?.allow_upload).toBe(false);
    expect(info?.received_files).toEqual([]);
    expect(info?.sessions).toEqual([]);
  });

  it("normalizes a pending request (camelCase)", () => {
    const req = normalizeQrPendingRequest({
      id: 7,
      device: "iPhone",
      browser: "Safari",
      ip: "192.168.1.42",
      requestedAtUnixS: 99,
      fileCount: 3,
    });
    expect(req?.device).toBe("iPhone");
    expect(req?.requested_at_unix_s).toBe(99);
    expect(req?.file_count).toBe(3);
  });
});
