import { useEffect, useRef, useState } from "react";
import { Mascot } from "../ui/Mascot";
import { hashPin, recordAudit, updateOffice, useOfficeState, verifyPin } from "../../pages/officeStore";

/**
 * Privacy lock: optional PIN (SHA-256 hash only) that covers the
 * main window, with auto-lock after inactivity. Lock/unlock and
 * failed attempts land in the local audit trail — actions only,
 * never message content. Control approvals and the island keep
 * working while locked; this guards the desk data on screen.
 */
export function PrivacyLock() {
  const state = useOfficeState();
  const privacy = state.privacy ?? {};
  const [pin, setPin] = useState("");
  const [error, setError] = useState("");
  const lastActive = useRef(Date.now());

  useEffect(() => {
    if (!privacy.pinHash || privacy.locked || !privacy.autoLockMinutes) return;
    const bump = () => { lastActive.current = Date.now(); };
    const events = ["pointerdown", "keydown"] as const;
    events.forEach((e) => window.addEventListener(e, bump));
    const id = window.setInterval(() => {
      if (Date.now() - lastActive.current >= (privacy.autoLockMinutes ?? 0) * 60000) {
        updateOffice((s) => ({ ...s, privacy: { ...(s.privacy ?? {}), locked: true } }));
        recordAudit("privacy-auto-lock");
      }
    }, 15000);
    return () => { events.forEach((e) => window.removeEventListener(e, bump)); window.clearInterval(id); };
  }, [privacy.pinHash, privacy.locked, privacy.autoLockMinutes]);

  if (!privacy.pinHash || !privacy.locked) return null;
  const lockoutLeft = Math.max(0, Math.ceil(((privacy.lockoutUntil ?? 0) - Date.now()) / 1000));
  const unlock = async () => {
    if (lockoutLeft > 0) { setError(`Too many attempts. Wait ${lockoutLeft}s.`); return; }
    const { ok, upgrade } = await verifyPin(pin, privacy.pinHash ?? "");
    if (ok) {
      setPin(""); setError("");
      const pinHash = upgrade ? await hashPin(pin) : privacy.pinHash;
      updateOffice((s) => ({ ...s, privacy: { ...(s.privacy ?? {}), pinHash, locked: false,
        lastUnlockAt: Date.now(), failedAttempts: 0, lockoutUntil: undefined } }));
      recordAudit("privacy-unlock");
    } else {
      // Throttle guessing: 5 failures -> 30s lockout, doubling after.
      const fails = (privacy.failedAttempts ?? 0) + 1;
      const lockout = fails >= 5 ? Date.now() + Math.min(15 * 60000, 30000 * 2 ** (fails - 5)) : undefined;
      updateOffice((s) => ({ ...s, privacy: { ...(s.privacy ?? {}), failedAttempts: fails, lockoutUntil: lockout } }));
      setError(lockout ? "Too many attempts. Locked for a bit." : "Wrong PIN. Try again.");
      recordAudit("privacy-unlock-failed");
    }
  };
  return (
    <div className="dp-privacy-lock" role="dialog" aria-label="DriftPad locked">
      <Mascot pose="idle" size={84} />
      <h2>DriftPad is locked</h2>
      <p>Your chat, notes and Work Desk stay private on this system.</p>
      <form onSubmit={(e) => { e.preventDefault(); void unlock(); }}>
        <input type="password" inputMode="numeric" autoFocus value={pin}
          onChange={(e) => setPin(e.target.value)} placeholder="PIN" aria-label="PIN" />
        <button type="submit" className="dp-ofc-primary">Unlock</button>
      </form>
      {error && <small className="dp-privacy-error">{error}</small>}
    </div>
  );
}

