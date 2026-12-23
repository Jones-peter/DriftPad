import { useEffect, useMemo, useState, type KeyboardEvent, type PointerEvent } from "react";
import { ActionButton } from "../components/ui/ActionButton";
import { DeskIllustration } from "../components/ui/Illustrations";
import {
  computeDipDimensions,
  findSharedSeams,
  snapMonitorPosition,
  type DeskMonitorEntry,
} from "../deskLayout";
import { t } from "../i18n";

const CANVAS_SCALE = 0.14;
const CANVAS_ORIGIN_X = 96;
const CANVAS_ORIGIN_Y = 72;

interface DeskPageProps {
  monitors: DeskMonitorEntry[];
  onMonitorsChange: (next: DeskMonitorEntry[]) => void;
  onIdentify: () => void;
}

export function DeskPage({ monitors, onMonitorsChange, onIdentify }: DeskPageProps) {
  const [dragState, setDragState] = useState<{
    key: string;
    startClientX: number;
    startClientY: number;
    origX: number;
    origY: number;
  } | null>(null);
  const [previewCursor, setPreviewCursor] = useState(false);
  const [cursorPhase, setCursorPhase] = useState(0);

  useEffect(() => {
    if (!previewCursor) return;
    const id = window.setInterval(() => {
      setCursorPhase((prev) => (prev + 4) % 100);
    }, 60);
    return () => window.clearInterval(id);
  }, [previewCursor]);

  const seams = useMemo(() => findSharedSeams(monitors), [monitors]);
  const firstSeam = seams[0];

  const handleMonitorPointerDown = (mon: DeskMonitorEntry, e: PointerEvent<HTMLButtonElement>) => {
    e.currentTarget.setPointerCapture(e.pointerId);
    setDragState({
      key: mon.key,
      startClientX: e.clientX,
      startClientY: e.clientY,
      origX: mon.desk_x_dip,
      origY: mon.desk_y_dip,
    });
  };

  const handleMonitorPointerMove = (e: PointerEvent<HTMLButtonElement>) => {
    if (!dragState) return;
    const dxDip = (e.clientX - dragState.startClientX) / CANVAS_SCALE;
    const dyDip = (e.clientY - dragState.startClientY) / CANVAS_SCALE;
    const snapped = snapMonitorPosition(
      dragState.key,
      dragState.origX + dxDip,
      dragState.origY + dyDip,
      monitors,
    );
    onMonitorsChange(
      monitors.map((m) =>
        m.key === dragState.key
          ? { ...m, desk_x_dip: snapped.xDip, desk_y_dip: snapped.yDip }
          : m,
      ),
    );
  };

  const handleMonitorKeyDown = (mon: DeskMonitorEntry, e: KeyboardEvent<HTMLButtonElement>) => {
    const step = e.shiftKey ? 96 : 24;
    let dx = 0;
    let dy = 0;
    if (e.key === "ArrowLeft") dx = -step;
    else if (e.key === "ArrowRight") dx = step;
    else if (e.key === "ArrowUp") dy = -step;
    else if (e.key === "ArrowDown") dy = step;
    else return;

    e.preventDefault();
    const snapped = snapMonitorPosition(
      mon.key,
      mon.desk_x_dip + dx,
      mon.desk_y_dip + dy,
      monitors,
    );
    onMonitorsChange(
      monitors.map((m) =>
        m.key === mon.key ? { ...m, desk_x_dip: snapped.xDip, desk_y_dip: snapped.yDip } : m,
      ),
    );
  };

  return (
    <main className="dp-desk-wrap">
      <section
        className="dp-desk-stage"
        aria-label={t("desk.ariaLabel")}
        onPointerUp={() => setDragState(null)}
      >
        {monitors.map((mon, idx) => {
          const { widthDip, heightDip } = computeDipDimensions(
            mon.phys_width,
            mon.phys_height,
            mon.scale_percent,
          );
          return (
            <button
              key={mon.key}
              type="button"
              className="dp-monitor"
              data-local={mon.is_local}
              style={{
                left: `${CANVAS_ORIGIN_X + mon.desk_x_dip * CANVAS_SCALE}px`,
                top: `${CANVAS_ORIGIN_Y + mon.desk_y_dip * CANVAS_SCALE}px`,
                width: `${Math.max(128, widthDip * CANVAS_SCALE)}px`,
                height: `${Math.max(82, heightDip * CANVAS_SCALE)}px`,
              }}
              onPointerDown={(e) => handleMonitorPointerDown(mon, e)}
              onPointerMove={handleMonitorPointerMove}
              onPointerUp={() => setDragState(null)}
              onKeyDown={(e) => handleMonitorKeyDown(mon, e)}
            >
              <div className="dp-monitor-head">
                <span className="dp-screen-num">{idx + 1}</span>
                <span>{mon.machine_name}</span>
              </div>
              <div className="dp-monitor-sub dp-mono">
                {mon.phys_width}x{mon.phys_height} · {mon.scale_percent}%
              </div>
            </button>
          );
        })}

        {seams.map((seam) => (
          <div
            key={seam.id}
            className="dp-seam-line"
            style={
              seam.orientation === "vertical"
                ? {
                    left: `${CANVAS_ORIGIN_X + seam.x1 * CANVAS_SCALE - 2}px`,
                    top: `${CANVAS_ORIGIN_Y + seam.y1 * CANVAS_SCALE}px`,
                    width: "4px",
                    height: `${Math.max(12, (seam.y2 - seam.y1) * CANVAS_SCALE)}px`,
                  }
                : {
                    left: `${CANVAS_ORIGIN_X + seam.x1 * CANVAS_SCALE}px`,
                    top: `${CANVAS_ORIGIN_Y + seam.y1 * CANVAS_SCALE - 2}px`,
                    width: `${Math.max(12, (seam.x2 - seam.x1) * CANVAS_SCALE)}px`,
                    height: "4px",
                  }
            }
          />
        ))}

        {previewCursor && firstSeam && (
          <div
            className="dp-ghost-cursor"
            style={{
              left: `${
                CANVAS_ORIGIN_X + (firstSeam.x1 + (cursorPhase - 50) * 6) * CANVAS_SCALE
              }px`,
              top: `${CANVAS_ORIGIN_Y + ((firstSeam.y1 + firstSeam.y2) / 2) * CANVAS_SCALE}px`,
            }}
          />
        )}
      </section>

      <div className="dp-desk-toolbar">
        <span className="dp-desk-toolbar-label">
          <DeskIllustration size={34} />
          <span>
            <strong>{seams.length}</strong> {t("desk.seamCount")}
          </span>
        </span>
        <div className="dp-row-right">
          <ActionButton size="sm" onClick={onIdentify}>
            {t("action.identify")}
          </ActionButton>
          <ActionButton size="sm" onClick={() => setPreviewCursor((v) => !v)}>
            {previewCursor ? t("action.stopPreview") : t("action.previewCursor")}
          </ActionButton>
        </div>
      </div>
    </main>
  );
}
