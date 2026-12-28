import { useCallback, useEffect, useRef, useState } from "react";
import {
  fetchLivePeerMetrics,
  fetchPendingPairingRequest,
  isSessionRequest,
  respondToPairingRequest,
  type PendingPairingRequest,
} from "../daemonClient";
import { t } from "../i18n";
import { ActionButton } from "./ui/ActionButton";
import { Mascot, MASCOT_SIZE } from "./ui/Mascot";

/**
 * Standalone approval window (`?approval=1`), opened by the Rust
 * backend as its own always-on-top Tauri window the moment a
 * connection request lands — AnyDesk-style, so it shows even when
 * the main window is minimised or hidden to the tray. The backend
 * closes this window when the request resolves or expires; closing
 * it manually rejects the request.
 */
export function ApprovalWindow() {
  const [pending, setPending] = useState<PendingPairingRequest | null>(() =>
    import.meta.env.DEV &&
    new URLSearchParams(window.location.search).get("pairingMock") === "1"
      ? {
          id: 0,
          peer_name: "Studio Laptop",
          fingerprint_hex: "",
          remote_address: "192.168.1.42:24800",
          confirmation_code: "418 207",
          expires_at_unix_s: Math.floor(Date.now() / 1000) + 30,
          kind: "pairing",
          file_access_default: true,
        }
      : null,
  );
  const [busyNames, setBusyNames] = useState<string[]>([]);
  const [responding, setResponding] = useState(false);
  const [done, setDone] = useState<string | null>(null);
  const [fileAccessChoice, setFileAccessChoice] = useState<{
    requestId: number;
    value: boolean;
  } | null>(null);
  const [nowS, setNowS] = useState(() => Math.floor(Date.now() / 1000));
  const dialogRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    // Dev screenshot mock (?pairingMock=1): keep the mock request.
    if (
      import.meta.env.DEV &&
      new URLSearchParams(window.location.search).get("pairingMock") === "1"
    ) {
      return;
    }
    let active = true;
    const poll = () => {
      void fetchPendingPairingRequest().then((req) => {
        if (active && req !== undefined) setPending(req);
      });
      void fetchLivePeerMetrics().then((metrics) => {
        if (!active) return;
        setBusyNames(
          metrics
            .filter((m) => m.connected && m.direction !== "inbound")
            .map((m) => m.display_name ?? "another system"),
        );
      });
    };
    poll();
    const id = window.setInterval(poll, 500);
    const tick = window.setInterval(
      () => setNowS(Math.floor(Date.now() / 1000)),
      1000,
    );
    return () => {
      active = false;
      window.clearInterval(id);
      window.clearInterval(tick);
    };
  }, []);

  useEffect(() => {
    dialogRef.current?.focus();
  }, [pending?.id]);

  const fileAccess =
    pending && fileAccessChoice?.requestId === pending.id
      ? fileAccessChoice.value
      : (pending?.file_access_default ?? true);

  const respond = useCallback(
    async (accept: boolean) => {
      if (!pending || responding) return;
      setResponding(true);
      const resolved = await respondToPairingRequest(
        pending.id,
        accept,
        accept && fileAccess,
      );
      setDone(
        !resolved
          ? "This request expired. Ask the other computer to connect again."
          : accept
            ? `${pending.peer_name} is now connected.`
            : "Connection rejected.",
      );
      setPending(null);
      setResponding(false);
    },
    [pending, responding, fileAccess],
  );

  useEffect(() => {
    if (!pending) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") void respond(false);
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [pending, respond]);

  const secondsLeft = pending
    ? Math.max(0, pending.expires_at_unix_s - nowS)
    : 0;
  const busy = busyNames.length > 0;

  return (
    <div className="dp-approval-window">
      <div
        className="dp-modal dp-modal--window"
        role="alertdialog"
        aria-modal="true"
        aria-label="Connection request"
        tabIndex={-1}
        ref={dialogRef}
      >
        <Mascot pose="approval" size={MASCOT_SIZE.modal} />
        {done ? (
          <>
            <h2 className="dp-modal-title">DriftPad</h2>
            <p className="dp-modal-sub">{done}</p>
          </>
        ) : !pending ? (
          <>
            <h2 className="dp-modal-title">Connection request</h2>
            <p className="dp-modal-sub">Waiting for the request details…</p>
          </>
        ) : (
          <>
            <h2 className="dp-modal-title">
              {pending.peer_name} wants to connect
            </h2>
            <p className="dp-modal-sub">
              {isSessionRequest(pending)
                ? "This computer is already paired, but approval is required every time. It will control this computer's mouse and keyboard."
                : "This is a new computer. It will control this computer's mouse and keyboard."}
              {pending.remote_address && (
                <>
                  {" "}
                  From{" "}
                  <span className="dp-mono">{pending.remote_address}</span>.
                </>
              )}
            </p>
            {busy && (
              <p className="dp-modal-sub">
                Busy: this computer is controlling {busyNames.join(", ")} and
                cannot be controlled at the same time. Disconnect those
                systems first.
              </p>
            )}
            {isSessionRequest(pending) ? (
              <p className="dp-modal-sub">
                Accept only if you expect this connection. Auto-rejects in{" "}
                {secondsLeft}s.
              </p>
            ) : (
              <div className="dp-modal-code">
                <span className="dp-modal-code-label">Confirmation code</span>
                <span className="dp-mono dp-modal-code-value">
                  {pending.confirmation_code}
                </span>
                <span className="dp-modal-code-hint">
                  Accept only if you expect this computer to connect now.
                  Auto-rejects in {secondsLeft}s.
                </span>
              </div>
            )}
            <label className="dp-modal-checkbox">
              <input
                type="checkbox"
                checked={fileAccess}
                disabled={responding || busy}
                onChange={(e) =>
                  setFileAccessChoice({
                    requestId: pending.id,
                    value: e.target.checked,
                  })
                }
              />
              <span>
                <strong>{t("approval.fileAccess")}</strong>
                <small>{t("approval.fileAccessHint")}</small>
              </span>
            </label>
            <div className="dp-modal-actions">
              <ActionButton
                disabled={responding}
                onClick={() => void respond(false)}
              >
                Reject
              </ActionButton>
              <ActionButton
                variant="primary"
                disabled={responding || busy}
                onClick={() => void respond(true)}
              >
                Accept
              </ActionButton>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
