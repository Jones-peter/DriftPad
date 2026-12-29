import { useEffect, useRef, useState } from "react";
import type { DaemonPersistentConfig, UiSnapshotData } from "../../daemonClient";
import { Mascot } from "../ui/Mascot";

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
  const [draft, setDraft] = useState({
    name: "", picture: "", company: "", code: "", dob: "", message: "",
  });
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onDoc = (e: MouseEvent) => {
      if (!rootRef.current?.contains(e.target as Node)) setOpen(false);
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

  const openEditor = () => {
    setDraft({
      name: settings.profile_name ?? "",
      picture: settings.profile_picture ?? "",
      company: settings.profile_company ?? "",
      code: settings.profile_employee_code ?? "",
      dob: settings.profile_dob ?? "",
      message: settings.profile_status_message ?? "",
    });
    setOpen(false);
    setEditing(true);
  };

  return (
    <div className="dp-profile-menu" ref={rootRef}>
      <button
        type="button"
        className="dp-profile-trigger"
        aria-haspopup="menu"
        aria-expanded={open}
        title={`${name} — ${STATUSES.find((s) => s.id === activeStatus)?.label ?? "Available"}`}
        onClick={() => setOpen((v) => !v)}
      >
        {settings.profile_picture
          ? <img className="dp-profile-avatar" src={settings.profile_picture} alt="" />
          : <span className="dp-profile-avatar dp-profile-avatar--initials">{initials}</span>}
        <span className={`dp-profile-dot dp-profile-dot--${dotTone}`} aria-hidden="true" />
      </button>

      {open && (
        <div className="dp-profile-card" role="menu" aria-label="Profile and status">
          <div className="dp-profile-card-head">
            {settings.profile_picture
              ? <img className="dp-profile-avatar dp-profile-avatar--lg" src={settings.profile_picture} alt="" />
              : <span className="dp-profile-avatar dp-profile-avatar--lg dp-profile-avatar--initials">{initials}</span>}
            <div className="dp-profile-card-meta">
              <strong>{name}</strong>
              <small>
                {[settings.profile_company, settings.profile_employee_code]
                  .filter(Boolean).join(" · ") || snapshot.config.machine_name}
              </small>
              {settings.profile_status_message
                ? <small className="dp-profile-status-msg">{settings.profile_status_message}</small>
                : null}
            </div>
          </div>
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
        </div>
      )}

      {editing && (
        <div className="dp-profile-overlay" role="dialog" aria-modal="true" aria-label="Edit profile">
          <div className="dp-profile-popup">
            <div className="dp-profile-popup-head">
              {draft.picture
                ? <img className="dp-avatar dp-avatar--large" src={draft.picture} alt="" />
                : <Mascot pose="idle" size={56} />}
              <div>
                <h3>Edit profile</h3>
                <p>Every field is optional.</p>
              </div>
            </div>
            <label>Name (optional)
              <input value={draft.name} maxLength={48} placeholder={snapshot.config.machine_name}
                onChange={(e) => setDraft((d) => ({ ...d, name: e.target.value }))} />
            </label>
            <label>Company
              <input value={draft.company} maxLength={64} placeholder="Company name"
                onChange={(e) => setDraft((d) => ({ ...d, company: e.target.value }))} />
            </label>
            <div className="dp-profile-popup-grid">
              <label>Employee code
                <input value={draft.code} maxLength={32} placeholder="EMP-0000"
                  onChange={(e) => setDraft((d) => ({ ...d, code: e.target.value }))} />
              </label>
              <label>Date of birth
                <input type="date" value={draft.dob}
                  onChange={(e) => setDraft((d) => ({ ...d, dob: e.target.value }))} />
              </label>
            </div>
            <label>Status message
              <input value={draft.message} maxLength={80} placeholder="e.g. In a meeting until 4"
                onChange={(e) => setDraft((d) => ({ ...d, message: e.target.value }))} />
            </label>
            <label>Profile picture
              <input type="file" accept="image/*" onChange={(e) => {
                const file = e.target.files?.[0];
                if (!file) return;
                const reader = new FileReader();
                reader.onload = () => {
                  const img = new Image();
                  img.onload = () => {
                    const canvas = document.createElement("canvas");
                    canvas.width = 96; canvas.height = 96;
                    const side = Math.min(img.width, img.height);
                    canvas.getContext("2d")?.drawImage(
                      img, (img.width - side) / 2, (img.height - side) / 2, side, side, 0, 0, 96, 96);
                    setDraft((d) => ({ ...d, picture: canvas.toDataURL("image/jpeg", 0.82) }));
                  };
                  img.src = String(reader.result ?? "");
                };
                reader.readAsDataURL(file);
              }} />
            </label>
            <div className="dp-office-row dp-profile-popup-actions">
              <button type="button" onClick={() => setEditing(false)}>Cancel</button>
              <button type="button" className="dp-ofc-primary" onClick={() => {
                save({
                  profile_name: draft.name.trim(),
                  profile_picture: draft.picture,
                  profile_company: draft.company.trim(),
                  profile_employee_code: draft.code.trim(),
                  profile_dob: draft.dob,
                  profile_status_message: draft.message.trim(),
                });
                setEditing(false);
              }}>Save profile</button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
