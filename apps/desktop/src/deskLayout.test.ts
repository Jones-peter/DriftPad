import { describe, expect, it } from "vitest";
import {
  fitDeskCanvas,
  mergeDeskMonitors,
  relativePosition,
  visibleDeskMonitors,
  type DeskMonitorEntry,
} from "./deskLayout";

function mon(over: Partial<DeskMonitorEntry>): DeskMonitorEntry {
  return {
    key: "local:1",
    peer_id_hex: "local",
    machine_name: "This computer",
    monitor_id: 1,
    phys_width: 1920,
    phys_height: 1080,
    scale_percent: 100,
    desk_x_dip: 0,
    desk_y_dip: 0,
    is_local: true,
    online: true,
    ...over,
  };
}

const local = mon({});
const peerAt = (x: number, y: number) =>
  mon({
    key: "peer:10",
    peer_id_hex: "peer",
    machine_name: "Studio Laptop",
    monitor_id: 10,
    desk_x_dip: x,
    desk_y_dip: y,
    is_local: false,
  });

describe("relativePosition", () => {
  it("labels each side of this computer", () => {
    expect(relativePosition(peerAt(1920, 0), [local]).label).toBe("Right of this computer");
    expect(relativePosition(peerAt(-1920, 0), [local]).label).toBe("Left of this computer");
    expect(relativePosition(peerAt(0, -1080), [local]).label).toBe("Above this computer");
    expect(relativePosition(peerAt(0, 1080), [local]).label).toBe("Below this computer");
  });

  it("labels diagonals and overlap", () => {
    const diag = relativePosition(peerAt(1920, -1080), [local]);
    expect(diag.label).toBe("Above-right of this computer");
    expect(diag.arrow).toBe("↑→");
    expect(relativePosition(peerAt(100, 100), [local]).label).toBe(
      "Overlapping this computer",
    );
  });

  it("uses the union of local monitors", () => {
    const secondLocal = mon({ key: "local:2", monitor_id: 2, desk_x_dip: 1920 });
    // Peer right of the second local display is still just "right".
    expect(relativePosition(peerAt(3840, 0), [local, secondLocal]).horizontal).toBe("right");
    // Peer between the two locals overlaps the union horizontally.
    expect(relativePosition(peerAt(1920, -1080), [local, secondLocal]).label).toBe(
      "Above this computer",
    );
  });
});

describe("fitDeskCanvas", () => {
  it("keeps a peer arranged to the left inside the stage", () => {
    const monitors = [local, peerAt(-1920, 0)];
    const fit = fitDeskCanvas(monitors, 1100, 560);
    const peerLeftPx = fit.offsetX + -1920 * fit.scale;
    const localRightPx = fit.offsetX + 1920 * fit.scale;
    expect(peerLeftPx).toBeGreaterThanOrEqual(0);
    expect(localRightPx).toBeLessThanOrEqual(1100);
  });

  it("keeps a peer above inside the stage and caps the scale", () => {
    const fit = fitDeskCanvas([local, peerAt(0, -1080)], 1600, 900);
    expect(fit.offsetY + -1080 * fit.scale).toBeGreaterThanOrEqual(0);
    expect(fit.scale).toBeLessThanOrEqual(0.2);
  });
});

describe("mergeDeskMonitors", () => {
  it("preserves arranged positions while adopting backend membership", () => {
    const current = [local, peerAt(-1920, 0)]; // user put the peer on the left
    const loaded = [
      mon({ online: true }),
      // Backend re-registered the peer on the right after reconnect.
      peerAt(1920, 0),
      mon({ key: "peer2:1", peer_id_hex: "peer2", machine_name: "New", is_local: false, desk_x_dip: 3840 }),
    ];
    const merged = mergeDeskMonitors(current, loaded);
    expect(merged.find((m) => m.key === "peer:10")?.desk_x_dip).toBe(-1920);
    expect(merged.find((m) => m.key === "peer2:1")?.desk_x_dip).toBe(3840);
    expect(merged).toHaveLength(3);
  });

  it("adopts backend positions when a synced layout arrived", () => {
    const current = [local, peerAt(1920, 0)]; // peer on the right here
    // Peer rearranged: on its page we are on its right, so the synced
    // layout puts the peer on our left. Stamp changed => backend wins.
    const loaded = [local, peerAt(-1920, 0)];
    const merged = mergeDeskMonitors(current, loaded, true);
    expect(merged.find((m) => m.key === "peer:10")?.desk_x_dip).toBe(-1920);
    // Without the stamp change the on-screen arrangement still wins.
    expect(
      mergeDeskMonitors(current, loaded).find((m) => m.key === "peer:10")?.desk_x_dip,
    ).toBe(1920);
  });

  it("drops monitors the backend no longer reports", () => {
    expect(mergeDeskMonitors([local, peerAt(1920, 0)], [local])).toHaveLength(1);
  });
});

describe("visibleDeskMonitors", () => {
  it("hides previously connected computers while disconnected, keeping them persisted", () => {
    const saved = [local, peerAt(1920, 0)];
    expect(visibleDeskMonitors(saved, [])).toEqual([local]);
    // The saved arrangement itself is untouched.
    expect(saved).toHaveLength(2);
  });

  it("shows this computer plus the currently connected computer only", () => {
    const other = mon({
      key: "other:10",
      peer_id_hex: "other",
      machine_name: "Old ThinkPad",
      monitor_id: 10,
      desk_x_dip: -1920,
      is_local: false,
    });
    const visible = visibleDeskMonitors([local, peerAt(1920, 0), other], ["peer"]);
    expect(visible.map((m) => m.key)).toEqual(["local:1", "peer:10"]);
  });
});
