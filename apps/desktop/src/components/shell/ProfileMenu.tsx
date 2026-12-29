import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { DaemonPersistentConfig, UiSnapshotData } from "../../daemonClient";
import { ProfileCard, ProfileEditor } from "./ProfileEditor";

type Presence = "online" | "away" | "busy";

/** Teams-style status choices mapped onto DriftPad presence + DND. */
const STATUSES: Array<{
  id: string; label: string; presence: Presence; dnd: boolean; tone: string;
}> = [
  { id: "available", label: "Available", presence: "online", dnd: false, tone: "green" },
  { id: "busy", label: "Busy", presence: "busy", dnd: false, tone: "red" },
  { id: "dnd", label: "Do not disturb", presence: "busy", dnd: true, tone: "red" },
  { id: "brb", label: "Be right back", presence: "away", dnd: false, tone: "amber" },
  { id: "away", label: "Appear away", presence: "away", dnd: false, tone: "amber" },
];

/**
 * Profile at the far end of the app header (Teams-style): avatar
 * with presence dot, click opens status editing + profile card.
 * Name is optional (machine name is the fallback); company,
 * employee code and date of birth are optional profile details.
 * Health reminder intervals deliberately do not live here.
 */
export function ProfileMenu(props: {
  snapshot: UiSnapshotData;
  onUpdateConfig: (updater: (prev: DaemonPersistentConfig) => DaemonPersistentConfig) => void;
}) {
  const { snapshot, onUpdateConfig } = props;
  const settings = snapshot.config.settings;
  const name = settings.profile_name?.trim() || snapshot.config.machine_name;
  const presence = settings.presence_status ?? "online";
  const dnd = settings.dnd_enabled ?? false;
  const [open, setOpen] = useState(false);
  const [editing, setEditing] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const cardRef = useRef<HTMLDivElement>(null);
  // Card/modal render in a portal: the header's backdrop-filter would
  // otherwise trap fixed/absolute children inside the 54px topbar.
  const [cardPos, setCardPos] = useState<{ top: number; right: number } | null>(null);

  useEffect(() => {
    if (!open) return;
    const onDoc = (e: MouseEvent) => {
      const t = e.target as Node;
      if (!rootRef.current?.contains(t) && !cardRef.current?.contains(t)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setOpen(false); };
    document.addEventListener("mousedown", onDoc);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDoc);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const save = (patch: Partial<typeof settings>) =>
    onUpdateConfig((cfg) => ({ ...cfg, settings: { ...cfg.settings, ...patch } }));

  const activeStatus = dnd ? "dnd" : presence === "busy" ? "busy" : presence === "away" ? "away" : "available";
  const dotTone = dnd || presence === "busy" ? "red" : presence === "away" ? "amber" : "green";
  const initials = name.split(/\s+/).map((w) => w[0]).slice(0, 2).join("").toUpperCase();

  const openEditor = () => { setOpen(false); setEditing(true); };

  return (
    <div className="dp-profile-menu" ref={rootRef}>
      <button
        type="button"
        className="dp-profile-trigger"
        aria-haspopup="menu"
        aria-expanded={open}
        title={`${name} — ${STATUSES.find((s) => s.id === activeStatus)?.label ?? "Available"}`}
        onClick={(e) => {
          const r = e.currentTarget.getBoundingClientRect();
          setCardPos({ top: r.bottom + 8, right: Math.max(8, window.innerWidth - r.right) });
          setOpen((v) => !v);
        }}
      >
        {settings.profile_picture
          ? <img className="dp-profile-avatar" src={settings.profile_picture} alt="" />
          : <span className="dp-profile-avatar dp-profile-avatar--initials">{initials}</span>}
        <span className={`dp-profile-dot dp-profile-dot--${dotTone}`} aria-hidden="true" />
      </button>

      {open && cardPos && createPortal(
        <div className="dp-profile-card" role="menu" aria-label="Profile and status" ref={cardRef}
          style={{ position: "fixed", top: cardPos.top, right: cardPos.right }}>
          <ProfileCard compact
            name={settings.profile_name ?? ""}
            picture={settings.profile_picture}
            company={settings.profile_company}
            code={settings.profile_employee_code}
            message={settings.profile_status_message}
            presence={presence}
            machineName={snapshot.config.machine_name}
          />
          <div className="dp-profile-status-list">
            {STATUSES.map((s) => (
              <button
                key={s.id}
                type="button"
                role="menuitemradio"
                aria-checked={activeStatus === s.id}
                className={activeStatus === s.id ? "on" : ""}
                onClick={() => save({ presence_status: s.presence, dnd_enabled: s.dnd })}
              >
                <span className={`dp-profile-dot dp-profile-dot--${s.tone}`} aria-hidden="true" />
                {s.label}
                {activeStatus === s.id ? <span className="dp-profile-check">✓</span> : null}
              </button>
            ))}
          </div>
          <button type="button" className="dp-profile-edit-btn" onClick={openEditor}>
            Edit profile
          </button>
        </div>,
        document.body,
      )}

      {editing && createPortal(
        <ProfileEditor
          machineName={snapshot.config.machine_name}
          initial={{
            name: settings.profile_name ?? "",
            picture: settings.profile_picture ?? "",
            company: settings.profile_company ?? "",
            code: settings.profile_employee_code ?? "",
            dob: settings.profile_dob ?? "",
            message: settings.profile_status_message ?? "",
            presence,
          }}
          onCancel={() => setEditing(false)}
          onSave={(d) => {
            save({
              profile_name: d.name,
              profile_picture: d.picture,
              profile_company: d.company,
              profile_employee_code: d.code,
              profile_dob: d.dob,
              profile_status_message: d.message,
            });
            setEditing(false);
          }}
        />,
        document.body,
      )}
    </div>
  );
}
