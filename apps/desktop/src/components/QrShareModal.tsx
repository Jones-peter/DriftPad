import { useCallback, useEffect, useMemo, useState } from "react";
import qrcode from "qrcode-generator";
import { ActionButton } from "./ui/ActionButton";
import { CloseIcon, CopyIcon, CheckIcon, LockIcon, QrIcon, UploadIcon } from "./ui/Icons";
import { Mascot, MASCOT_SIZE } from "./ui/Mascot";
import { ToggleSwitch } from "./ui/ToggleSwitch";
import type { ToastKind } from "./ui/ToastStack";
import { QrPendingRequestRow } from "./QrApprovalWindow";
import {
  fetchQrPending,
  fetchQrShareStatus,
  pickFilesForTransfer,
  polledJsonEqual,
  respondQrRequest,
  revokeQrSession,
  startQrBucketShare,
  startQrShare,
  stopQrShare,
  type QrPendingRequest,
  type QrPermissions,
  type QrSessionInfo,
  type QrShareInfo,
} from "../daemonClient";

/**
 * Share files by QR: pick files (or arrive with them prefilled from
 * the share-choice popup), optionally lock the share with a PIN and
 * allow uploads back, and any phone/computer on the same Wi-Fi can
 * scan the code (or open the link) to download — no DriftPad needed
 * on the receiving side. When approval is required, each device
 * waits here (and in the standalone approval window) until it is
 * approved. Closing the modal leaves the share running until it
 * expires or is stopped here; reopening with no new files shows
 * the live share again via qr_share_status.
 *
 * Bucket mode (`bucket` prop, from Transfers' Public bucket QR
 * button) skips the file picker: one QR lists every My-shares item
 * marked Public for read-only downloads. Approved sessions are
 * listed in the live view and can be revoked one by one.
 */

/** QR defaults resolved from Settings by App. */
export interface QrShareDefaults {
  pinRequired: boolean;
  uploadEnabled: boolean;
  expiryMinutes: number;
  approvalRequired: boolean;
  /** Public bucket QR allowed in Settings (default on). */
  publicBucketEnabled?: boolean;
  /** Mobile input allowed in Settings (default off). */
  mobileInputEnabled?: boolean;
}

const FALLBACK_DEFAULTS: QrShareDefaults = {
  pinRequired: false,
  uploadEnabled: true,
  expiryMinutes: 10,
  approvalRequired: true,
  publicBucketEnabled: true,
  mobileInputEnabled: false,
};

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

/** Short labels for what an approved session may do. */
function permissionLabels(permissions: QrPermissions): string[] {
  const labels: string[] = [];
  if (permissions.file_sharing) labels.push("File sharing");
  if (permissions.public_files) labels.push("Public files");
  if (permissions.input_device) labels.push("Input device");
  return labels.length > 0 ? labels : ["No permissions"];
}

function connectedLabel(unixS: number): string {
  if (!unixS) return "";
  const time = new Date(unixS * 1000).toLocaleTimeString([], {
    hour: "numeric",
    minute: "2-digit",
  });
  return `Connected ${time}`;
}

