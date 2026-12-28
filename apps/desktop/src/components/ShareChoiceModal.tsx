import { useEffect, useState } from "react";
import { ActionButton } from "./ui/ActionButton";
import { CloseIcon, ComputerIcon, QrIcon } from "./ui/Icons";
import { Mascot, MASCOT_SIZE } from "./ui/Mascot";

/**
 * After picking/dropping files: share them into the DriftPad
 * network for connected systems, by QR link for a phone / any
 * device on the same Wi-Fi — or both at once. Shown for the
 * Share files/folder pickers and drag-and-drop; the paste-a-path
 * share and per-item re-share stay one-click into the network.
 */

function baseName(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

export interface ShareChoice {
  network: boolean;
  qr: boolean;
}

interface ShareChoiceModalProps {
  paths: string[];
  /** False when QR sharing is turned off in Settings. */
  qrShareEnabled?: boolean;
  /** Overrides for a drop onto one system card (restricted share). */
  networkLabel?: string;
  networkHint?: string;
  /** Pre-tick QR too (dev screenshot mock). */
  initialQr?: boolean;
  onShare: (choice: ShareChoice) => void;
  onCancel: () => void;
}

export function ShareChoiceModal({
  paths,
  qrShareEnabled = true,
  networkLabel = "All connected systems",
  initialQr = false,
  networkHint = "Share into the network. Connected DriftPad systems can download from My shares.",
  onShare,
  onCancel,
}: ShareChoiceModalProps) {
  const [network, setNetwork] = useState(true);
  const [qr, setQr] = useState(initialQr);
  const canShare = network || (qr && qrShareEnabled);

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
          {paths.length} item{paths.length === 1 ? "" : "s"} selected. Tick
          one — or both — then share.
        </p>

        <ul className="dp-qr-files dp-share-choice-files">
          {paths.map((path) => (
            <li key={path}>
              <span title={path}>{baseName(path)}</span>
            </li>
          ))}
        </ul>

        <div className="dp-share-choice-options">
          <label
            className={`dp-share-choice-option${network ? " is-selected" : ""}`}
          >
            <input
              type="checkbox"
              className="dp-share-choice-check"
              checked={network}
              autoFocus
              onChange={(e) => setNetwork(e.target.checked)}
            />
            <span className="dp-share-choice-icon" aria-hidden="true">
              <ComputerIcon size={20} />
            </span>
            <span className="dp-share-choice-text">
              <strong>{networkLabel}</strong>
              <small>{networkHint}</small>
            </span>
          </label>
          <label
            className={`dp-share-choice-option${qr && qrShareEnabled ? " is-selected" : ""}${qrShareEnabled ? "" : " is-disabled"}`}
          >
            <input
              type="checkbox"
              className="dp-share-choice-check"
              checked={qr && qrShareEnabled}
              disabled={!qrShareEnabled}
              onChange={(e) => setQr(e.target.checked)}
            />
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
          </label>
        </div>

        <div className="dp-modal-actions dp-qr-actions dp-share-choice-actions">
          <ActionButton onClick={onCancel}>Cancel</ActionButton>
          <ActionButton
            variant="primary"
            disabled={!canShare}
            onClick={() => onShare({ network, qr: qr && qrShareEnabled })}
          >
            {network && qr && qrShareEnabled ? "Share both" : "Share"}
          </ActionButton>
        </div>
      </div>
    </div>
  );
}
