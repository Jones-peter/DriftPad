export interface DeskMonitorEntry {
  key: string;
  peer_id_hex: string;
  machine_name: string;
  monitor_id: number;
  phys_width: number;
  phys_height: number;
  scale_percent: number;
  desk_x_dip: number;
  desk_y_dip: number;
  is_local: boolean;
  online: boolean;
}

export interface SharedSeam {
  id: string;
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  orientation: "vertical" | "horizontal";
}

export type SettingCategory =
  | "general"
  | "switching"
  | "clipboard"
  | "network"
  | "security"
  | "updates"
  | "diagnostics";

export interface SettingCatalogItem {
  id: string;
  category: SettingCategory;
  title: string;
  description: string;
}

export function computeDipDimensions(
  physWidth: number,
  physHeight: number,
  scalePercent: number,
): { widthDip: number; heightDip: number } {
  const safeScale = Math.max(25, Math.min(1000, scalePercent || 100));
  return {
    widthDip: Math.max(1, Math.round((physWidth * 100) / safeScale)),
    heightDip: Math.max(1, Math.round((physHeight * 100) / safeScale)),
  };
}

function rectsOverlap(
  ax: number,
  ay: number,
  aw: number,
  ah: number,
  bx: number,
  by: number,
  bw: number,
  bh: number,
): boolean {
  return ax < bx + bw && ax + aw > bx && ay < by + bh && ay + ah > by;
}

export function snapMonitorPosition(
  movingKey: string,
  candidateX: number,
  candidateY: number,
  monitors: DeskMonitorEntry[],
  snapThresholdDip = 64,
): { xDip: number; yDip: number; snappedEdge: boolean } {
  const moving = monitors.find((m) => m.key === movingKey);
  if (!moving) {
    return { xDip: Math.round(candidateX), yDip: Math.round(candidateY), snappedEdge: false };
  }
  const { widthDip: mw, heightDip: mh } = computeDipDimensions(
    moving.phys_width,
    moving.phys_height,
    moving.scale_percent,
  );

  let bestX = Math.round(candidateX);
  let bestY = Math.round(candidateY);
  let snapped = false;

  for (const other of monitors) {
    if (other.key === movingKey) continue;
    const { widthDip: ow, heightDip: oh } = computeDipDimensions(
      other.phys_width,
      other.phys_height,
      other.scale_percent,
    );
    const ox = other.desk_x_dip;
    const oy = other.desk_y_dip;

    // Snap left edge of moving to right edge of other
    if (Math.abs(bestX - (ox + ow)) <= snapThresholdDip) {
      bestX = ox + ow;
      snapped = true;
    } else if (Math.abs(bestX + mw - ox) <= snapThresholdDip) {
      bestX = ox - mw;
      snapped = true;
    } else if (Math.abs(bestX - ox) <= snapThresholdDip / 2) {
      bestX = ox;
      snapped = true;
    }

    // Snap top/bottom edges
    if (Math.abs(bestY - (oy + oh)) <= snapThresholdDip) {
      bestY = oy + oh;
      snapped = true;
    } else if (Math.abs(bestY + mh - oy) <= snapThresholdDip) {
      bestY = oy - mh;
      snapped = true;
    } else if (Math.abs(bestY - oy) <= snapThresholdDip / 2) {
      bestY = oy;
      snapped = true;
    }

    // Prevent overlap by pushing moving monitor cleanly to the nearest non-overlapping edge
    if (rectsOverlap(bestX, bestY, mw, mh, ox, oy, ow, oh)) {
      const pushRight = ox + ow - bestX;
      const pushLeft = bestX + mw - ox;
      const pushDown = oy + oh - bestY;
      const pushUp = bestY + mh - oy;
      const minPush = Math.min(pushRight, pushLeft, pushDown, pushUp);
      if (minPush === pushRight) bestX = ox + ow;
      else if (minPush === pushLeft) bestX = ox - mw;
      else if (minPush === pushDown) bestY = oy + oh;
      else bestY = oy - mh;
      snapped = true;
    }
  }

  return { xDip: bestX, yDip: bestY, snappedEdge: snapped };
}

