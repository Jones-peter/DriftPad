import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type PointerEvent,
} from "react";
import { ActionButton } from "../components/ui/ActionButton";
import { DeviceIllustration } from "../components/ui/Illustrations";
import { Mascot, MASCOT_SIZE } from "../components/ui/Mascot";
import {
  computeDipDimensions,
  findSharedSeams,
  fitDeskCanvas,
  relativePosition,
  snapMonitorPosition,
  visibleDeskMonitors,
  type DeskCanvasFit,
  type DeskMonitorEntry,
} from "../deskLayout";
import type { PeerPreviews } from "../daemonClient";
import { t } from "../i18n";

interface DeskPageProps {
  /** Full persisted arrangement, including disconnected computers. */
  monitors: DeskMonitorEntry[];
  /**
   * Peer ids connected right now. Only this computer plus these
   * peers are shown/active; saved positions for previously
   * connected computers are kept in `monitors`, just hidden.
   */
  connectedPeerIds: string[];
  /** Opt-in preview thumbnails per system (latest + history). */
  screenPreviews?: PeerPreviews[];
  onMonitorsChange: (next: DeskMonitorEntry[]) => void;
  /** Flush the arrangement to disk now (drag end / keyboard nudge). */
  onMonitorsCommit?: () => void;
  onIdentify: () => void;
  /** Jump to Discover to connect a computer (empty state). */
  onGoHome?: () => void;
}

