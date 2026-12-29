import { useEffect, useRef } from "react";
import {
  drainOfficeEvents, type LivePeerMetric, type UiSnapshotData,
} from "../daemonClient";
import {
  advanceReminder, applyOfficeEvent, dueReminder, flushOutbox, getOffice,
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
          if (notice && ev.type === "chat") {
            // Delivered receipt back to the sender only.
            const ch = String(ev.channel ?? "desk");
            void sendOffice(identityRef.current,
              { type: "chat-delivered", channel: ch, msgId: String(ev.msgId ?? "") }, [peerId]);
            if (!dndRef.current && tabRef.current !== "chat") {
              onToast("info", notice.title, notice.body);
            }
            pushAlert(notice.title, notice.body);
          } else if (notice && !dndRef.current) {
            onToast("info", notice.title, notice.body);
            pushAlert(notice.title, notice.body);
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
      pushAlert("Reminder", due.title);
      if (!dndRef.current) onToast("info", "Reminder", due.title);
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
          pushAlert("DriftPad mascot", msg);
        } else {
          void import("@tauri-apps/api/core")
            .then(({ invoke }) => invoke("show_mascot_reminder", { kind }))
            .catch(() => {});
          pushAlert("DriftPad mascot", msg);
        }
      }, minutes * 60_000));
    };
    arm(settings.health_water_minutes, "water", "Water time! Drink some water");
    arm(settings.health_stand_minutes, "stand", "Stand up and walk a little");
    arm(settings.health_stretch_minutes, "stretch", "Stretch neck, shoulders and back");
    return () => timers.forEach((t) => window.clearInterval(t));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [healthKey]);

  // Focus timer completion (endsAt persisted in the store).
  useEffect(() => {
    const tick = () => {
      const ends = getOffice().focusEndsAt;
      if (ends && ends <= Date.now()) {
        updateOffice((s) => ({ ...s, focusEndsAt: null }));
        pushAlert("Focus done", "Take a break");
        if (!dndRef.current) onToast("info", "Focus done", "Take a break");
      }
    };
    const id = window.setInterval(tick, 1000);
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

  return null;
}
