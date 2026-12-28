import { useEffect } from "react";
import { ActionButton } from "./ui/ActionButton";
import { ChevronRightIcon, CloseIcon, ComputerIcon, QrIcon } from "./ui/Icons";
import { Mascot, MASCOT_SIZE } from "./ui/Mascot";

/**
 * After picking/dropping files: share them into the DriftPad
 * network for connected systems, or by QR link for a phone / any
 * device on the same Wi-Fi. Shown for the Share files/folder
 * pickers and drag-and-drop; the paste-a-path share and per-item
 * re-share stay one-click into the network.
 */

function baseName(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

interface ShareChoiceModalProps {
  paths: string[];
  /** False when QR sharing is turned off in Settings. */
  qrShareEnabled?: boolean;
  /** Overrides for a drop onto one system card (restricted share). */
  networkLabel?: string;
  networkHint?: string;
  onChooseNetwork: () => void;
  onChooseQr: () => void;
  onCancel: () => void;
}

export function ShareChoiceModal({
  paths,
  qrShareEnabled = true,
  networkLabel = "All connected systems",
  networkHint = "Share into the network. Connected DriftPad systems can download from My shares.",
  onChooseNetwork,
  onChooseQr,
  onCancel,
}: ShareChoiceModalProps) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onCancel();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onCancel]);

  return (
    <div
      className="dp-modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onCancel();
      }}
    >
      <div
        className="dp-modal dp-share-choice"
        role="dialog"
        aria-modal="true"
        aria-label="Share with whom?"
      >
        <button
          type="button"
          className="dp-qr-close"
          aria-label="Cancel"
          onClick={onCancel}
        >
          <CloseIcon size={14} />
        </button>
        <Mascot pose="transfer" size={MASCOT_SIZE.inline} />
        <h3 className="dp-modal-title">Share with whom?</h3>
        <p className="dp-modal-sub">
          {paths.length} item{paths.length === 1 ? "" : "s"} selected. Pick
          who can download {paths.length === 1 ? "it" : "them"}.
        </p>

        <ul className="dp-qr-files dp-share-choice-files">
          {paths.map((path) => (
            <li key={path}>
              <span title={path}>{baseName(path)}</span>
            </li>
          ))}
        </ul>

        <div className="dp-share-choice-options">
          <button
            type="button"
            className="dp-share-choice-option"
            autoFocus
            onClick={onChooseNetwork}
          >
            <span className="dp-share-choice-icon" aria-hidden="true">
              <ComputerIcon size={20} />
            </span>
            <span className="dp-share-choice-text">
              <strong>{networkLabel}</strong>
              <small>{networkHint}</small>
            </span>
            <ChevronRightIcon size={15} />
          </button>
          <button
            type="button"
            className="dp-share-choice-option"
            disabled={!qrShareEnabled}
            onClick={onChooseQr}
          >
            <span className="dp-share-choice-icon" aria-hidden="true">
              <QrIcon size={20} />
            </span>
            <span className="dp-share-choice-text">
              <strong>QR share</strong>
              <small>
                {qrShareEnabled
                  ? "Phone or any device on the same Wi-Fi scans a code — no DriftPad needed. Protect it with a PIN and approve each device before it can download."
                  : "QR sharing is turned off in Settings. Turn it on under Clipboard & files to share by QR."}
              </small>
            </span>
            <ChevronRightIcon size={15} />
          </button>
        </div>

        <div className="dp-modal-actions dp-qr-actions dp-share-choice-cancel">
          <ActionButton onClick={onCancel}>Cancel</ActionButton>
        </div>
      </div>
    </div>
  );
}
