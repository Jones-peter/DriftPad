import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  drainOfficeEvents,
  sendOfficeEvent,
  type DaemonPersistentConfig,
  type LivePeerMetric,
  type UiSnapshotData,
} from "../daemonClient";
import { Mascot } from "../components/ui/Mascot";

/**
 * Local Office: friendly systems (paired once, remembered — no
 * daily re-pairing) chat, share status/tasks/board/polls over the
 * already-approved session's office lane. Private notes/tasks,
 * reminders, calendar, health, focus and clipboard history stay
 * on this system (localStorage) unless explicitly shared.
 */

interface ChatMsg { id: string; from: string; text: string; at: number; mine?: boolean }
interface Task { id: string; title: string; done: boolean; shared?: boolean; owner?: string }
interface Reminder { id: string; title: string; at: string }
interface CalEvent { id: string; title: string; date: string }
interface Presence { name: string; status: string; picture?: string }

interface OfficeState {
  chat: ChatMsg[];
  notes: string;
  tasks: Task[];
  reminders: Reminder[];
  events: CalEvent[];
  board: string;
  poll: { question: string; options: string[]; votes: Record<string, number>; myVote?: string } | null;
  clipboardHistory: string[];
}

const KEY = "driftpad.office.v1";
const empty: OfficeState = { chat: [], notes: "", tasks: [], reminders: [], events: [], board: "", poll: null, clipboardHistory: [] };

function load(): OfficeState {
  try {
    const raw = localStorage.getItem(KEY);
    if (raw) return { ...empty, ...(JSON.parse(raw) as OfficeState) };
  } catch { /* fresh */ }
  return empty;
}
const uid = () => Math.random().toString(36).slice(2, 10);