/** Random 6-digit PIN for "blank = auto-generate". */
function generatePin(): string {
  const buf = new Uint32Array(1);
  crypto.getRandomValues(buf);
  return String(100000 + ((buf[0] ?? 0) % 900000));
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

/**
 * Dev-only preview shares for screenshots:
 * ?qrMock=1 live picked-files share, ?qrSetupMock=1 its setup view,
 * ?qrBucketMock=1 public-bucket setup, ?qrBucketLiveMock=1 live
 * bucket with an approved session to revoke.
 */
function devQrMock(): {
  info: QrShareInfo | null;
  paths: string[];
  pending: QrPendingRequest[];
  bucket: boolean;
} | null {
  if (!import.meta.env.DEV || typeof window === "undefined") return null;
  const params = new URLSearchParams(window.location.search);
  if (params.get("qrSetupMock") === "1") {
    // Pre-start setup view (PIN/upload options) for screenshots.
    return {
      info: null,
      paths: ["design-assets.zip", "invoice-q4.pdf", "notes.md"],
      pending: [],
      bucket: false,
    };
  }
  if (params.get("qrBucketMock") === "1") {
    // Public-bucket setup: no file picker, PIN/upload options only.
    return { info: null, paths: [], pending: [], bucket: true };
  }
  const bucketLive = params.get("qrBucketLiveMock") === "1";
  if (params.get("qrMock") !== "1" && !bucketLive) return null;
  return {
    info: {
      url: "http://192.168.1.10:24801/s/demo-token",
      expires_at_unix_s: Math.floor(Date.now() / 1000) + 9 * 60 + 42,
      file_count: bucketLive ? 2 : 3,
      total_bytes: 48_200_000,
      pin: "482913",
      requires_pin: true,
      approval_required: true,
      allow_upload: true,
      received_files: ["photo-from-phone.jpg"],
      pending_count: 1,
      bucket: bucketLive,
      public_file_count: 2,
      allow_input: true,
      default_permissions: {
        file_sharing: true,
        public_files: bucketLive,
        input_device: false,
      },
      sessions: [
        {
          id: "mock-session-pixel",
          device: "Pixel 8",
          browser: "Chrome",
          ip: "192.168.1.57",
          permissions: {
            file_sharing: true,
            public_files: true,
            input_device: false,
          },
          connected_at_unix_s: Math.floor(Date.now() / 1000) - 140,
        },
      ],
    },
    paths: bucketLive
      ? []
      : ["design-assets.zip", "invoice-q4.pdf", "notes.md"],
    pending: [
      {
        id: "mock-iphone",
        device: "iPhone",
        browser: "Safari",
        ip: "192.168.1.42",
        requested_at_unix_s: Math.floor(Date.now() / 1000) - 8,
        default_permissions: {
          file_sharing: true,
          public_files: bucketLive,
          input_device: false,
        },
        allow_public_files: true,
        allow_input: true,
      },
    ],
    bucket: bucketLive,
  };
}

interface QrShareModalProps {
  onClose: () => void;
  onToast: (kind: ToastKind, title: string, message?: string) => void;
  /** Files already chosen (share-choice popup); empty = pick here. */
  initialPaths?: string[];
  /** QR defaults from Settings (PIN/upload/expiry/approval). */
  settings?: QrShareDefaults;
  /** Public bucket mode: one QR for all Public items, no picker. */
  bucket?: boolean;
  /** Items currently marked Public, when the opener knows. */
  publicCount?: number;
}

export function QrShareModal({
  onClose,
  onToast,
  initialPaths,
  settings = FALLBACK_DEFAULTS,
  bucket = false,
  publicCount,
}: QrShareModalProps) {
  const mock = useMemo(devQrMock, []);
  const bucketMode = bucket || (mock?.bucket ?? false);
  const knownPublicCount =
    publicCount ?? (mock?.bucket ? (mock.info?.public_file_count ?? 2) : undefined);
  const [paths, setPaths] = useState<string[]>(
    mock?.paths ?? initialPaths ?? [],
  );
  const [info, setInfo] = useState<QrShareInfo | null>(mock?.info ?? null);
  const [pending, setPending] = useState<QrPendingRequest[]>(
    mock?.pending ?? [],
  );
  const [respondingIds, setRespondingIds] = useState<ReadonlySet<string>>(
    new Set(),
  );
  const [revokingIds, setRevokingIds] = useState<ReadonlySet<string>>(
    new Set(),
  );
  // Sessions revoked here stay hidden even if a status poll that
  // raced the revoke still lists them.
  const [revokedIds, setRevokedIds] = useState<ReadonlySet<string>>(new Set());
  const [pinEnabled, setPinEnabled] = useState(settings.pinRequired);
  const [customPin, setCustomPin] = useState("");
  const [allowUpload, setAllowUpload] = useState(settings.uploadEnabled);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [nowS, setNowS] = useState(() => Math.floor(Date.now() / 1000));

  // A share started earlier keeps running after the modal closes;
  // show it again instead of offering a second one. Arriving with
  // freshly chosen files means a new share, so skip the restore
  // then (starting replaces the old link; closing keeps it live).
  useEffect(() => {
    if (mock || (initialPaths && initialPaths.length > 0)) return;
    let active = true;
    void fetchQrShareStatus().then((status) => {
      // Bucket mode was opened on purpose: a live picked-files
      // share is not what was asked for, so offer bucket setup
      // (starting it replaces that link) instead of restoring it.
      if (active && status && !(bucketMode && !status.bucket)) {
        setInfo(status);
      }
    });
    return () => {
      active = false;
    };
    // initialPaths is the mount-time selection; read once.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mock]);

  // Expiry countdown, ticking only while a share is on screen.
  useEffect(() => {
    if (!info) return;
    setNowS(Math.floor(Date.now() / 1000));
    const id = window.setInterval(() => setNowS(Math.floor(Date.now() / 1000)), 1000);
    return () => window.clearInterval(id);
  }, [info]);

  const remainingS = info ? info.expires_at_unix_s - nowS : 0;
  const expired = info !== null && remainingS <= 0;

  // While live: pending approvals + received files / pending count.
  useEffect(() => {
    if (!info || expired || mock) return;
    let active = true;
    const poll = () => {
      void fetchQrPending().then((requests) => {
        if (active) {
          setPending((prev) => (polledJsonEqual(prev, requests) ? prev : requests));
        }
      });
      void fetchQrShareStatus().then((status) => {
        if (!active) return;
        if (!status) {
          // Stopped/expired elsewhere: fall back to the setup view.
          setInfo(null);
          setPending([]);
          return;
        }
        setInfo((prev) => (prev && polledJsonEqual(prev, status) ? prev : status));
      });
    };
    poll();
    const id = window.setInterval(poll, 1500);
    return () => {
      active = false;
      window.clearInterval(id);
    };
    // Re-arm only when a share starts/stops/expires, not per poll.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [info?.url, expired, mock]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const respond = useCallback(
    async (
      request: QrPendingRequest,
      approve: boolean,
      permissions?: QrPermissions,
    ) => {
      const key = String(request.id);
      setRespondingIds((prev) => new Set(prev).add(key));
      try {
        const done = mock
          ? true
          : await respondQrRequest(request.id, approve, permissions);
        if (done) {
          setPending((prev) => prev.filter((req) => String(req.id) !== key));
          onToast(
            approve ? "ok" : "info",
            approve ? "Device approved" : "Device rejected",
            approve
              ? `${request.device || "The device"} can now open the QR share.`
              : `${request.device || "The device"} cannot open the QR share.`,
          );
        } else {
          setPending(await fetchQrPending());
          onToast(
            "warn",
            "Already answered",
            "That request expired or was answered in the approval window.",
          );
        }
      } finally {
        setRespondingIds((prev) => {
          const next = new Set(prev);
          next.delete(key);
          return next;
        });
      }
    },
    [mock, onToast],
  );

  const revoke = useCallback(
    async (session: QrSessionInfo) => {
      const key = String(session.id);
      setRevokingIds((prev) => new Set(prev).add(key));
      try {
        const done = mock ? true : await revokeQrSession(session.id);
        if (done) {
          setRevokedIds((prev) => new Set(prev).add(key));
          onToast(
            "info",
            "Session revoked",
            `${session.device || "The device"} can no longer use this QR share.`,
          );
        } else {
          const status = await fetchQrShareStatus();
          if (status) setInfo(status);
          onToast("warn", "Session already ended", "That device is no longer connected.");
        }
      } finally {
        setRevokingIds((prev) => {
          const next = new Set(prev);
          next.delete(key);
          return next;
        });
      }
    },
    [mock, onToast],
  );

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

  const pinInvalid =
    pinEnabled && customPin.length > 0 && !/^\d{4,8}$/.test(customPin);

  const start = async () => {
    if ((!bucketMode && paths.length === 0) || busy) return;
    if (pinInvalid) {
      setError("PIN must be 4–8 digits, or leave it blank to auto-generate one.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const pin = pinEnabled ? customPin || generatePin() : null;
      const options = {
        pin,
        allowUpload: settings.uploadEnabled && allowUpload,
      };
      const started = bucketMode
        ? await startQrBucketShare(options)
        : await startQrShare(paths, options);
      setPending([]);
      setRevokedIds(new Set());
      setInfo(started);
      onToast(
        "ok",
        bucketMode ? "Public bucket QR live" : "QR share live",
        "Scan the code from a device on the same Wi-Fi.",
      );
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
      setPending([]);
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
      <div
        className="dp-modal dp-qr-modal"
        role="dialog"
        aria-modal="true"
        aria-label={bucketMode ? "Public bucket QR" : "Share files by QR"}
      >
        <button
          type="button"
          className="dp-qr-close"
          aria-label="Close"
          onClick={onClose}
        >
          <CloseIcon size={14} />
        </button>
        <Mascot pose="transfer" size={MASCOT_SIZE.inline} />
        <h3 className="dp-modal-title">
          {bucketMode ? "Public bucket QR" : "Share files by QR"}
        </h3>
        <p className="dp-modal-sub">
          {bucketMode
            ? "One QR code for your whole public bucket — every My-shares item marked Public, as read-only downloads. No DriftPad needed on their side."
            : "Anyone on the same Wi-Fi can scan the code and download — no DriftPad needed on their side."}
        </p>

        {info ? (
          <>
            <div className={`dp-qr-frame${expired ? " dp-qr-frame--expired" : ""}`}>
              <QrCodeSvg url={info.url} />
            </div>
            <p className="dp-qr-meta">
              {info.bucket ? (
                <>
                  {info.public_file_count} public item
                  {info.public_file_count === 1 ? "" : "s"} · read-only
                  downloads ·{" "}
                </>
              ) : (
                <>
                  {info.file_count} file{info.file_count === 1 ? "" : "s"} ·{" "}
                  {formatBytes(info.total_bytes)} ·{" "}
                </>
              )}
              <span className={expired ? "dp-qr-expired" : undefined}>
                {countdownLabel(remainingS)}
              </span>
            </p>
            <div className="dp-qr-badges">
              {info.bucket && <span className="dp-badge">Public bucket</span>}
              {info.public_file_count > 0 && (
                <span className="dp-badge">
                  {info.public_file_count} public item
                  {info.public_file_count === 1 ? "" : "s"}
                </span>
              )}
              <span className="dp-badge">
                {info.allow_input
                  ? "Mobile input allowed"
                  : "Mobile input off"}
              </span>
              {info.allow_upload && (
                <span className="dp-badge">Uploads allowed</span>
              )}
            </div>
            {info.pin ? (
              <div className="dp-qr-pin">
                <span className="dp-modal-code-label">Tell them this PIN</span>
                <span className="dp-mono dp-qr-pin-value">{info.pin}</span>
              </div>
            ) : info.requires_pin ? (
              <p className="dp-qr-note">
                A PIN is required — the one set for this share.
              </p>
            ) : null}
            <div className="dp-qr-link">
              <span className="dp-mono" title={info.url}>
                {info.url}
              </span>
              <ActionButton size="sm" onClick={copyLink} disabled={expired}>
                {copied ? <CheckIcon size={13} /> : <CopyIcon size={13} />}
                <span>{copied ? "Copied" : "Copy link"}</span>
              </ActionButton>
            </div>
            {!expired && pending.length > 0 && (
              <div className="dp-qr-pending">
                <p className="dp-qr-section-label">
                  Waiting for approval ({pending.length})
                </p>
                <div className="dp-qr-pending-list">
                  {pending.map((request) => (
                    <QrPendingRequestRow
                      key={String(request.id)}
                      request={request}
                      busy={respondingIds.has(String(request.id))}
                      onRespond={(req, approve, permissions) =>
                        void respond(req, approve, permissions)
                      }
                    />
                  ))}
                </div>
              </div>
            )}
            {!expired &&
              info.sessions.some(
                (session) => !revokedIds.has(String(session.id)),
              ) && (
                <div className="dp-qr-sessions">
                  <p className="dp-qr-section-label">Approved devices</p>
                  <div className="dp-qr-pending-list">
                    {info.sessions
                      .filter((session) => !revokedIds.has(String(session.id)))
                      .map((session) => {
                        const detail = [
                          session.browser,
                          session.ip,
                          connectedLabel(session.connected_at_unix_s),
                        ]
                          .filter(Boolean)
                          .join(" · ");
                        const revoking = revokingIds.has(String(session.id));
                        return (
                          <div
                            className="dp-qr-session-row"
                            key={String(session.id)}
                          >
                            <span className="dp-qr-pending-text">
                              <strong>
                                {session.device || "Unknown device"}
                              </strong>
                              {detail && (
                                <small className="dp-mono">{detail}</small>
                              )}
                              <span className="dp-qr-badges dp-qr-badges--session">
                                {permissionLabels(session.permissions).map(
                                  (label) => (
                                    <span className="dp-badge" key={label}>
                                      {label}
                                    </span>
                                  ),
                                )}
                              </span>
                            </span>
                            <ActionButton
                              size="sm"
                              variant="danger"
                              disabled={revoking}
                              aria-label={`Revoke ${session.device || "device"} session`}
                              onClick={() => void revoke(session)}
                            >
                              {revoking ? "Revoking…" : "Revoke"}
                            </ActionButton>
                          </div>
                        );
                      })}
                  </div>
                </div>
              )}
            {info.received_files.length > 0 && (
              <div className="dp-qr-received">
                <p className="dp-qr-section-label">Received from devices</p>
                <ul className="dp-qr-files dp-qr-received-list">
                  {info.received_files.map((name, i) => (
                    <li key={`${name}-${i}`}>
                      <CheckIcon size={13} />
                      <span title={name}>{baseName(name)}</span>
                    </li>
                  ))}
                </ul>
              </div>
            )}
            {!expired && info.approval_required && pending.length === 0 && (
              <p className="dp-qr-note">
                New devices will ask for your approval here before downloading.
              </p>
            )}
            {!expired && info.allow_upload && (
              <p className="dp-qr-note">
                Devices with the file sharing permission can also upload
                files to you from the link page. Public files are always
                read-only downloads.
              </p>
            )}
            {!expired && info.allow_input && (
              <p className="dp-qr-note">
                Devices you approve with Input device can use touchpad,
                keyboard and presentation controls until this share expires
                or stops — or revoke them above.
              </p>
            )}
            {error && (
              <p className="dp-qr-error" role="alert">
                {error}
              </p>
            )}
            <div className="dp-modal-actions dp-qr-actions">
              {expired ? (
                <ActionButton variant="primary" onClick={() => void start()} disabled={busy || (!bucketMode && paths.length === 0)}>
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
            {bucketMode && (
              <div className="dp-qr-bucket-note">
                <strong>
                  {knownPublicCount !== undefined
                    ? `${knownPublicCount} item${knownPublicCount === 1 ? "" : "s"} marked Public`
                    : "Your public bucket"}
                </strong>
                <span>
                  This one QR lists everything marked Public in My shares
                  (Access panel) for read-only downloads — nothing else is
                  shown. Mark or unmark items there; uploads are a separate
                  file sharing permission you grant per device.
                </span>
                {settings.publicBucketEnabled === false && (
                  <span>
                    The public bucket is turned off in Settings, so starting
                    may be refused until you turn it back on.
                  </span>
                )}
              </div>
            )}
            {!bucketMode && paths.length > 0 && (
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
            <div className="dp-qr-options">
              <div className="dp-qr-option-row">
                <span className="dp-qr-option-text">
                  <strong>
                    <LockIcon size={13} /> Protect with a PIN
                  </strong>
                  <small>
                    {settings.pinRequired
                      ? "Required by your Settings — every QR share needs a PIN."
                      : "The other device must type this PIN to open the share."}
                  </small>
                </span>
                <ToggleSwitch
                  label="Protect with a PIN"
                  checked={pinEnabled}
                  disabled={busy || settings.pinRequired}
                  onChange={setPinEnabled}
                />
              </div>
              {pinEnabled && (
                <input
                  type="text"
                  inputMode="numeric"
                  autoComplete="off"
                  maxLength={8}
                  className="dp-input dp-mono dp-qr-pin-input"
                  aria-label="Custom PIN (optional)"
                  placeholder="Custom PIN (optional) — blank auto-generates"
                  value={customPin}
                  disabled={busy}
                  onChange={(e) =>
                    setCustomPin(e.target.value.replace(/\D/g, "").slice(0, 8))
                  }
                />
              )}
              {pinInvalid && (
                <p className="dp-qr-error" role="alert">
                  PIN must be 4–8 digits, or leave it blank to auto-generate one.
                </p>
              )}
              <div className="dp-qr-option-row">
                <span className="dp-qr-option-text">
                  <strong>
                    <UploadIcon size={13} /> Allow uploads from phone
                  </strong>
                  <small>
                    {settings.uploadEnabled
                      ? "Devices you grant file sharing can send files back to this computer. Public files stay read-only."
                      : "Turned off in Settings — uploads are not allowed."}
                  </small>
                </span>
                <ToggleSwitch
                  label="Allow uploads from phone"
                  checked={settings.uploadEnabled && allowUpload}
                  disabled={busy || !settings.uploadEnabled}
                  onChange={setAllowUpload}
                />
              </div>
              <p className="dp-qr-note dp-qr-options-note">
                {settings.approvalRequired
                  ? "You'll approve each device here and choose what it may do: file sharing, public files, or input device."
                  : "Devices can download as soon as they open the link — approval is off in Settings."}{" "}
                {settings.mobileInputEnabled
                  ? "Mobile input is on in Settings: an approved device can use touchpad, keyboard and presentation controls only if you allow Input device for it, and it ends when the share expires or stops."
                  : "Mobile input is off in Settings, so no device can control this computer from the QR page."}{" "}
                The link expires after {settings.expiryMinutes} minute
                {settings.expiryMinutes === 1 ? "" : "s"}.
              </p>
            </div>
            {error && (
              <p className="dp-qr-error" role="alert">
                {error}
              </p>
            )}
            <div className="dp-modal-actions dp-qr-actions">
              {!bucketMode && (
                <ActionButton onClick={() => void pick()} disabled={busy}>
                  <QrIcon size={14} />
                  <span>{paths.length > 0 ? "Add files" : "Pick files"}</span>
                </ActionButton>
              )}
              <ActionButton
                variant="primary"
                onClick={() => void start()}
                disabled={
                  busy || (!bucketMode && paths.length === 0) || pinInvalid
                }
              >
                {busy
                  ? "Starting…"
                  : bucketMode
                    ? "Start bucket QR"
                    : "Start sharing"}
              </ActionButton>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
