import { useCallback, useEffect, useRef, useState } from "react";
import { Mascot } from "./ui/Mascot";
import { playReminderChime } from "./reminderSound";
import {
  drainOfficeEvents, openJoinUrl, type LivePeerMetric, type UiSnapshotData,
} from "../daemonClient";
import {
  advanceReminder, applyOfficeEvent, dueReminder, flushOutbox, getOffice, inboundChannel,
  identityFor, pushAlert, sendOffice, updateOffice,
} from "../pages/officeStore";

/**
 * App-level Work Desk engine (mounted once in the main window):
 * the single inbox drain, presence announce, offline outbox
 * flush, reminder + health + focus timers and clipboard capture.
 * Because it lives above the pages, events and reminders work on
 * every tab and while the window is minimised — nothing depends
 * on Chat or Work Desk being open.
 */
export function OfficeEngine(props: {
  snapshot: UiSnapshotData;
  liveMetrics: LivePeerMetric[];
  activeTab: string;
  onToast: (kind: "info" | "warn" | "error", title: string, body?: string) => void;
}) {
  const { snapshot, liveMetrics, activeTab, onToast } = props;
  const settings = snapshot.config.settings;
  const identity = identityFor(snapshot);
  const identityRef = useRef(identity);
  identityRef.current = identity;
  const dndRef = useRef(false);
  dndRef.current = settings.dnd_enabled ?? false;
  const tabRef = useRef(activeTab);
  tabRef.current = activeTab;
  // Persistent reminder alerts: stay on screen (animated mascot
  // card) with a repeating chime until Dismiss or Snooze.
  const [alerts, setAlerts] = useState<Array<{ id: string; title: string; body: string; pose?: "water" | "stand" | "stretch" | "approval"; link?: string }>>([]);
  const showAlert = useCallback((title: string, body: string, pose?: "water" | "stand" | "stretch" | "approval", link?: string) => {
    const id = `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
    setAlerts((prev) => [...prev.filter((a) => a.title !== title || a.body !== body), { id, title, body, pose, link }]);
    if (!dndRef.current) playReminderChime();
  }, []);
  const showAlertRef = useRef(showAlert);
  showAlertRef.current = showAlert;
  // Repeat the chime while any alert is undismissed (DND = silent).
  useEffect(() => {
    if (!alerts.length) return;
    const id = window.setInterval(() => {
      if (!dndRef.current) playReminderChime();
    }, 10_000);
    return () => window.clearInterval(id);
  }, [alerts.length]);
  const connectedIds = liveMetrics.filter((m) => m.connected).map((m) => m.peer_id_hex);
  const connectedKey = connectedIds.join(",");

  // Single inbox drain -> central store.
  useEffect(() => {
    let active = true;
    const poll = async () => {
      const events = await drainOfficeEvents();
      if (!active) return;
      for (const [peerId, json] of events) {
        try {
          const ev = JSON.parse(json) as Record<string, unknown>;
          if (ev.type === "music") {
            void import("@tauri-apps/api/core")
              .then(({ invoke }) => invoke("media_control", { action: String(ev.action ?? "") }))
              .catch(() => {});
            continue;
          }
          const notice = applyOfficeEvent(peerId, ev, identityRef.current);
          if (ev.type === "chat" && inboundChannel(ev.channel, peerId, identityRef.current.myId)) {
            // Delivered receipt back to the sender only — also for a
            // duplicate desk copy, so the sender's ticks are honest.
            const ch = String(ev.channel ?? "desk");
            void sendOffice(identityRef.current,
              { type: "chat-delivered", channel: ch, msgId: String(ev.msgId ?? "") }, [peerId]);
          }
          if (notice && ev.type === "chat") {
            if (!dndRef.current && tabRef.current !== "chat") {
              onToast("info", notice.title, notice.body);
            }
            // Chat lands in the notification center like everything
            // else; the bell dedupes by message id, and reading the
            // channel marks this alert read automatically.
            pushAlert(notice.title, notice.body,
              { kind: notice.kind, channel: notice.channel, refId: notice.refId });
          } else if (notice) {
            // DND silences the toast only — the notification still
            // lands in the bell count and the overlay.
            if (!dndRef.current) onToast("info", notice.title, notice.body);
            pushAlert(notice.title, notice.body,
              { kind: notice.kind, channel: notice.channel, refId: notice.refId, link: notice.link });
          }
        } catch { /* malformed peer event ignored */ }
      }
    };
    const id = window.setInterval(() => void poll(), 1500);
    void poll();
    return () => { active = false; window.clearInterval(id); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Presence announce: on identity/status change, when a peer
  // connects, and every 30s so late joiners learn our status.
  const presenceKey = `${identity.myId}|${identity.myName}|${settings.presence_status ?? "online"}|${settings.dnd_enabled}|${settings.profile_picture ?? ""}|${connectedKey}`;
  useEffect(() => {
    const announce = () => void sendOffice(identityRef.current, {
      type: "presence",
      name: identityRef.current.myName,
      status: dndRef.current ? "busy" : (settings.presence_status ?? "online"),
      picture: settings.profile_picture ?? "",
    }, null);
    announce();
    const id = window.setInterval(announce, 30_000);
    return () => window.clearInterval(id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [presenceKey]);

  // Flush offline-queued events when peers (re)connect.
  useEffect(() => {
    if (connectedIds.length) void flushOutbox(connectedIds);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [connectedKey]);

  // Reminder engine (app-level): due reminders fire on any tab.
  useEffect(() => {
    const tick = () => {
      const due = dueReminder(getOffice(), Date.now());
      if (!due) return;
      updateOffice((s) => ({
        ...s,
        reminders: s.reminders.map((r) => r.id === due.id ? advanceReminder(r, Date.now()) : r),
      }));
      pushAlert("Reminder", due.title, { kind: "reminder", refId: `reminder:${due.id}:${due.snoozeUntil ?? due.at}`, link: due.link });
      const pose = due.kind === "water" || due.kind === "stand" || due.kind === "stretch" ? due.kind : undefined;
      showAlertRef.current(due.title, due.description || "Reminder", pose, due.link);
    };
    const id = window.setInterval(tick, 15_000);
    tick();
    return () => window.clearInterval(id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Health reminders: one timer source. Island on -> island
  // notice; island off -> mascot walk-in. DND silences both.
  const islandOn = settings.drift_island_enabled ?? true;
  const healthKey = `${islandOn}|${settings.health_water_minutes}|${settings.health_stand_minutes}|${settings.health_stretch_minutes}`;
  useEffect(() => {
    const timers: number[] = [];
    const arm = (minutes: number | undefined, kind: string, msg: string) => {
      if (!minutes || minutes <= 0) return;
      timers.push(window.setInterval(() => {
        if (dndRef.current) return;
        if (islandOn) {
          pushAlert("DriftPad mascot", msg, { kind: "health", refId: `health:${kind}:${Math.floor(Date.now() / 60000)}` });
          showAlertRef.current(msg, "From your DriftPad mascot", kind as "water" | "stand" | "stretch");
        } else {
          void import("@tauri-apps/api/core")
            .then(({ invoke }) => invoke("show_mascot_reminder", { kind }))
            .catch(() => {});
          pushAlert("DriftPad mascot", msg, { kind: "health", refId: `health:${kind}:${Math.floor(Date.now() / 60000)}` });
        }
      }, minutes * 60_000));
    };
    arm(settings.health_water_minutes, "water", "Water time! Drink some water");
    arm(settings.health_stand_minutes, "stand", "Stand up and walk a little");
    arm(settings.health_stretch_minutes, "stretch", "Stretch neck, shoulders and back");
    return () => timers.forEach((t) => window.clearInterval(t));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [healthKey]);

  // Tasks due today / overdue land in the notification center
  // once per task per day (deduped by refId), on any tab.
  useEffect(() => {
    const tick = () => {
      const now = new Date();
      const today = `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, "0")}-${String(now.getDate()).padStart(2, "0")}`;
      for (const t of getOffice().tasks) {
        if (t.done || !t.due || t.due > today) continue;
        pushAlert(t.due < today ? "Task overdue" : "Task due today", t.title,
          { kind: "task", refId: `task-due:${t.id}:${today}` });
      }
      // Meetings starting within 10 min (incl. invites we accepted
      // without a local reminder) notify once, with Join link.
      for (const m of getOffice().meetings ?? []) {
        if (m.status === "cancelled" || m.status === "declined") continue;
        const start = new Date(m.startAt).getTime();
        if (start > Date.now() && start - Date.now() <= 10 * 60000) {
          pushAlert("Meeting starting soon", m.title,
            { kind: "meeting", refId: `meeting-soon:${m.id}:${m.startAt}`, link: m.link });
        }
      }
    };
    const id = window.setInterval(tick, 60_000);
    tick();
    return () => window.clearInterval(id);
  }, []);

  // Focus timer completion (endsAt persisted in the store).
  useEffect(() => {
    const tick = () => {
      const ends = getOffice().focusEndsAt;
      if (ends && ends <= Date.now()) {
        updateOffice((s) => ({ ...s, focusEndsAt: null }));
        pushAlert("Focus done", "Take a break", { kind: "focus", refId: `focus:${ends}` });
        showAlertRef.current("Focus done", "Take a break");
      }
    };
    const id = window.setInterval(tick, 5000); // idle-light focus check
    return () => window.clearInterval(id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Automatic clipboard history: capture copies made in this app
  // and, where the platform allows reading, clipboard changes on
  // window focus. Manual Capture remains as a fallback.
  useEffect(() => {
    const remember = (text: string) => {
      const t = text.trim();
      if (!t || t.length > 4000) return;
      updateOffice((s) => s.clipboardHistory[0] === t ? s
        : { ...s, clipboardHistory: [t, ...s.clipboardHistory.filter((c) => c !== t)].slice(0, 20) });
    };
    const onCopy = () => {
      const sel = window.getSelection()?.toString() ?? "";
      if (sel) remember(sel);
    };
    const onFocus = () => {
      void navigator.clipboard?.readText().then(remember).catch(() => {});
    };
    document.addEventListener("copy", onCopy);
    window.addEventListener("focus", onFocus);
    return () => {
      document.removeEventListener("copy", onCopy);
      window.removeEventListener("focus", onFocus);
    };
  }, []);

  if (!alerts.length) return null;
  return (
    <div className="dp-reminder-stack" role="alertdialog" aria-label="Reminder">
      {alerts.map((a) => (
        <div key={a.id} className="dp-reminder-card">
          <span className="dp-reminder-mascot"><Mascot pose={a.pose ?? "approval"} size={54} /></span>
          <span className="dp-reminder-text">
            <strong>{a.title}</strong>
            <small>{a.body}</small>
          </span>
          <span className="dp-reminder-actions">
            <button type="button" onClick={() => {
              setAlerts((prev) => prev.filter((x) => x.id !== a.id));
              window.setTimeout(() => showAlertRef.current(a.title, a.body, a.pose, a.link), 10 * 60_000);
            }}>Snooze 10m</button>
            {a.link && <button type="button" className="dp-ofc-primary dp-reminder-join" onClick={() => void openJoinUrl(a.link!)}>Join</button>}
            <button type="button" className="dp-ofc-primary" onClick={() =>
              setAlerts((prev) => prev.filter((x) => x.id !== a.id))}>Dismiss</button>
          </span>
        </div>
      ))}
    </div>
  );
}
