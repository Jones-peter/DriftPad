import { describe, expect, it } from "vitest";
import { compareSemver, peerIdHexToConnectionNumber } from "./daemonClient";
import {
  computeDipDimensions,
  filterSettingsCatalog,
  findSharedSeams,
  snapMonitorPosition,
  type DeskMonitorEntry,
  type SettingCatalogItem,
} from "./deskLayout";
import { allMessageKeys, t } from "./i18n";

describe("desktop i18n catalog", () => {
  it("contains non-empty strings for every registered key", () => {
    const keys = allMessageKeys();
    expect(keys.length).toBeGreaterThan(25);
    for (const key of keys) {
      expect(t(key).trim().length).toBeGreaterThan(0);
    }
  });
});

describe("desk layout snapping and seam detection", () => {
  const monitors: DeskMonitorEntry[] = [
    {
      key: "local:1",
      peer_id_hex: "local",
      machine_name: "Primary",
      monitor_id: 1,
      phys_width: 1920,
      phys_height: 1080,
      scale_percent: 100,
      desk_x_dip: 0,
      desk_y_dip: 0,
      is_local: true,
      online: true,
    },
    {
      key: "peer:10",
      peer_id_hex: "peer",
      machine_name: "Retina 4K",
      monitor_id: 10,
      phys_width: 3840,
      phys_height: 2160,
      scale_percent: 200,
      desk_x_dip: 1920,
      desk_y_dip: 0,
      is_local: false,
      online: true,
    },
  ];

  it("converts mixed-DPI physical pixels into logical DIPs", () => {
    expect(computeDipDimensions(3840, 2160, 200)).toEqual({ widthDip: 1920, heightDip: 1080 });
    expect(computeDipDimensions(1920, 1080, 100)).toEqual({ widthDip: 1920, heightDip: 1080 });
  });

  it("snaps a nearby monitor cleanly to the right seam without overlapping", () => {
    const snapped = snapMonitorPosition("peer:10", 1900, 12, monitors, 64);
    expect(snapped.xDip).toBe(1920);
    expect(snapped.yDip).toBe(0);
    expect(snapped.snappedEdge).toBe(true);
  });

  it("detects shared vertical seam between adjacent screens", () => {
    const seams = findSharedSeams(monitors);
    expect(seams).toHaveLength(1);
    expect(seams[0]?.orientation).toBe("vertical");
    expect(seams[0]?.x1).toBe(1920);
  });
});

describe("searchable settings catalog", () => {
  const sample: SettingCatalogItem[] = [
    {
      id: "clipboard_direction",
      category: "clipboard",
      title: "Clipboard sync direction",
      description: "Bidirectional or one-way text and image sync",
    },
    {
      id: "panic_hotkey",
      category: "security",
      title: "Local panic hotkey",
      description: "Return control locally immediately",
    },
  ];

  it("filters by category, title, and description case-insensitively", () => {
    expect(filterSettingsCatalog("clipboard", sample)).toHaveLength(1);
    expect(filterSettingsCatalog("PANIC", sample)).toHaveLength(1);
    expect(filterSettingsCatalog("nonexistent", sample)).toHaveLength(0);
  });
});

describe("peer connection number derivation", () => {
  it("derives a formatted 9-digit connection number from peer_id_hex", () => {
    const conn = peerIdHexToConnectionNumber("c9da42623cb811223344556677889900");
    expect(conn).toMatch(/^\d{3} \d{3} \d{3}$/);
    expect(peerIdHexToConnectionNumber("invalid")).toBe("");
  });

  it("compares semver release tags accurately", () => {
    expect(compareSemver("v1.0.1", "1.0.0")).toBe(1);
    expect(compareSemver("v1.0.0", "1.0.0")).toBe(0);
    expect(compareSemver("v0.9.9", "1.0.0")).toBe(-1);
  });
});
