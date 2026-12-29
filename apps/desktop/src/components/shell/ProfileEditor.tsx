import { useEffect, useRef, useState } from "react";
import { Mascot } from "../ui/Mascot";

export interface ProfileDraft {
  name: string;
  picture: string;
  company: string;
  code: string;
  dob: string;
  message: string;
  presence: "online" | "away" | "busy";
}

const PRESENCE_LABEL = { online: "Available", away: "Away", busy: "Busy" } as const;

function initialsOf(name: string) {
  return name.split(/\s+/).filter(Boolean).map((w) => w[0]).slice(0, 2).join("").toUpperCase() || "DP";
}

/** DriftPad profile card: flat white surface, hairline border, live details. */
export function ProfileCard(props: {
  name: string;
  picture?: string;
  company?: string;
  code?: string;
  message?: string;
  presence?: "online" | "away" | "busy";
  machineName: string;
  compact?: boolean;
  onEditPhoto?: () => void;
}) {
  const displayName = props.name.trim() || props.machineName;
  const meta = [props.company?.trim(), props.code?.trim()].filter(Boolean).join(" · ");
  return (
    <div className={`dp-pcard${props.compact ? " dp-pcard--compact" : ""}`}>
      <div className="dp-pcard-body">
        <div className="dp-pcard-avatar-wrap">
          {props.picture
            ? <img className="dp-pcard-avatar" src={props.picture} alt="" />
            : <span className="dp-pcard-avatar dp-pcard-avatar--initials">{initialsOf(displayName)}</span>}
          {props.presence
            ? <span className={`dp-pcard-presence dp-pcard-presence--${props.presence}`} aria-hidden="true" />
            : null}
          {props.onEditPhoto ? (
            <button type="button" className="dp-pcard-camera" onClick={props.onEditPhoto}
              aria-label="Change profile picture" title="Change profile picture">
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                <path d="M23 19a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4l2-3h6l2 3h4a2 2 0 0 1 2 2z" />
                <circle cx="12" cy="13" r="4" />
              </svg>
            </button>
          ) : null}
        </div>
        <div className="dp-pcard-meta">
          <strong>{displayName}</strong>
          <small>{meta || props.machineName}</small>
          {props.message?.trim()
            ? <span className="dp-pcard-status">{props.message.trim()}</span>
            : null}
        </div>
        {!props.compact
          ? <span className="dp-pcard-mascot" aria-hidden="true"><Mascot pose="connected" size={42} /></span>
          : null}
        {props.presence
          ? <span className={`dp-pcard-pill dp-pcard-pill--${props.presence}`}>{PRESENCE_LABEL[props.presence]}</span>
          : null}
      </div>
    </div>
  );
}

/**
 * Profile editor shared by the header menu and Settings, in the
 * regular DriftPad look: live profile-card preview on top (updates
 * as you type), compact field rows below. Every field optional.
 */
export function ProfileEditor(props: {
  initial: ProfileDraft;
  machineName: string;
  showPresence?: boolean;
  onCancel: () => void;
  onSave: (draft: ProfileDraft) => void;
}) {
  const [draft, setDraft] = useState<ProfileDraft>(props.initial);
  const fileRef = useRef<HTMLInputElement>(null);
  const set = (patch: Partial<ProfileDraft>) => setDraft((d) => ({ ...d, ...patch }));

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") props.onCancel(); };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [props]);

  const pickPicture = (file: File | undefined) => {
    if (!file) return;
    const reader = new FileReader();
    reader.onload = () => {
      const img = new Image();
      img.onload = () => {
        const canvas = document.createElement("canvas");
        canvas.width = 160; canvas.height = 160;
        const side = Math.min(img.width, img.height);
        canvas.getContext("2d")?.drawImage(
          img, (img.width - side) / 2, (img.height - side) / 2, side, side, 0, 0, 160, 160);
        set({ picture: canvas.toDataURL("image/jpeg", 0.85) });
      };
      img.src = String(reader.result ?? "");
    };
    reader.readAsDataURL(file);
  };

  return (
    <div className="dp-profile-overlay" role="dialog" aria-modal="true" aria-label="Edit profile"
      onMouseDown={(e) => { if (e.target === e.currentTarget) props.onCancel(); }}>
      <div className="dp-profile-popup dp-profile-popup--card">
        <div className="dp-profile-card-head">
          <div>
            <h3>Edit profile</h3>
            <p>Preview updates as you type. Every field is optional.</p>
          </div>
          <button type="button" className="dp-profile-close" onClick={props.onCancel} aria-label="Close">×</button>
        </div>

        <ProfileCard
          name={draft.name}
          picture={draft.picture}
          company={draft.company}
          code={draft.code}
          message={draft.message}
          presence={draft.presence}
          machineName={props.machineName}
          onEditPhoto={() => fileRef.current?.click()}
        />
        <input ref={fileRef} type="file" accept="image/*" hidden
          onChange={(e) => { pickPicture(e.target.files?.[0]); e.target.value = ""; }} />
        <div className="dp-profile-photo-actions">
          <button type="button" onClick={() => fileRef.current?.click()}>
            {draft.picture ? "Change photo" : "Add photo"}
          </button>
          {draft.picture
            ? <button type="button" className="danger" onClick={() => set({ picture: "" })}>Remove photo</button>
            : null}
        </div>

        <div className="dp-profile-fields">
          <label>Name
            <input autoFocus value={draft.name} maxLength={48} placeholder={props.machineName}
              onChange={(e) => set({ name: e.target.value })} />
          </label>
          <label>Status message
            <input value={draft.message} maxLength={80} placeholder="e.g. In a meeting until 4"
              onChange={(e) => set({ message: e.target.value })} />
            <small className="dp-profile-count">{draft.message.length}/80</small>
          </label>
          <label>Company
            <input value={draft.company} maxLength={64} placeholder="Company name"
              onChange={(e) => set({ company: e.target.value })} />
          </label>
          <div className="dp-profile-popup-grid">
            <label>Employee code
              <input value={draft.code} maxLength={32} placeholder="EMP-0000"
                onChange={(e) => set({ code: e.target.value })} />
            </label>
            <label>Date of birth
              <input type="date" value={draft.dob}
                onChange={(e) => set({ dob: e.target.value })} />
            </label>
          </div>
          {props.showPresence ? (
            <label>Presence
              <select value={draft.presence}
                onChange={(e) => set({ presence: e.target.value as ProfileDraft["presence"] })}>
                <option value="online">Available</option>
                <option value="away">Away</option>
                <option value="busy">Busy</option>
              </select>
            </label>
          ) : null}
        </div>

        <div className="dp-profile-popup-actions">
          <button type="button" className="dp-profile-cancel" onClick={props.onCancel}>Cancel</button>
          <button type="button" className="dp-profile-save" onClick={() => props.onSave({
            ...draft,
            name: draft.name.trim(),
            company: draft.company.trim(),
            code: draft.code.trim(),
            message: draft.message.trim(),
          })}>Save profile</button>
        </div>
      </div>
    </div>
  );
}