/** Settings panel: set/change/remove PIN, auto-lock, audit trail. */
export function PrivacyPanel() {
  const state = useOfficeState();
  const privacy = state.privacy ?? {};
  const [pin, setPin] = useState("");
  const [msg, setMsg] = useState("");
  const set = (patch: Partial<NonNullable<typeof state.privacy>>) =>
    updateOffice((s) => ({ ...s, privacy: { ...(s.privacy ?? {}), ...patch } }));
  return (
    <div className="dp-privacy-panel">
      <p>{privacy.pinHash ? "Privacy lock is on. PIN is stored only as a hash on this system."
        : "Set a PIN to lock chat, notes and Work Desk when you step away."}</p>
      <span className="dp-privacy-row">
        <input type="password" inputMode="numeric" value={pin} onChange={(e) => setPin(e.target.value)}
          placeholder={privacy.pinHash ? "New PIN (4+ digits)" : "PIN (4+ digits)"} aria-label="Privacy PIN" />
        <button type="button" className="dp-ofc-primary" disabled={pin.length < 4} onClick={async () => {
          set({ pinHash: await hashPin(pin), locked: false }); setPin("");
          setMsg("PIN saved."); recordAudit("privacy-pin-set");
        }}>{privacy.pinHash ? "Change PIN" : "Set PIN"}</button>
        {privacy.pinHash && <>
          <button type="button" onClick={() => { set({ locked: true }); recordAudit("privacy-lock"); }}>Lock now</button>
          <button type="button" onClick={() => { set({ pinHash: undefined, locked: false }); setMsg("Privacy lock removed."); recordAudit("privacy-pin-removed"); }}>Remove</button>
        </>}
      </span>
      {privacy.pinHash && (
        <label className="dp-privacy-row">Auto-lock after
          <select value={privacy.autoLockMinutes ?? 0} onChange={(e) => set({ autoLockMinutes: Number(e.target.value) })}>
            <option value={0}>Never</option><option value={5}>5 min</option>
            <option value={15}>15 min</option><option value={30}>30 min</option>
          </select>
        </label>
      )}
      {msg && <small>{msg}</small>}
      <span className="dp-privacy-row">
        <button type="button" onClick={() => {
          // Local backup of desk data (never the PIN hash / outbox).
          const rest = { ...state, privacy: undefined, outbox: undefined };
          const blob = new Blob([JSON.stringify({ exportedAt: new Date().toISOString(), ...rest }, null, 2)],
            { type: "application/json" });
          const a = document.createElement("a");
          a.href = URL.createObjectURL(blob);
          a.download = `driftpad-workdesk-backup-${new Date().toISOString().slice(0, 10)}.json`;
          a.click(); URL.revokeObjectURL(a.href);
          recordAudit("workdesk-backup-export");
        }}>Export Work Desk backup</button>
        <small>Chat, tasks, notes, meetings — saved on this system only.</small>
      </span>
      <span className="dp-privacy-row">
        <label className="dp-backup-restore">Restore backup
          <input type="file" accept="application/json" aria-label="Restore Work Desk backup"
            onChange={async (e) => {
              const file = e.target.files?.[0]; e.target.value = "";
              if (!file) return;
              try {
                const data = JSON.parse(await file.text()) as Record<string, unknown>;
                const arrays = ["chat", "groups", "noteItems", "tasks", "reminders", "meetings"] as const;
                if (!arrays.every((k) => Array.isArray(data[k]))) throw new Error("shape");
                if (!window.confirm("Restore this backup? Current chat, tasks, notes and meetings will be replaced. Your PIN stays.")) return;
                updateOffice((cur) => ({ ...cur,
                  chat: data.chat as typeof cur.chat, groups: data.groups as typeof cur.groups,
                  noteItems: data.noteItems as typeof cur.noteItems, tasks: data.tasks as typeof cur.tasks,
                  reminders: data.reminders as typeof cur.reminders, meetings: data.meetings as typeof cur.meetings,
                  events: Array.isArray(data.events) ? data.events as typeof cur.events : cur.events,
                  board: typeof data.board === "string" ? data.board : cur.board,
                }));
                setMsg("Backup restored."); recordAudit("workdesk-backup-restore");
              } catch { setMsg("That file is not a DriftPad Work Desk backup."); }
            }} />
        </label>
      </span>
      {(state.auditTrail ?? []).length > 0 && (
        <div className="dp-audit-trail">
          <strong>Recent audit trail</strong>
          <ul>{(state.auditTrail ?? []).slice(0, 8).map((a, i) => (
            <li key={i}><span>{new Date(a.at).toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })}</span>
              {a.action}{a.detail ? ` · ${a.detail}` : ""}</li>))}
          </ul>
          <small>Actions only — message content is never recorded. Full tamper-evident log exports below.</small>
        </div>
      )}
    </div>
  );
}
