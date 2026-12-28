import { useEffect, useMemo, useState } from "react";
import qrcode from "qrcode-generator";
import { ActionButton } from "./ui/ActionButton";
import { CloseIcon, CopyIcon, CheckIcon, QrIcon } from "./ui/Icons";
import { Mascot, MASCOT_SIZE } from "./ui/Mascot";
import type { ToastKind } from "./ui/ToastStack";
import {
  fetchQrShareStatus,
  pickFilesForTransfer,
  startQrShare,
  stopQrShare,
  type QrShareInfo,
} from "../daemonClient";

/**
 * Share files by QR: pick files, the backend serves them on the
 * local network for a few minutes, and any phone/computer on the
 * same Wi-Fi can scan the code (or open the link) to download —
 * no DriftPad needed on the receiving side. Closing the modal
 * leaves the share running until it expires or is stopped here;
 * reopening shows the live share again via qr_share_status.
 */

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function baseName(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

function countdownLabel(remainingS: number): string {
  if (remainingS <= 0) return "Expired";
  const m = Math.floor(remainingS / 60);
  const s = remainingS % 60;
  return `Expires in ${m}:${String(s).padStart(2, "0")}`;
}

/** QR modules as merged horizontal runs, rendered as crisp SVG. */
function QrCodeSvg({ url }: { url: string }) {
  const runs = useMemo(() => {
    try {
      const qr = qrcode(0, "M");
      qr.addData(url);
      qr.make();
      const count = qr.getModuleCount();
      const rects: Array<{ x: number; y: number; w: number }> = [];
      for (let row = 0; row < count; row++) {
        let start: number | null = null;
        for (let col = 0; col <= count; col++) {
          const dark = col < count && qr.isDark(row, col);
          if (dark && start === null) start = col;
          if (!dark && start !== null) {
            rects.push({ x: start, y: row, w: col - start });
            start = null;
          }
        }
      }
      return { count, rects };
    } catch {
      return null;
    }
  }, [url]);

  if (!runs) {
    return <p className="dp-qr-error">This link is too long to encode as a QR code.</p>;
  }
  const margin = 2; // quiet zone, in modules
  const size = runs.count + margin * 2;
  return (
    <svg
      className="dp-qr-code"
      viewBox={`0 0 ${size} ${size}`}
      role="img"
      aria-label="QR code for the download link"
      shapeRendering="crispEdges"
    >
      <rect x="0" y="0" width={size} height={size} fill="#ffffff" />
      {runs.rects.map((r, i) => (
        <rect
          key={i}
          x={r.x + margin}
          y={r.y + margin}
          width={r.w}
          height={1}
          fill="#101623"
        />
      ))}
    </svg>
  );
}

/** Dev-only preview share (?qrMock=1) for screenshots. */
function devQrMock(): { info: QrShareInfo; paths: string[] } | null {
  if (
    !import.meta.env.DEV ||
    typeof window === "undefined" ||
    new URLSearchParams(window.location.search).get("qrMock") !== "1"
  ) {
    return null;
  }
  return {
    info: {
      url: "http://192.168.1.10:24801/s/demo-token",
      expires_at_unix_s: Math.floor(Date.now() / 1000) + 9 * 60 + 42,
      file_count: 3,
      total_bytes: 48_200_000,
    },
    paths: ["design-assets.zip", "invoice-q4.pdf", "notes.md"],
  };
}

interface QrShareModalProps {
  onClose: () => void;
  onToast: (kind: ToastKind, title: string, message?: string) => void;
}

export function QrShareModal({ onClose, onToast }: QrShareModalProps) {
  const mock = useMemo(devQrMock, []);
  const [paths, setPaths] = useState<string[]>(mock?.paths ?? []);
  const [info, setInfo] = useState<QrShareInfo | null>(mock?.info ?? null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [nowS, setNowS] = useState(() => Math.floor(Date.now() / 1000));

  // A share started earlier keeps running after the modal closes;
  // show it again instead of offering a second one.
  useEffect(() => {
    if (mock) return;
    let active = true;
    void fetchQrShareStatus().then((status) => {
      if (active && status) setInfo(status);
    });
    return () => {
      active = false;
    };
  }, [mock]);

  // Expiry countdown, ticking only while a share is on screen.
  useEffect(() => {
    if (!info) return;
    setNowS(Math.floor(Date.now() / 1000));
    const id = window.setInterval(() => setNowS(Math.floor(Date.now() / 1000)), 1000);
    return () => window.clearInterval(id);
  }, [info]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const remainingS = info ? info.expires_at_unix_s - nowS : 0;
  const expired = info !== null && remainingS <= 0;

  const pick = async () => {
    setError(null);
    try {
      const selected = await pickFilesForTransfer();
      if (selected.length === 0) {
        setError("No files picked yet. Choose at least one file to share.");
        return;
      }
      setPaths((prev) => [...new Set([...prev, ...selected])]);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not open the file picker.");
    }
  };

  const start = async () => {
    if (paths.length === 0 || busy) return;
    setBusy(true);
    setError(null);
    try {
      const started = await startQrShare(paths);
      setInfo(started);
      onToast("ok", "QR share live", "Scan the code from a device on the same Wi-Fi.");
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not start QR sharing.");
    } finally {
      setBusy(false);
    }
  };

  const stop = async () => {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await stopQrShare();
      setInfo(null);
      onToast("info", "QR share stopped", "The download link no longer works.");
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not stop QR sharing.");
    } finally {
      setBusy(false);
    }
  };

  const copyLink = () => {
    if (!info) return;
    if (typeof navigator === "undefined" || !navigator.clipboard) {
      onToast("warn", "Copy unavailable", info.url);
      return;
    }
    void navigator.clipboard
      .writeText(info.url)
      .then(() => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1500);
      })
      .catch(() => onToast("warn", "Copy failed", info.url));
  };

  return (
    <div
      className="dp-modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="dp-modal dp-qr-modal" role="dialog" aria-modal="true" aria-label="Share files by QR">
        <button
          type="button"
          className="dp-qr-close"
          aria-label="Close"
          onClick={onClose}
        >
          <CloseIcon size={14} />
        </button>
        <Mascot pose="transfer" size={MASCOT_SIZE.inline} />
        <h3 className="dp-modal-title">Share files by QR</h3>
        <p className="dp-modal-sub">
          Anyone on the same Wi-Fi can scan the code and download — no DriftPad
          needed on their side.
        </p>

        {info ? (
          <>
            <div className={`dp-qr-frame${expired ? " dp-qr-frame--expired" : ""}`}>
              <QrCodeSvg url={info.url} />
            </div>
            <p className="dp-qr-meta">
              {info.file_count} file{info.file_count === 1 ? "" : "s"} ·{" "}
              {formatBytes(info.total_bytes)} ·{" "}
              <span className={expired ? "dp-qr-expired" : undefined}>
                {countdownLabel(remainingS)}
              </span>
            </p>
            <div className="dp-qr-link">
              <span className="dp-mono" title={info.url}>
                {info.url}
              </span>
              <ActionButton size="sm" onClick={copyLink} disabled={expired}>
                {copied ? <CheckIcon size={13} /> : <CopyIcon size={13} />}
                <span>{copied ? "Copied" : "Copy link"}</span>
              </ActionButton>
            </div>
            {error && (
              <p className="dp-qr-error" role="alert">
                {error}
              </p>
            )}
            <div className="dp-modal-actions dp-qr-actions">
              {expired ? (
                <ActionButton variant="primary" onClick={() => void start()} disabled={busy || paths.length === 0}>
                  {busy ? "Starting…" : "Share again"}
                </ActionButton>
              ) : (
                <ActionButton variant="danger" onClick={() => void stop()} disabled={busy}>
                  {busy ? "Stopping…" : "Stop sharing"}
                </ActionButton>
              )}
              <ActionButton onClick={onClose}>Done</ActionButton>
            </div>
            {!expired && (
              <p className="dp-qr-note">
                Closing this keeps the link live until it expires.
              </p>
            )}
          </>
        ) : (
          <>
            {paths.length > 0 && (
              <ul className="dp-qr-files">
                {paths.map((path) => (
                  <li key={path}>
                    <span title={path}>{baseName(path)}</span>
                    <button
                      type="button"
                      aria-label={`Remove ${baseName(path)}`}
                      onClick={() => setPaths((prev) => prev.filter((p) => p !== path))}
                    >
                      <CloseIcon size={12} />
                    </button>
                  </li>
                ))}
              </ul>
            )}
            {error && (
              <p className="dp-qr-error" role="alert">
                {error}
              </p>
            )}
            <div className="dp-modal-actions dp-qr-actions">
              <ActionButton onClick={() => void pick()} disabled={busy}>
                <QrIcon size={14} />
                <span>{paths.length > 0 ? "Add files" : "Pick files"}</span>
              </ActionButton>
              <ActionButton
                variant="primary"
                onClick={() => void start()}
                disabled={busy || paths.length === 0}
              >
                {busy ? "Starting…" : "Start sharing"}
              </ActionButton>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