export function OfficePage(props: {
  snapshot: UiSnapshotData;
  liveMetrics: LivePeerMetric[];
  onUpdateConfig: (u: (p: DaemonPersistentConfig) => DaemonPersistentConfig) => void;
  onToast: (kind: "info" | "warn" | "error", title: string, body?: string) => void;
}) {
  const { snapshot, liveMetrics, onUpdateConfig, onToast } = props;
  const settings = snapshot.config.settings;
  const myName = settings.profile_name?.trim() || snapshot.config.machine_name;
  const [state, setState] = useState<OfficeState>(load);
  const [presence, setPresence] = useState<Record<string, Presence>>({});
  const [chatText, setChatText] = useState("");
  const [taskText, setTaskText] = useState("");
  const [taskShared, setTaskShared] = useState(false);
  const [reminderText, setReminderText] = useState("");
  const [reminderAt, setReminderAt] = useState("");
  const [eventText, setEventText] = useState("");
  const [eventDate, setEventDate] = useState("");
  const [pollQ, setPollQ] = useState("");
  const [health, setHealth] = useState<string | null>(null);
  const [focusLeft, setFocusLeft] = useState<number | null>(null);
  const stateRef = useRef(state);
  stateRef.current = state;

  useEffect(() => {
    try { localStorage.setItem(KEY, JSON.stringify(state)); } catch { /* full */ }
  }, [state]);

  const connected = useMemo(
    () => liveMetrics.filter((m) => m.connected),
    [liveMetrics],
  );

  const send = useCallback(
    (event: Record<string, unknown>) => {
      void sendOfficeEvent(JSON.stringify({ ...event, fromName: myName, at: Date.now() }));
    },
    [myName],
  );

  // Presence announce on mount + status/profile change.
  useEffect(() => {
    send({
      type: "presence",
      name: myName,
      status: settings.dnd_enabled ? "busy" : (settings.presence_status ?? "online"),
      picture: settings.profile_picture ?? "",
    });
  }, [send, myName, settings.presence_status, settings.dnd_enabled, settings.profile_picture]);

  // Inbound office events.
  useEffect(() => {
    let active = true;
    const poll = async () => {
      const events = await drainOfficeEvents();
      if (!active) return;
      for (const [peerId, json] of events) {
        try {
          const ev = JSON.parse(json) as Record<string, unknown>;
          const from = String(ev.fromName ?? "System");
          if (ev.type === "chat") {
            setState((s) => ({ ...s, chat: [...s.chat.slice(-199), { id: uid(), from, text: String(ev.text ?? ""), at: Number(ev.at ?? Date.now()) }] }));
            if (!settings.dnd_enabled) onToast("info", `${from}`, String(ev.text ?? ""));
          } else if (ev.type === "presence") {
            setPresence((p) => ({ ...p, [peerId]: { name: String(ev.name ?? from), status: String(ev.status ?? "online"), picture: String(ev.picture ?? "") } }));
          } else if (ev.type === "shared-task") {
            const task = ev.task as Task;
            setState((s) => s.tasks.some((t) => t.id === task.id)
              ? { ...s, tasks: s.tasks.map((t) => (t.id === task.id ? { ...task, shared: true } : t)) }
              : { ...s, tasks: [...s.tasks, { ...task, shared: true }] });
          } else if (ev.type === "board") {
            setState((s) => ({ ...s, board: String(ev.text ?? "") }));
          } else if (ev.type === "poll") {
            setState((s) => ({ ...s, poll: { question: String(ev.question ?? ""), options: (ev.options as string[]) ?? [], votes: {} } }));
          } else if (ev.type === "poll-vote") {
            setState((s) => s.poll ? { ...s, poll: { ...s.poll, votes: { ...s.poll.votes, [String(ev.option)]: (s.poll.votes[String(ev.option)] ?? 0) + 1 } } } : s);
          } else if (ev.type === "music") {
            void import("@tauri-apps/api/core")
              .then(({ invoke }) => invoke("media_control", { action: String(ev.action ?? "") }))
              .catch(() => {});
          }
        } catch { /* malformed peer event ignored */ }
      }
    };
    const id = window.setInterval(() => void poll(), 1500);
    void poll();
    return () => { active = false; window.clearInterval(id); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [settings.dnd_enabled]);

  // Health reminders (water / stand) with mascot banner.
  useEffect(() => {
    const timers: number[] = [];
    const arm = (minutes: number | undefined, msg: string) => {
      if (!minutes || minutes <= 0) return;
      timers.push(window.setInterval(() => {
        setHealth(msg);
        if (!settings.dnd_enabled) onToast("info", "DriftPad mascot", msg);
      }, minutes * 60_000));
    };
    arm(settings.health_water_minutes, "Water time! Drink some water 💧");
    arm(settings.health_stand_minutes, "Stand up and stretch a little 🚶");
    return () => timers.forEach((t) => window.clearInterval(t));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [settings.health_water_minutes, settings.health_stand_minutes, settings.dnd_enabled]);

  // Focus timer countdown.
  useEffect(() => {
    if (focusLeft === null) return;
    if (focusLeft <= 0) { setHealth("Focus done! Take a break 🎉"); setFocusLeft(null); return; }
    const id = window.setTimeout(() => setFocusLeft((v) => (v === null ? null : v - 1)), 1000);
    return () => window.clearTimeout(id);
  }, [focusLeft]);

  const setStatus = (status: "online" | "away" | "busy") =>
    onUpdateConfig((cfg) => ({ ...cfg, settings: { ...cfg.settings, presence_status: status } }));

  const sendChat = () => {
    const text = chatText.trim();
    if (!text) return;
    setChatText("");
    setState((s) => ({ ...s, chat: [...s.chat.slice(-199), { id: uid(), from: myName, text, at: Date.now(), mine: true }] }));
    send({ type: "chat", text });
  };

  const addTask = () => {
    const title = taskText.trim();
    if (!title) return;
    setTaskText("");
    const task: Task = { id: uid(), title, done: false, shared: taskShared, owner: myName };
    setState((s) => ({ ...s, tasks: [...s.tasks, task] }));
    if (taskShared) send({ type: "shared-task", task });
  };

  const toggleTask = (task: Task) => {
    const next = { ...task, done: !task.done };
    setState((s) => ({ ...s, tasks: s.tasks.map((t) => (t.id === task.id ? next : t)) }));
    if (task.shared) send({ type: "shared-task", task: next });
  };

  const music = (action: string, toPeers: boolean) => {
    if (toPeers) send({ type: "music", action });
    else void import("@tauri-apps/api/core")
      .then(({ invoke }) => invoke("media_control", { action }))
      .catch((e) => onToast("warn", "Music", String(e)));
  };

  const captureClipboard = async () => {
    try {
      const text = await navigator.clipboard.readText();
      if (text) setState((s) => ({ ...s, clipboardHistory: [text, ...s.clipboardHistory.filter((c) => c !== text)].slice(0, 20) }));
    } catch { onToast("warn", "Clipboard", "Clipboard read not allowed here."); }
  };

  return (
    <div className="dp-office">
      <header className="dp-office-head">
        <div>
          <h2>Local Office</h2>
          <p>Friendly systems pair once and are remembered — chat, status and shared work ride the approved session. No daily re-connect.</p>
        </div>
        <div className="dp-office-presence">
          {settings.profile_picture
            ? <img className="dp-avatar" src={settings.profile_picture} alt="" />
            : <span className="dp-avatar dp-avatar--initial">{myName.slice(0, 1).toUpperCase()}</span>}
          <div>
            <strong>{myName}</strong>
            <div className="dp-office-statusrow">
              {(["online", "away", "busy"] as const).map((st) => (
                <button key={st} type="button" className={settings.presence_status === st ? "on" : ""} onClick={() => setStatus(st)}>
                  <i className={`dp-presence-dot dp-presence-dot--${st}`} />{st}
                </button>
              ))}
              <label className="dp-office-dnd">
                <input type="checkbox" checked={settings.dnd_enabled ?? false}
                  onChange={(e) => onUpdateConfig((cfg) => ({ ...cfg, settings: { ...cfg.settings, dnd_enabled: e.target.checked } }))} />
                Do not disturb
              </label>
            </div>
          </div>
        </div>
      </header>

      {health && (
        <div className="dp-health-banner" role="status">
          <Mascot pose="idle" size={44} />
          <span>{health}</span>
          <button type="button" onClick={() => setHealth(null)}>Done</button>
        </div>
      )}

      <section className="dp-office-card">
        <h3>People</h3>
        {connected.length === 0 && <p className="dp-office-empty">No system connected yet. Connect once from Home — friendly systems stay paired.</p>}
        <ul className="dp-office-people">
          {connected.map((m) => {
            const p = presence[m.peer_id_hex];
            return (
              <li key={m.peer_id_hex}>
                {p?.picture ? <img className="dp-avatar" src={p.picture} alt="" /> : <span className="dp-avatar dp-avatar--initial">{(p?.name ?? m.display_name ?? "S").slice(0, 1)}</span>}
                <span>{p?.name ?? m.display_name ?? "System"}</span>
                <i className={`dp-presence-dot dp-presence-dot--${p?.status ?? "online"}`} />
                <small>{p?.status ?? "online"}</small>
              </li>
            );
          })}
        </ul>
      </section>

      <div className="dp-office-grid">
        <section className="dp-office-card">
          <h3>Chat</h3>
          <div className="dp-chat-log">
            {state.chat.length === 0 && <p className="dp-office-empty">Say hi to your desk 👋</p>}
            {state.chat.map((m) => (
              <div key={m.id} className={m.mine ? "dp-chat dp-chat--mine" : "dp-chat"}>
                <small>{m.from}</small><span>{m.text}</span>
              </div>
            ))}
          </div>
          <div className="dp-office-row">
            <input value={chatText} onChange={(e) => setChatText(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && sendChat()} placeholder="Message connected systems…" />
            <button type="button" onClick={sendChat}>Send</button>
          </div>
        </section>

        <section className="dp-office-card">
          <h3>Tasks</h3>
          <ul className="dp-office-list">
            {state.tasks.map((t) => (
              <li key={t.id}>
                <label><input type="checkbox" checked={t.done} onChange={() => toggleTask(t)} />
                  <span className={t.done ? "done" : ""}>{t.title}</span></label>
                <small>{t.shared ? `shared${t.owner ? ` · ${t.owner}` : ""}` : "private"}</small>
              </li>
            ))}
          </ul>
          <div className="dp-office-row">
            <input value={taskText} onChange={(e) => setTaskText(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && addTask()} placeholder="New task…" />
            <label><input type="checkbox" checked={taskShared} onChange={(e) => setTaskShared(e.target.checked)} /> Shared</label>
            <button type="button" onClick={addTask}>Add</button>
          </div>
          <h4>Notes (private)</h4>
          <textarea value={state.notes} rows={4} placeholder="Private notes stay on this system…"
            onChange={(e) => setState((s) => ({ ...s, notes: e.target.value }))} />
        </section>

        <section className="dp-office-card">
          <h3>Reminders & calendar</h3>
          <ul className="dp-office-list">
            {state.reminders.map((r) => <li key={r.id}><span>⏰ {r.title}</span><small>{r.at}</small></li>)}
            {state.events.map((e) => <li key={e.id}><span>📅 {e.title}</span><small>{e.date}</small></li>)}
          </ul>
          <div className="dp-office-row">
            <input value={reminderText} onChange={(e) => setReminderText(e.target.value)} placeholder="Reminder…" />
            <input type="datetime-local" value={reminderAt} onChange={(e) => setReminderAt(e.target.value)} />
            <button type="button" onClick={() => { if (reminderText.trim()) { setState((s) => ({ ...s, reminders: [...s.reminders, { id: uid(), title: reminderText.trim(), at: reminderAt }] })); setReminderText(""); } }}>Add</button>
          </div>
          <div className="dp-office-row">
            <input value={eventText} onChange={(e) => setEventText(e.target.value)} placeholder="Calendar event…" />
            <input type="date" value={eventDate} onChange={(e) => setEventDate(e.target.value)} />
            <button type="button" onClick={() => { if (eventText.trim()) { setState((s) => ({ ...s, events: [...s.events, { id: uid(), title: eventText.trim(), date: eventDate }] })); setEventText(""); } }}>Add</button>
          </div>
          <h4>Health</h4>
          <p className="dp-office-empty">Water every {settings.health_water_minutes ?? 60} min · stand every {settings.health_stand_minutes ?? 45} min (Settings → Profile & office). Mascot reminds you in the notch and here.</p>
        </section>

        <section className="dp-office-card">
          <h3>Focus & music</h3>
          <div className="dp-office-row">
            {[15, 25, 50].map((m) => (
              <button key={m} type="button" onClick={() => setFocusLeft(m * 60)}>{m} min focus</button>
            ))}
            {focusLeft !== null && <strong>{Math.floor(focusLeft / 60)}:{String(focusLeft % 60).padStart(2, "0")}</strong>}
          </div>
          <div className="dp-office-row">
            <button type="button" onClick={() => music("prev", false)}>⏮</button>
            <button type="button" onClick={() => music("play_pause", false)}>⏯ This system</button>
            <button type="button" onClick={() => music("next", false)}>⏭</button>
            <button type="button" onClick={() => music("play_pause", true)}>⏯ Connected systems</button>
            <button type="button" onClick={() => music("volume_down", false)}>🔉</button>
            <button type="button" onClick={() => music("volume_up", false)}>🔊</button>
          </div>
          <h4>Clipboard history</h4>
          <button type="button" onClick={() => void captureClipboard()}>Save current clipboard</button>
          <ul className="dp-office-list">
            {state.clipboardHistory.map((c, i) => (
              <li key={i}><span className="dp-clip-text">{c.slice(0, 80)}</span>
                <button type="button" onClick={() => void navigator.clipboard.writeText(c).catch(() => {})}>Copy</button></li>
            ))}
          </ul>
        </section>

        <section className="dp-office-card">
          <h3>Team board</h3>
          <textarea value={state.board} rows={4} placeholder="Announcement for the desk…"
            onChange={(e) => setState((s) => ({ ...s, board: e.target.value }))} />
          <button type="button" onClick={() => send({ type: "board", text: state.board })}>Share to desk</button>
          <h4>Quick poll</h4>
          {state.poll ? (
            <div>
              <strong>{state.poll.question}</strong>
              {state.poll.options.map((o) => (
                <div key={o} className="dp-office-row">
                  <button type="button" disabled={Boolean(state.poll?.myVote)}
                    onClick={() => { setState((s) => s.poll ? { ...s, poll: { ...s.poll, myVote: o, votes: { ...s.poll.votes, [o]: (s.poll.votes[o] ?? 0) + 1 } } } : s); send({ type: "poll-vote", option: o }); }}>
                    {o}
                  </button>
                  <span>{state.poll?.votes[o] ?? 0} votes</span>
                </div>
              ))}
            </div>
          ) : <p className="dp-office-empty">No poll yet.</p>}
          <div className="dp-office-row">
            <input value={pollQ} onChange={(e) => setPollQ(e.target.value)} placeholder="Poll question (Yes/No)…" />
            <button type="button" onClick={() => {
              const q = pollQ.trim(); if (!q) return; setPollQ("");
              setState((s) => ({ ...s, poll: { question: q, options: ["Yes", "No"], votes: {} } }));
              send({ type: "poll", question: q, options: ["Yes", "No"] });
            }}>Start poll</button>
          </div>
        </section>
      </div>
    </div>
  );
}
