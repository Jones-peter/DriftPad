import { describe, expect, it } from "vitest";
import { parseDiscoverMode, resolveEffectiveMode } from "./discoverMode";

describe("parseDiscoverMode", () => {
  it("defaults to connect for missing or unknown values", () => {
    expect(parseDiscoverMode(null)).toBe("connect");
    expect(parseDiscoverMode(undefined)).toBe("connect");
    expect(parseDiscoverMode("bogus")).toBe("connect");
    expect(parseDiscoverMode("get-connected")).toBe("get-connected");
    expect(parseDiscoverMode("connect")).toBe("connect");
  });
});

describe("resolveEffectiveMode", () => {
  it("uses the stored mode while idle", () => {
    expect(
      resolveEffectiveMode({ stored: "get-connected", controlled: false, controlling: false }),
    ).toBe("get-connected");
    expect(
      resolveEffectiveMode({ stored: "connect", controlled: false, controlling: false }),
    ).toBe("connect");
  });

  it("forces the client view while controlled, whatever was stored", () => {
    expect(
      resolveEffectiveMode({ stored: "connect", controlled: true, controlling: false }),
    ).toBe("get-connected");
  });

  it("forces the connect view while controlling (one-to-one)", () => {
    expect(
      resolveEffectiveMode({ stored: "get-connected", controlled: false, controlling: true }),
    ).toBe("connect");
  });
});
