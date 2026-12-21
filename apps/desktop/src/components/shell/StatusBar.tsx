import { t } from "../../i18n";

interface StatusBarProps {
  quicListening: boolean;
  lanAddress: string;
  connectionNumber: string;
  activePeerCount: number;
  panicHotkey: string;
  version: string;
}

export function StatusBar({
  quicListening,
  lanAddress,
  connectionNumber,
  activePeerCount,
  panicHotkey,
  version,
}: StatusBarProps) {
  return (
    <footer className="dp-statusbar" role="contentinfo" aria-label="Application status bar">
      <div className="dp-status-group">
        <span className="dp-status-item">
          <span
            className={`dp-dot ${quicListening ? "" : "dp-dot--warn"}`}
            aria-hidden="true"
          />
          {quicListening ? t("status.listening") : t("status.offline")}
        </span>
        <span className="dp-sep" aria-hidden="true" />
        <span className="dp-status-item">
          LAN <strong className="dp-mono">{lanAddress}</strong>
        </span>
        <span className="dp-sep" aria-hidden="true" />
        <span className="dp-status-item">
          ID <strong className="dp-mono">{connectionNumber}</strong>
        </span>
      </div>

      <div className="dp-status-group">
        <span className="dp-status-item">
          {activePeerCount > 0
            ? `Screen 1 (Server) · ${activePeerCount} connected`
            : "Ready on LAN"}
        </span>
        <span className="dp-sep" aria-hidden="true" />
        <span className="dp-status-item dp-mono">{panicHotkey}</span>
        <span className="dp-sep" aria-hidden="true" />
        <span className="dp-status-item dp-mono">v{version}</span>
      </div>
    </footer>
  );
}