export function findSharedSeams(monitors: DeskMonitorEntry[], toleranceDip = 8): SharedSeam[] {
  const seams: SharedSeam[] = [];
  for (let i = 0; i < monitors.length; i++) {
    const a = monitors[i];
    if (!a) continue;
    const ad = computeDipDimensions(a.phys_width, a.phys_height, a.scale_percent);
    for (let j = i + 1; j < monitors.length; j++) {
      const b = monitors[j];
      if (!b) continue;
      const bd = computeDipDimensions(b.phys_width, b.phys_height, b.scale_percent);

      // Vertical touching seam
      const rightTouchesLeft = Math.abs(a.desk_x_dip + ad.widthDip - b.desk_x_dip) <= toleranceDip;
      const leftTouchesRight = Math.abs(b.desk_x_dip + bd.widthDip - a.desk_x_dip) <= toleranceDip;
      if (rightTouchesLeft || leftTouchesRight) {
        const y1 = Math.max(a.desk_y_dip, b.desk_y_dip);
        const y2 = Math.min(a.desk_y_dip + ad.heightDip, b.desk_y_dip + bd.heightDip);
        if (y2 - y1 > 16) {
          const x = rightTouchesLeft ? a.desk_x_dip + ad.widthDip : a.desk_x_dip;
          seams.push({ id: `${a.key}<->${b.key}:v`, x1: x, y1, x2: x, y2, orientation: "vertical" });
        }
      }

      // Horizontal touching seam
      const bottomTouchesTop = Math.abs(a.desk_y_dip + ad.heightDip - b.desk_y_dip) <= toleranceDip;
      const topTouchesBottom = Math.abs(b.desk_y_dip + bd.heightDip - a.desk_y_dip) <= toleranceDip;
      if (bottomTouchesTop || topTouchesBottom) {
        const x1 = Math.max(a.desk_x_dip, b.desk_x_dip);
        const x2 = Math.min(a.desk_x_dip + ad.widthDip, b.desk_x_dip + bd.widthDip);
        if (x2 - x1 > 16) {
          const y = bottomTouchesTop ? a.desk_y_dip + ad.heightDip : a.desk_y_dip;
          seams.push({
            id: `${a.key}<->${b.key}:h`,
            x1,
            y1: y,
            x2,
            y2: y,
            orientation: "horizontal",
          });
        }
      }
    }
  }
  return seams;
}

export function filterSettingsCatalog(
  query: string,
  items: SettingCatalogItem[],
): SettingCatalogItem[] {
  const normalized = query.trim().toLowerCase();
  if (!normalized) return items;
  return items.filter(
    (item) =>
      item.title.toLowerCase().includes(normalized) ||
      item.description.toLowerCase().includes(normalized) ||
      item.category.toLowerCase().includes(normalized),
  );
}

export function isSettingLocked(settingId: string, lockedSettings: string[]): boolean {
  return lockedSettings.includes(settingId);
}

export type DeskHorizontal = "left" | "right" | "aligned";
export type DeskVertical = "above" | "below" | "aligned";

export interface DeskRelativePosition {
  horizontal: DeskHorizontal;
  vertical: DeskVertical;
  /** e.g. "Right of this computer", "Above-left of this computer". */
  label: string;
  /** Direction arrow(s) pointing from this computer toward the peer. */
  arrow: string;
}

const REL_TOLERANCE_DIP = 8;

/**
 * Where a peer monitor sits relative to this computer's monitors (their
 * union bounding box), in plain words for the Arrange Desk page. A peer whose
 * right edge touches our left edge is "left", and so on; overlapping
 * ranges on an axis count as aligned on that axis.
 */
export function relativePosition(
  monitor: DeskMonitorEntry,
  monitors: DeskMonitorEntry[],
): DeskRelativePosition {
  const locals = monitors.filter((m) => m.is_local);
  if (monitor.is_local || locals.length === 0) {
    return { horizontal: "aligned", vertical: "aligned", label: "This computer", arrow: "" };
  }
  const localLeft = Math.min(...locals.map((m) => m.desk_x_dip));
  const localTop = Math.min(...locals.map((m) => m.desk_y_dip));
  const localRight = Math.max(
    ...locals.map(
      (m) => m.desk_x_dip + computeDipDimensions(m.phys_width, m.phys_height, m.scale_percent).widthDip,
    ),
  );
  const localBottom = Math.max(
    ...locals.map(
      (m) =>
        m.desk_y_dip + computeDipDimensions(m.phys_width, m.phys_height, m.scale_percent).heightDip,
    ),
  );
  const { widthDip, heightDip } = computeDipDimensions(
    monitor.phys_width,
    monitor.phys_height,
    monitor.scale_percent,
  );
  const right = monitor.desk_x_dip + widthDip;
  const bottom = monitor.desk_y_dip + heightDip;

  const horizontal: DeskHorizontal =
    right <= localLeft + REL_TOLERANCE_DIP
      ? "left"
      : monitor.desk_x_dip >= localRight - REL_TOLERANCE_DIP
        ? "right"
        : "aligned";
  const vertical: DeskVertical =
    bottom <= localTop + REL_TOLERANCE_DIP
      ? "above"
      : monitor.desk_y_dip >= localBottom - REL_TOLERANCE_DIP
        ? "below"
        : "aligned";

  const cap = (word: string) => word[0]?.toUpperCase() + word.slice(1);
  let label: string;
  if (horizontal === "aligned" && vertical === "aligned") {
    label = "Overlapping this computer";
  } else if (vertical === "aligned") {
    label = `${cap(horizontal)} of this computer`;
  } else if (horizontal === "aligned") {
    label = `${cap(vertical)} this computer`;
  } else {
    label = `${cap(vertical)}-${horizontal} of this computer`;
  }
  const arrow =
    (vertical === "above" ? "↑" : vertical === "below" ? "↓" : "") +
    (horizontal === "left" ? "←" : horizontal === "right" ? "→" : "");
  return { horizontal, vertical, label, arrow };
}

