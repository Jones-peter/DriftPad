import { useEffect, useRef, useState } from "react";
import { Mascot } from "./ui/Mascot";
import { CheckIcon, CloseIcon, NoteIcon } from "./ui/Icons";
import { uid, updateOffice } from "../pages/officeStore";

/** Spot quick-note window (?quicknote=1), opened from Drift Island.
 *  Saves straight into Work Desk Notes (same local store), then closes. */
export function QuickNote() {
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [saved, setSaved] = useState(false);
  const bodyRef = useRef<HTMLTextAreaElement>(null);
  useEffect(() => { bodyRef.current?.focus(); }, []);
  const close = () => void import("@tauri-apps/api/core")
    .then(({ invoke }) => invoke("quick_note_close")).catch(() => window.close());
  const save = () => {
    const text = body.trim(); const head = title.trim();
    if (!text && !head) { close(); return; }
    updateOffice((office) => ({ ...office, noteItems: [{ id: uid(), title: head || text.split("\n")[0]?.slice(0, 60) || "Quick note", body: text, updatedAt: Date.now() }, ...(office.noteItems ?? [])] }));
    setSaved(true);
    window.setTimeout(close, 650);
  };
  return (
    <div className="dp-quicknote" onKeyDown={(e) => {
      if (e.key === "Escape") close();
      if ((e.ctrlKey || e.metaKey) && e.key === "Enter") save();
    }}>
      <header>
        <span className="dp-quicknote-badge"><NoteIcon size={16} /></span>
        <div><strong>Quick note</strong><small>Saved to Work Desk Notes</small></div>
        <Mascot pose="connected" size={40} />
        <button type="button" aria-label="Close" onClick={close}><CloseIcon /></button>
      </header>
      <input value={title} onChange={(e) => setTitle(e.target.value)} placeholder="Title (optional)" />
      <textarea ref={bodyRef} value={body} onChange={(e) => setBody(e.target.value)} rows={7}
        placeholder="Type your note here..." />
      <footer>
        <small>Ctrl + Enter to save · Esc to close</small>
        <button type="button" className="dp-ofc-primary" onClick={save}>
          {saved ? <><CheckIcon /> Saved</> : "Save note"}
        </button>
      </footer>
    </div>
  );
}
