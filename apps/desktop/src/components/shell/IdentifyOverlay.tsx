interface IdentifyOverlayProps {
  screenNumber: string | number;
  machineName: string;
  standalone?: boolean;
}

export function IdentifyOverlay({
  screenNumber,
  machineName,
  standalone = false,
}: IdentifyOverlayProps) {
  return (
    <div
      className={standalone ? "dp-overlay-window" : "dp-identify-toast"}
      role="status"
      aria-live="assertive"
      aria-label={`Screen ${screenNumber}`}
    >
      <span className="dp-identify-digit">{screenNumber}</span>
      <span className="dp-identify-label">{machineName}</span>
    </div>
  );
}
