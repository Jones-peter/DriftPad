import { useCallback, useEffect, useRef, useState } from "react";
import {
  fetchQrPending,
  fetchQrShareStatus,
  respondQrRequest,
  type QrPendingRequest,
} from "../daemonClient";
import { ActionButton } from "./ui/ActionButton";
import { Mascot, MASCOT_SIZE } from "./ui/Mascot";

/**
 * Standalone QR-approval window (`?qrApproval=1`), opened by the
 * Rust backend as its own always-on-top Tauri window when a device
 * scans the QR share and waits for approval — so the request shows
 * even when the main window is minimised or hidden to the tray.
 * Polls `qr_share_pending`; once every request it showed has been
 * resolved (here, in the QR modal, or by expiring) it closes
 * itself. The main app's QR modal lists the same requests through
 * the same commands, so answering in either place is fine.
 *
 * File transfer only: approving lets the device download the
 * shared item/files (and upload back when the share allows it).
 */

function requestedLabel(unixS: number): string {
  if (!unixS) return "";
  const time = new Date(unixS * 1000).toLocaleTimeString([], {
    hour: "numeric",
    minute: "2-digit",
  });
  return `Requested ${time}`;
}

/** One pending device: who it is, what is shared, Approve/Reject. */
export function QrPendingRequestRow({
  request,
  busy,
  fileCount,
  onRespond,
}: {
  request: QrPendingRequest;
  busy: boolean;
  /** Shared item/file count, when the caller knows it. */
  fileCount?: number;
  onRespond: (request: QrPendingRequest, approve: boolean) => void;
}) {
  const device = request.device || "Unknown device";
  const detail = [
    request.browser,
    request.ip,
    requestedLabel(request.requested_at_unix_s),
  ]
    .filter(Boolean)
    .join(" · ");
  const count = request.file_count ?? fileCount;
  return (
    <div className="dp-qr-pending-row">
      <div className="dp-qr-pending-head">
        <span className="dp-qr-pending-text">
          <strong>{device} wants to open your QR share</strong>
          {detail && <small className="dp-mono">{detail}</small>}
          {count !== undefined && count > 0 && (
            <small>
              {count} shared file{count === 1 ? "" : "s"} — approving lets
              this device download {count === 1 ? "it" : "them"}.
            </small>
          )}
        </span>
      </div>
      <div className="dp-qr-pending-actions">
        <ActionButton
          size="sm"
          disabled={busy}
          onClick={() => onRespond(request, false)}
        >
          Reject
        </ActionButton>
        <ActionButton
          size="sm"
          variant="primary"
          disabled={busy}
          onClick={() => onRespond(request, true)}
        >
          {busy ? "…" : "Approve"}
        </ActionButton>
      </div>
    </div>
  );
}

/** Dev-only sample request (?qrApprovalMock=1) for screenshots. */
function devQrApprovalMock(): QrPendingRequest[] | null {
  if (
    !import.meta.env.DEV ||
    typeof window === "undefined" ||
    new URLSearchParams(window.location.search).get("qrApprovalMock") !== "1"
  ) {
    return null;
  }
  return [
    {
      id: "mock-iphone",
      device: "iPhone",
      browser: "Safari",
      ip: "192.168.1.42",
      requested_at_unix_s: Math.floor(Date.now() / 1000) - 8,
      file_count: 3,
    },
  ];
}

export function QrApprovalWindow() {
  const [mock] = useState(devQrApprovalMock);
  const [pending, setPending] = useState<QrPendingRequest[]>(mock ?? []);
  const [fileCount, setFileCount] = useState<number | undefined>(undefined);
  const [busyIds, setBusyIds] = useState<ReadonlySet<string>>(new Set());
  const [resolvedCount, setResolvedCount] = useState(0);
  // True once at least one request has been on screen, so the
  // window does not close itself on a first poll that races the
  // backend registering the request it opened us for.
  const seenRef = useRef((mock?.length ?? 0) > 0);

  useEffect(() => {
    if (mock) return;
    let active = true;
    const poll = () => {
      void fetchQrPending().then((requests) => {
        if (!active) return;
        if (requests.length > 0) seenRef.current = true;
        setPending(requests);
      });
      void fetchQrShareStatus().then((status) => {
        if (active && status) setFileCount(status.file_count);
      });
    };
    poll();
    const id = window.setInterval(poll, 700);
    return () => {
      active = false;
      window.clearInterval(id);
    };
  }, [mock]);

  // Nothing left to decide and we did show something: close our own
  // window. Browser preview (incl. the dev mock) has no Tauri
  // window to close, so it just shows the caught-up state.
  useEffect(() => {
    if (pending.length > 0 || !seenRef.current) return;
    if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) {
      return;
    }
    void import("@tauri-apps/api/window")
      .then(({ getCurrentWindow }) => getCurrentWindow().close())
      .catch(() => {
        // Backend also closes us when the share ends; stay harmless.
      });
  }, [pending]);

  const respond = useCallback(
    async (request: QrPendingRequest, approve: boolean) => {
      const key = String(request.id);
      setBusyIds((prev) => new Set(prev).add(key));
      try {
        const done = mock ? true : await respondQrRequest(request.id, approve);
        if (done) {
          seenRef.current = true;
          setResolvedCount((count) => count + 1);
          setPending((prev) => prev.filter((req) => String(req.id) !== key));
        } else if (!mock) {
          // Already answered elsewhere / expired: resync from backend.
          setPending(await fetchQrPending());
        }
      } finally {
        setBusyIds((prev) => {
          const next = new Set(prev);
          next.delete(key);
          return next;
        });
      }
    },
    [mock],
  );

  return (
    <div className="dp-approval-window">
      <div
        className="dp-modal dp-modal--window dp-qr-approval"
        role="alertdialog"
        aria-modal="true"
        aria-label="QR share approval"
      >
        <Mascot pose="approval" size={MASCOT_SIZE.modal} />
        {pending.length > 0 ? (
          <>
            <h2 className="dp-modal-title">QR share request</h2>
            <p className="dp-modal-sub">
              A device scanned your QR code. Approve it to let it download
              the shared files
              {pending.length > 1 ? ` (${pending.length} waiting)` : ""}.
            </p>
            <div className="dp-qr-pending-list">
              {pending.map((request) => (
                <QrPendingRequestRow
                  key={String(request.id)}
                  request={request}
                  busy={busyIds.has(String(request.id))}
                  fileCount={fileCount}
                  onRespond={(req, approve) => void respond(req, approve)}
                />
              ))}
            </div>
          </>
        ) : resolvedCount > 0 || seenRef.current ? (
          <>
            <h2 className="dp-modal-title">All caught up</h2>
            <p className="dp-modal-sub">
              No devices are waiting for QR approval.
            </p>
          </>
        ) : (
          <>
            <h2 className="dp-modal-title">QR share request</h2>
            <p className="dp-modal-sub">Waiting for the request details…</p>
          </>
        )}
      </div>
    </div>
  );
}
