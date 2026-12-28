import { describe, expect, it } from "vitest";
import { filterPaletteActions, type PaletteAction } from "./CommandPalette";

const noop = () => {};
const actions: PaletteAction[] = [
  { id: "home", title: "Go to Home", keywords: "radar devices", run: noop },
  { id: "desk", title: "Go to Arrange Desk", keywords: "monitors layout", run: noop },
  { id: "qr", title: "Share files by QR", keywords: "phone wifi link", run: noop },
  { id: "connect-home", title: "Connect to Home PC", hint: "482 194 703", run: noop },
  {
    id: "connect-busy",
    title: "Connect to Priya's MacBook",
    hint: "Busy",
    disabled: true,
    run: noop,
  },
  { id: "copy", title: "Copy connection number", keywords: "482 194 703", run: noop },
];

const ids = (query: string) => filterPaletteActions(actions, query).map((r) => r.action.id);

describe("filterPaletteActions", () => {
  it("keeps caller order for an empty query", () => {
    expect(ids("")).toEqual(actions.map((a) => a.id));
    expect(ids("   ")).toEqual(actions.map((a) => a.id));
  });

  it("matches subsequences and ranks title hits first", () => {
    expect(ids("qr")[0]).toBe("qr");
    expect(ids("arrange")[0]).toBe("desk");
    expect(ids("gth")).toContain("home");
  });

  it("requires every term to match, in any order", () => {
    expect(ids("qr share")).toEqual(["qr"]);
    expect(ids("home connect")).toEqual(["connect-home"]);
    expect(ids("qr desk")).toEqual([]);
  });

  it("searches hints and keywords", () => {
    expect(ids("wifi")).toEqual(["qr"]);
    expect(ids("busy")).toEqual(["connect-busy"]);
    expect(ids("482")).toContain("copy");
  });

  it("returns nothing when a term matches nowhere", () => {
    expect(ids("zzzz")).toEqual([]);
  });

  it("highlights matched title characters", () => {
    const [first] = filterPaletteActions(actions, "qr");
    expect(first?.action.id).toBe("qr");
    // "Share files by QR": Q at 15, R at 16.
    expect([...(first?.highlight ?? [])].sort((a, b) => a - b)).toEqual([15, 16]);
  });
});