export interface DeskCanvasFit {
  /** CSS pixels per desk DIP. */
  scale: number;
  offsetX: number;
  offsetY: number;
}

/**
 * Fits every monitor inside the stage, centred, whatever side of this
 * computer a peer sits on. (The old fixed origin clipped peers arranged
 * to the left/above — negative desk coordinates landed off-canvas.)
 */
export function fitDeskCanvas(
  monitors: DeskMonitorEntry[],
  stageWidthPx: number,
  stageHeightPx: number,
  paddingPx = 28,
): DeskCanvasFit {
  if (monitors.length === 0 || stageWidthPx <= 0 || stageHeightPx <= 0) {
    return { scale: 0.14, offsetX: paddingPx, offsetY: paddingPx };
  }
  const minX = Math.min(...monitors.map((m) => m.desk_x_dip));
  const minY = Math.min(...monitors.map((m) => m.desk_y_dip));
  const maxX = Math.max(
    ...monitors.map(
      (m) => m.desk_x_dip + computeDipDimensions(m.phys_width, m.phys_height, m.scale_percent).widthDip,
    ),
  );
  const maxY = Math.max(
    ...monitors.map(
      (m) =>
        m.desk_y_dip + computeDipDimensions(m.phys_width, m.phys_height, m.scale_percent).heightDip,
    ),
  );
  const boundsW = Math.max(1, maxX - minX);
  const boundsH = Math.max(1, maxY - minY);
  const scale = Math.min(
    (stageWidthPx - paddingPx * 2) / boundsW,
    (stageHeightPx - paddingPx * 2) / boundsH,
    0.2,
  );
  return {
    scale,
    offsetX: (stageWidthPx - boundsW * scale) / 2 - minX * scale,
    offsetY: (stageHeightPx - boundsH * scale) / 2 - minY * scale,
  };
}

/**
 * Merges a freshly polled desk layout with the one on screen: the
 * backend decides which monitors exist (new peer monitors appear,
 * removed ones vanish, sizes/names/online refresh), but positions the
 * user arranged here win. Without this, the 1.5s snapshot poll — and
 * the backend re-registering a reconnected peer on the right — would
 * silently undo the user's arrangement.
 *
 * Exception: `backendPositionsWin` when the backend layout stamp
 * changed since the snapshot on screen — a layout synced live from
 * the connected computer (or our own just-saved edit) must replace
 * the positions here, or the peer's arrangement would never appear.
 * The caller suppresses that while the user is mid-drag locally.
 */
export function mergeDeskMonitors(
  current: DeskMonitorEntry[],
  loaded: DeskMonitorEntry[],
  backendPositionsWin = false,
): DeskMonitorEntry[] {
  if (backendPositionsWin) return loaded;
  const currentByKey = new Map(current.map((m) => [m.key, m]));
  return loaded.map((m) => {
    const existing = currentByKey.get(m.key);
    return existing
      ? { ...m, desk_x_dip: existing.desk_x_dip, desk_y_dip: existing.desk_y_dip }
      : m;
  });
}

/**
 * Monitors shown on the Arrange Desk page: this computer's displays plus the
 * displays of the computer that is connected right now. Persisted
 * entries for previously connected computers stay in the saved
 * arrangement (so their position is remembered on reconnect) but are
 * neither shown nor active while disconnected.
 */
export function visibleDeskMonitors(
  monitors: DeskMonitorEntry[],
  connectedPeerIds: readonly string[],
): DeskMonitorEntry[] {
  const connected = new Set(connectedPeerIds);
  return monitors.filter((m) => m.is_local || connected.has(m.peer_id_hex));
}
