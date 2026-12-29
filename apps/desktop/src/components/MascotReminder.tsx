import { useEffect, useState } from "react";
import { Mascot } from "./ui/Mascot";
import { ActivityIcon, DropletIcon, WalkIcon } from "./ui/Icons";

const COPY = {
  water: { title: "Water time", body: "Drink some water.", icon: <DropletIcon size={18} />, pose: "idle" as const },
  stand: { title: "Stand up", body: "Walk a little, then come back fresh.", icon: <WalkIcon size={18} />, pose: "connected" as const },
  stretch: { title: "Stretch time", body: "Neck, shoulders and back.", icon: <ActivityIcon size={18} />, pose: "success" as const },
};

/** Walk-in mascot reminder (?mascotReminder=water|stand|stretch).
 *  Used when Drift Island (notch) is off: the mascot walks in from
 *  the side, shows the reminder, then walks away and the window
 *  closes. Non-focusable overlay; never steals keystrokes. */
export function MascotReminder() {
  const kind = new URLSearchParams(window.location.search).get("mascotReminder");
  const copy = COPY[kind as keyof typeof COPY] ?? COPY.water;
  const [leaving, setLeaving] = useState(false);
  useEffect(() => {
    document.documentElement.classList.add("dp-island-window");
    const leave = window.setTimeout(() => setLeaving(true), 7000);
    const close = window.setTimeout(() => {
      void import("@tauri-apps/api/core")
        .then(({ invoke }) => invoke("mascot_reminder_close")).catch(() => {});
    }, 8200);
    return () => { window.clearTimeout(leave); window.clearTimeout(close);
      document.documentElement.classList.remove("dp-island-window"); };
  }, []);
  return (
    <div className={`dp-mascot-walkin${leaving ? " leaving" : ""}`} role="status" aria-label={`${copy.title}. ${copy.body}`}>
      <div className="dp-mascot-bubble">
        <span className="dp-mascot-bubble-icon">{copy.icon}</span>
        <span><strong>{copy.title}</strong><small>{copy.body}</small></span>
      </div>
      <div className="dp-mascot-walker"><Mascot pose={copy.pose} size={92} /></div>
    </div>
  );
}
