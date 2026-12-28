import { useCallback, useEffect, useRef, useState } from "react";
import {
  fetchQrPending,
  respondQrRequest,
  type QrPendingRequest,
  type QrPermissions,
} from "../daemonClient";
import { ActionButton } from "./ui/ActionButton";
import { Mascot, MASCOT_SIZE } from "./ui/Mascot";
import { ToggleSwitch } from "./ui/ToggleSwitch";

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
 * Approval is per-permission: the host picks file sharing, public
 * files (read-only bucket downloads) and input device (mobile
 * touchpad/keyboard/presentation) for each device. Toggles start
 * from the request's Settings-driven defaults — input starts off
 * unless the host turned that default on — and public/input stay
 * disabled with a reason when this share cannot grant them.
 */

function requestedLabel(unixS: number): string {
  if (!unixS) return "";
  const time = new Date(unixS * 1000).toLocaleTimeString([], {
    hour: "numeric",
    minute: "2-digit",
  });
  return `Requested ${time}`;
}

interface PermissionRowMeta {
  key: keyof QrPermissions;
  title: string;
  description: string;
  disabledReason?: string;
}

/** One pending device with permission toggles + Approve/Reject. */
export function QrPendingRequestRow({
  request,
  busy,
  onRespond,
}: {
  request: QrPendingRequest;
  busy: boolean;
  onRespond: (
    request: QrPendingRequest,
    approve: boolean,
    permissions?: QrPermissions,
  ) => void;
}) {
  // Start from the Settings defaults the backend sent, clamped to
  // what this share can actually grant.
  const [permissions, setPermissions] = useState<QrPermissions>(() => ({
    file_sharing: request.default_permissions.file_sharing,
    public_files:
      request.allow_public_files && request.default_permissions.public_files,
    input_device:
      request.allow_input && request.default_permissions.input_device,
  }));
  const device = request.device || "Unknown device";
  const detail = [request.browser, request.ip, requestedLabel(request.requested_at_unix_s)]
    .filter(Boolean)
    .join(" · ");
  const rows: PermissionRowMeta[] = [
    {
      key: "file_sharing",
      title: "File sharing",
      description:
        "Download the shared files, and upload files back if this share allows uploads.",
    },
    {
      key: "public_files",
      title: "Public files",
      description:
        "Read-only downloads of My-shares items marked Public. No uploads.",
      disabledReason: request.allow_public_files
        ? undefined
        : "Not available — no public bucket items, or the public bucket is off in Settings.",
    },
    {
      key: "input_device",
      title: "Input device",
      description:
        "Use the phone as a touchpad, keyboard and presentation remote for this computer. Only with your approval here, and it ends when the share expires or stops.",
      disabledReason: request.allow_input
        ? undefined
        : "Mobile input is off in Settings.",
    },
  ];
  const noneGranted =
    !permissions.file_sharing &&
    !permissions.public_files &&
    !permissions.input_device;
  return (
    <div className="dp-qr-pending-row">
      <div className="dp-qr-pending-head">
        <span className="dp-qr-pending-text">
          <strong>{device} wants to open your QR share</strong>
          {detail && <small className="dp-mono">{detail}</small>}
        </span>
      </div>
      <div className="dp-qr-permissions">
        {rows.map((row) => {
          const disabled = busy || Boolean(row.disabledReason);
          return (
            <div
              key={row.key}
              className={`dp-qr-permission${row.disabledReason ? " is-disabled" : ""}`}
            >
              <span className="dp-qr-permission-text">
                <strong>{row.title}</strong>
                <small>{row.disabledReason ?? row.description}</small>
              </span>
              <ToggleSwitch
                label={`${row.title} for ${device}`}
                checked={!row.disabledReason && permissions[row.key]}
                disabled={disabled}
                onChange={(next) =>
                  setPermissions((prev) => ({ ...prev, [row.key]: next }))
                }
              />
            </div>
          );
        })}
      </div>
      {noneGranted && (
        <p className="dp-qr-permission-hint">
          Turn on at least one permission to approve, or reject the device.
        </p>
      )}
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
          disabled={busy || noneGranted}
          onClick={() =>
            onRespond(request, true, {
              file_sharing: permissions.file_sharing,
              public_files: request.allow_public_files && permissions.public_files,
              input_device: request.allow_input && permissions.input_device,
            })
          }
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
      // Input starts off (its default); public files start on here
      // to show all three toggle states in one screenshot.
      default_permissions: {
        file_sharing: true,
        public_files: true,
        input_device: false,
      },
      allow_public_files: true,
      allow_input: true,
    },
  ];
}

export function QrApprovalWindow() {
  const [mock] = useState(devQrApprovalMock);
  const [pending, setPending] = useState<QrPendingRequest[]>(mock ?? []);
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
    async (
      request: QrPendingRequest,
      approve: boolean,
      permissions?: QrPermissions,
    ) => {
      const key = String(request.id);
      setBusyIds((prev) => new Set(prev).add(key));
      try {
        const done = mock
          ? true
          : await respondQrRequest(request.id, approve, permissions);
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
              A device scanned your QR code. Choose what it may do, then
              approve{pending.length > 1 ? ` (${pending.length} waiting)` : ""}.
            </p>
            <div className="dp-qr-pending-list">
              {pending.map((request) => (
                <QrPendingRequestRow
                  key={String(request.id)}
                  request={request}
                  busy={busyIds.has(String(request.id))}
                  onRespond={(req, approve, permissions) =>
                    void respond(req, approve, permissions)
                  }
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
