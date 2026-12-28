import { useEffect } from "react";
import { Mascot } from "./ui/Mascot";

/**
 * Standalone crossing-animation window (?crossing=1&dir=right&name=Peer):
 * the backend opens it transparent and click-through on the screen the
 * cursor is leaving/entering, and the mascot slides across in the
 * crossing direction with the peer's name. Pure CSS animation (see
 * tokens.css); the window is closed by the backend when it finishes.
 */
export type CrossingDirection = "left" | "right" | "up" | "down";

export function parseCrossingDirection(raw: string | null | undefined): CrossingDirection {
  const value = (raw ?? "").trim().toLowerCase();
  return value === "left" || value === "up" || value === "down" ? value : "right";
}

const DIRECTION_ARROW: Record<CrossingDirection, string> = {
  right: "→",
  left: "←",
  up: "↑",
  down: "↓",
};

interface CrossingOverlayProps {
  direction?: string | null;
  peerName?: string | null;
  /** Dev screenshot aid: freeze the slide mid-flight (?still=1). */
  still?: boolean;
}

export function CrossingOverlay({ direction, peerName, still = false }: CrossingOverlayProps) {
  const dir = parseCrossingDirection(direction);
  const name = peerName?.trim() ? peerName.trim() : null;

  // The app shell paints an opaque canvas; this window must not.
  useEffect(() => {
    document.documentElement.classList.add("dp-crossing-window");
    return () => document.documentElement.classList.remove("dp-crossing-window");
  }, []);

  return (
    <div
      className={`dp-crossing dp-crossing--${dir}${still ? " dp-crossing--still" : ""}`}
      role="status"
      aria-label={name ? `Drifting ${dir} to ${name}` : `Drifting ${dir}`}
    >
      <div className="dp-crossing-runner">
        <span className="dp-crossing-mascot" aria-hidden="true">
          <Mascot pose="connected" size={72} />
        </span>
        {name && (
          <span className="dp-crossing-label">
            <span aria-hidden="true">{DIRECTION_ARROW[dir]}</span> {name}
          </span>
        )}
      </div>
    </div>
  );
}
