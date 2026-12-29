import { useEffect, useState } from "react";
import { Mascot } from "./ui/Mascot";
import { ActivityIcon, DropletIcon, WalkIcon } from "./ui/Icons";
import { playReminderChime } from "./reminderSound";

const COPY = {
  water: { title: "Water time", body: "Drink some water.", icon: <DropletIcon size={18} />, pose: "water" as const },
  stand: { title: "Stand up", body: "Walk a little, then come back fresh.", icon: <WalkIcon size={18} />, pose: "stand" as const },
  stretch: { title: "Stretch time", body: "Neck, shoulders and back.", icon: <ActivityIcon size={18} />, pose: "stretch" as const },
};

/** Walk-in mascot reminder (?mascotReminder=water|stand|stretch).
 *  Used when Drift Island (notch) is off: the mascot walks in from
 *  the side and STAYS, chiming gently, until Dismiss is clicked —
 *  it never auto-leaves. Non-focusable overlay; no keystroke steal. */
export function MascotReminder() {
  const kind = new URLSearchParams(window.location.search).get("mascotReminder");
  const copy = COPY[kind as keyof typeof COPY] ?? COPY.water;
  const [leaving, setLeaving] = useState(false);
  useEffect(() => {
    document.documentElement.classList.add("dp-island-window");
    playReminderChime();
    const chime = window.setInterval(playReminderChime, 10_000);
    return () => {
      window.clearInterval(chime);
      document.documentElement.classList.remove("dp-island-window");
    };
  }, []);
  const dismiss = () => {
    setLeaving(true);
    window.setTimeout(() => {
      void import("@tauri-apps/api/core")
        .then(({ invoke }) => invoke("mascot_reminder_close")).catch(() => {});
    }, 850);
  };
  return (
    <div className={`dp-mascot-walkin${leaving ? " leaving" : ""}`} role="alertdialog" aria-label={`${copy.title}. ${copy.body}`}>
      <div className="dp-mascot-bubble">
        <span className="dp-mascot-bubble-icon">{copy.icon}</span>
        <span>
          <strong>{copy.title}</strong>
          <small>{copy.body}</small>
          <button type="button" className="dp-mascot-dismiss" onClick={dismiss}>Dismiss</button>
        </span>
      </div>
      <div className="dp-mascot-walker"><Mascot pose={copy.pose} size={92} /></div>
    </div>
  );
}