export function DeskPage({
  monitors,
  connectedPeerIds,
  screenPreviews = [],
  onMonitorsChange,
  onMonitorsCommit,
  onIdentify,
  onGoHome,
}: DeskPageProps) {
  const visibleMonitors = useMemo(
    () => visibleDeskMonitors(monitors, connectedPeerIds),
    [monitors, connectedPeerIds],
  );
  const stageRef = useRef<HTMLElement | null>(null);
  const [stageSize, setStageSize] = useState({ width: 960, height: 520 });
  // Fit is frozen for the duration of a drag so the canvas does not
  // rescale under the pointer as the monitor moves.
  const [dragFit, setDragFit] = useState<DeskCanvasFit | null>(null);

  useEffect(() => {
    const stage = stageRef.current;
    if (!stage || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver((entries) => {
      const rect = entries[0]?.contentRect;
      if (rect) {
        setStageSize((prev) =>
          prev.width === rect.width && prev.height === rect.height
            ? prev
            : { width: rect.width, height: rect.height },
        );
      }
    });
    observer.observe(stage);
    return () => observer.disconnect();
  }, []);

  const fit = useMemo(
    () => dragFit ?? fitDeskCanvas(visibleMonitors, stageSize.width, stageSize.height),
    [dragFit, visibleMonitors, stageSize],
  );
  const toPxX = (dip: number) => fit.offsetX + dip * fit.scale;
  const toPxY = (dip: number) => fit.offsetY + dip * fit.scale;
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

  const seams = useMemo(() => findSharedSeams(visibleMonitors), [visibleMonitors]);
  const firstSeam = seams[0];

  const handleMonitorPointerDown = (mon: DeskMonitorEntry, e: PointerEvent<HTMLButtonElement>) => {
    e.currentTarget.setPointerCapture(e.pointerId);
    setDragFit(fit);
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
    const dxDip = (e.clientX - dragState.startClientX) / fit.scale;
    const dyDip = (e.clientY - dragState.startClientY) / fit.scale;
    const snapped = snapMonitorPosition(
      dragState.key,
      dragState.origX + dxDip,
      dragState.origY + dyDip,
      visibleMonitors,
    );
    // Pointer-move fires far faster than the snapped position
    // changes; a no-op move must not re-render the app or reset
    // the config-save debounce.
    const current = monitors.find((m) => m.key === dragState.key);
    if (current && current.desk_x_dip === snapped.xDip && current.desk_y_dip === snapped.yDip) {
      return;
    }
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
      visibleMonitors,
    );
    onMonitorsChange(
      monitors.map((m) =>
        m.key === mon.key ? { ...m, desk_x_dip: snapped.xDip, desk_y_dip: snapped.yDip } : m,
      ),
    );
    onMonitorsCommit?.();
  };

  const endDrag = () => {
    if (dragState) onMonitorsCommit?.();
    setDragState(null);
    setDragFit(null);
  };

  const peerMonitors = visibleMonitors.filter((m) => !m.is_local);
  const previewFor = (mon: DeskMonitorEntry) =>
    mon.is_local
      ? screenPreviews.find((preview) => preview.is_local)
      : screenPreviews.find((preview) => preview.peer_id_hex === mon.peer_id_hex);

  return (
    <main className="dp-page dp-desk-page">
      <div className="dp-page-header-row">
        <div>
          <h2 className="dp-page-heading">{t("desk.title")}</h2>
          <p className="dp-page-subtitle">{t("desk.subtitle")}</p>
        </div>
        <div className="dp-row-right">
          <ActionButton size="sm" onClick={onIdentify}>
            {t("action.identify")}
          </ActionButton>
          <ActionButton size="sm" disabled={seams.length === 0} onClick={() => setPreviewCursor((v) => !v)}>
            {previewCursor ? t("action.stopPreview") : t("action.previewCursor")}
          </ActionButton>
        </div>
      </div>
      <div className="dp-desk-wrap">
      <section
        ref={stageRef}
        className="dp-desk-stage"
        aria-label={t("desk.ariaLabel")}
        onPointerUp={endDrag}
        onPointerCancel={endDrag}
      >
        {visibleMonitors.map((mon, idx) => {
          const { widthDip, heightDip } = computeDipDimensions(
            mon.phys_width,
            mon.phys_height,
            mon.scale_percent,
          );
          const relation = relativePosition(mon, visibleMonitors);
          return (
            <button
              key={mon.key}
              type="button"
              className="dp-monitor"
              data-local={mon.is_local}
              aria-label={`${mon.machine_name}, ${relation.label}. Drag or use arrow keys to arrange.`}
              style={{
                left: `${toPxX(mon.desk_x_dip)}px`,
                top: `${toPxY(mon.desk_y_dip)}px`,
                width: `${Math.max(104, widthDip * fit.scale)}px`,
                height: `${Math.max(72, heightDip * fit.scale)}px`,
              }}
              onPointerDown={(e) => handleMonitorPointerDown(mon, e)}
              onPointerMove={handleMonitorPointerMove}
              onPointerUp={endDrag}
              onPointerCancel={endDrag}
              onKeyDown={(e) => handleMonitorKeyDown(mon, e)}
            >
              <div className="dp-monitor-head">
                <span className="dp-screen-num">{idx + 1}</span>
                <span className="dp-monitor-name">{mon.machine_name}</span>
              </div>
              <span className="dp-monitor-illustration" aria-hidden="true">
                {previewFor(mon) ? (
                  <img
                    className="dp-monitor-preview"
                    src={previewFor(mon)?.latest.data_url}
                    alt=""
                  />
                ) : (
                  <DeviceIllustration
                    tone={mon.is_local ? "self" : idx}
                    size={88}
                    variant="monitor"
                  />
                )}
              </span>
              <div className="dp-monitor-sub dp-mono">
                {mon.phys_width}x{mon.phys_height} · {mon.scale_percent}%
              </div>
              <span
                className={`dp-monitor-relation ${mon.is_local ? "dp-monitor-relation--local" : ""}`}
              >
                {relation.arrow && <span aria-hidden="true">{relation.arrow} </span>}
                {mon.is_local ? t("desk.thisComputer") : relation.label}
              </span>
            </button>
          );
        })}

        {peerMonitors.length === 0 && (
          <div className="dp-desk-empty" role="status">
            <Mascot pose="empty" size={MASCOT_SIZE.empty} />
            <div>
              <h3 className="dp-desk-empty-title">{t("desk.emptyTitle")}</h3>
              <p className="dp-desk-empty-body">{t("desk.emptyBody")}</p>
              {onGoHome && (
                <ActionButton variant="primary" size="sm" onClick={onGoHome}>
                  {t("desk.emptyAction")}
                </ActionButton>
              )}
            </div>
          </div>
        )}

        {seams.map((seam) => (
          <div
            key={seam.id}
            className="dp-seam-line"
            style={
              seam.orientation === "vertical"
                ? {
                    left: `${toPxX(seam.x1) - 2}px`,
                    top: `${toPxY(seam.y1)}px`,
                    width: "4px",
                    height: `${Math.max(12, (seam.y2 - seam.y1) * fit.scale)}px`,
                  }
                : {
                    left: `${toPxX(seam.x1)}px`,
                    top: `${toPxY(seam.y1) - 2}px`,
                    width: `${Math.max(12, (seam.x2 - seam.x1) * fit.scale)}px`,
                    height: "4px",
                  }
            }
          />
        ))}

        {previewCursor && firstSeam && (
          <div
            className="dp-ghost-cursor"
            style={{
              left: `${toPxX(firstSeam.x1 + (cursorPhase - 50) * 6)}px`,
              top: `${toPxY((firstSeam.y1 + firstSeam.y2) / 2)}px`,
            }}
          />
        )}
      </section>

      <div className="dp-desk-toolbar">
        <span className="dp-desk-toolbar-label">
          <span>
            <strong>{seams.length}</strong> {t("desk.seamCount")}
          </span>
          {peerMonitors.length === 0 ? (
            <span className="dp-desk-relation-chip">{t("desk.noPeer")}</span>
          ) : (
            peerMonitors.map((mon) => {
              const relation = relativePosition(mon, visibleMonitors);
              return (
                <span key={mon.key} className="dp-desk-relation-chip">
                  <strong>{mon.machine_name}</strong>
                  <span aria-hidden="true">{relation.arrow}</span>
                  {relation.label}
                </span>
              );
            })
          )}
        </span>
      </div>
      </div>

      {screenPreviews.length > 0 && (
        <section className="dp-preview-history" aria-label="Preview history">
          <h3 className="dp-preview-history-title">Preview history</h3>
          {screenPreviews.map((preview) => (
            <div key={preview.peer_id_hex} className="dp-preview-history-row">
              <span className="dp-preview-history-name">
                {preview.display_name}
                {preview.is_local ? " (this computer)" : ""}
                <span className="dp-preview-history-kind">
                  {preview.latest.kind === "screen" ? "Live screen" : "Wallpaper"} ·{" "}
                  {new Date(preview.latest.captured_at_unix_ms).toLocaleTimeString()}
                </span>
              </span>
              <span className="dp-preview-history-thumbs">
                {[preview.latest, ...preview.history].map((frame) => (
                  <img
                    key={`${frame.captured_at_unix_ms}-${frame.received_at_unix_ms}`}
                    className="dp-preview-history-thumb"
                    src={frame.data_url}
                    alt={`${preview.display_name} preview at ${new Date(
                      frame.captured_at_unix_ms,
                    ).toLocaleTimeString()}`}
                    title={new Date(frame.captured_at_unix_ms).toLocaleString()}
                  />
                ))}
              </span>
            </div>
          ))}
        </section>
      )}
    </main>
  );
}
