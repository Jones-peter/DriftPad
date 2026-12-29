import { useCallback, useEffect, useRef, useState } from "react";
import {
  type DaemonPersistentConfig,
  type LivePeerMetric,
  type UiSnapshotData,
} from "../daemonClient";
import { Mascot } from "../components/ui/Mascot";
import { ActivityIcon, BellIcon, BoardIcon, CalendarIcon, CheckSquareIcon, ClockIcon, CloseIcon, DropletIcon, EyeIcon, MusicIcon, NextIcon, NoteIcon, PillIcon, PinIcon, PlayPauseIcon, PlusIcon, PrevIcon, SearchIcon, TargetIcon, TrashIcon, VolumeIcon, WalkIcon } from "../components/ui/Icons";
const ReminderIcon = ({ kind, size = 16 }: { kind?: ReminderKind; size?: number }) => {
  switch (kind) {
    case "water": return <DropletIcon size={size} />;
    case "stand": return <WalkIcon size={size} />;
    case "eye": return <EyeIcon size={size} />;
    case "stretch": return <ActivityIcon size={size} />;
    case "medicine": return <PillIcon size={size} />;
    case "meeting": return <CalendarIcon size={size} />;
    case "task": return <CheckSquareIcon size={size} />;
    default: return <BellIcon size={size} />;
  }
};
import {
  buildUpcoming, identityFor, sendOffice, snoozeReminderAt, uid, updateOffice, useOfficeState,
  REMINDER_PRESETS, type Meeting, type Reminder, type ReminderKind, type ReminderRepeat, type Task,
} from "./officeStore";


/**
 * Work Desk: friendly systems (paired once, remembered — no
 * daily re-pairing) chat, share status/tasks/board/polls over the
 * already-approved session's Work Desk lane. Private notes/tasks,
 * reminders, calendar, health, focus and clipboard history stay
 * on this system (localStorage) unless explicitly shared.
 */


export function WorkDeskPage(props: {
  snapshot: UiSnapshotData;
  liveMetrics?: LivePeerMetric[];
  onUpdateConfig: (u: (p: DaemonPersistentConfig) => DaemonPersistentConfig) => void;
  onToast: (kind: "info" | "warn" | "error", title: string, body?: string) => void;
}) {
  const { snapshot, onUpdateConfig, onToast } = props;
  const settings = snapshot.config.settings;
  const identity = identityFor(snapshot);
  const myName = identity.myName;
  const myId = identity.myId;
  const state = useOfficeState();
  const setState = updateOffice;
  const connectedPeers = (props.liveMetrics ?? []).filter((m) => m.connected);
  const [taskText, setTaskText] = useState("");
  const [taskShared, setTaskShared] = useState(false);
  const [taskPriority, setTaskPriority] = useState<"low"|"medium"|"high">("medium");
  const [taskDue, setTaskDue] = useState("");
  const [taskFilter, setTaskFilter] = useState<"all"|"open"|"done"|"shared"|"private">("all");
  const [reminderText, setReminderText] = useState("");
  const [reminderAt, setReminderAt] = useState("");
  const [reminderKind, setReminderKind] = useState<ReminderKind>("custom");
  const [reminderRepeat, setReminderRepeat] = useState<ReminderRepeat>("none");
  const [reminderEvery, setReminderEvery] = useState(60);
  const [eventText, setEventText] = useState("");
  const [eventDate, setEventDate] = useState("");
  const [reminderDesc, setReminderDesc] = useState("");
  const [reminderLink, setReminderLink] = useState("");
  const [meetingTitle, setMeetingTitle] = useState("");
  const [meetingAt, setMeetingAt] = useState("");
  const [meetingDuration, setMeetingDuration] = useState(30);
  const [meetingLink, setMeetingLink] = useState("");
  const [meetingDesc, setMeetingDesc] = useState("");
  const [meetingInvitees, setMeetingInvitees] = useState<string[]>([]);
  const [meetingFilter, setMeetingFilter] = useState<"upcoming" | "history">("upcoming");
  const [notesDraft, setNotesDraft] = useState<Record<string, string>>({});
  const [pollQ, setPollQ] = useState("");
  const [pollOptions, setPollOptions] = useState("Yes, No");
  const [taskAssignee, setTaskAssignee] = useState("");
  const [calOffset, setCalOffset] = useState(0);
  const [health, setHealth] = useState<{ msg: string; reminderId?: string } | null>(null);
  const [, setNowTick] = useState(0);
  useEffect(() => {
    const id = window.setInterval(() => setNowTick((n) => n + 1), 1000);
    return () => window.clearInterval(id);
  }, []);
  const focusLeft = state.focusEndsAt ? Math.max(0, Math.round((state.focusEndsAt - Date.now()) / 1000)) : null;
  const setFocusLeft = (secs: number | null) =>
    updateOffice((st) => ({ ...st, focusEndsAt: secs === null ? null : Date.now() + secs * 1000 }));
  const [tab, setTab] = useState<"upcoming"|"tasks"|"reminders"|"calendar"|"notes"|"desk">(() => {
    const t = new URLSearchParams(window.location.search).get("officeTab");
    return t === "tasks" || t === "reminders" || t === "calendar" || t === "notes" || t === "desk" ? t : "upcoming";
  });
  const [noteSearch, setNoteSearch] = useState("");
  const [selectedNoteId, setSelectedNoteId] = useState<string | null>(null);
  const send = useCallback(
    (event: Record<string, unknown>) => { void sendOffice(identity, event, null); },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [myId, myName],
  );

  const snoozeReminder = (id: string, minutes: number) => {
    setState((st) => ({ ...st, reminders: st.reminders.map((r) =>
      r.id === id ? { ...r, enabled: true, snoozeUntil: snoozeReminderAt(r, minutes, Date.now()) } : r) }));
    setHealth(null);
    onToast("info", "Snoozed", `Reminder again in ${minutes} min.`);
  };

  const pickPreset = (kind: ReminderKind) => {
    const preset = REMINDER_PRESETS.find((x) => x.kind === kind);
    if (!preset) return;
    setReminderKind(kind);
    setReminderText(preset.title);
    setReminderRepeat(preset.repeat);
    if (preset.everyMinutes) setReminderEvery(preset.everyMinutes);
    if (!reminderAt) {
      const d = new Date(Date.now() + (preset.everyMinutes ?? 30) * 60000);
      setReminderAt(new Date(d.getTime() - d.getTimezoneOffset() * 60000).toISOString().slice(0, 16));
    }
  };

  const addReminder = () => {
    const title = reminderText.trim();
    if (!title || !reminderAt) { onToast("warn", "Reminder", "Title and time both needed."); return; }
    const reminder: Reminder = {
      id: uid(), kind: reminderKind, title,
      at: new Date(reminderAt).toISOString(), repeat: reminderRepeat,
      everyMinutes: reminderRepeat === "interval" ? Math.max(1, reminderEvery) : undefined,
      enabled: true,
      description: reminderDesc.trim() || undefined,
      link: /^https?:\/\//.test(reminderLink.trim()) ? reminderLink.trim() : undefined,
    };
    setState((st) => ({ ...st, reminders: [...st.reminders, reminder] }));
    setReminderText(""); setReminderDesc(""); setReminderLink("");
  };

  const repeatLabel = (r: Reminder) => {
    const base = r.snoozeUntil
      ? `snoozed → ${new Date(r.snoozeUntil).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`
      : r.at ? new Date(r.at).toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }) : "no time";
    const rep = r.repeat === "interval" ? ` · every ${r.everyMinutes ?? 60} min`
      : r.repeat && r.repeat !== "none" ? ` · ${r.repeat}` : "";
    return base + rep;
  };



  const addTask = () => {
    const title = taskText.trim();
    if (!title) return;
    setTaskText("");
    const assigneePeer = connectedPeers.find((m) => m.peer_id_hex === taskAssignee);
    const task: Task = {
      id: uid(), title, done: false, shared: taskShared, owner: myName, ownerId: myId,
      priority: taskPriority, due: taskDue || undefined,
      assignee: assigneePeer ? (state.presence[assigneePeer.peer_id_hex]?.name || assigneePeer.display_name || "System") : myName,
      assigneeId: assigneePeer?.peer_id_hex ?? myId,
    };
    setState((s) => ({ ...s, tasks: [...s.tasks, task] }));
    if (taskShared) send({ type: "shared-task", task });
  };

  const peerName = (peerId: string) =>
    state.presence[peerId]?.name
    || connectedPeers.find((m) => m.peer_id_hex === peerId)?.display_name
    || snapshot.peers.find((x) => x.peer_id_hex === peerId)?.display_name
    || "System";
  const friendlyPeers = snapshot.peers.filter((x) => !x.revoked);

  const createMeeting = () => {
    const title = meetingTitle.trim();
    if (!title || !meetingAt) { onToast("warn", "Meeting", "Title and start time both needed."); return; }
    const meeting: Meeting = {
      id: uid(), title, startAt: new Date(meetingAt).toISOString(),
      durationMin: meetingDuration,
      description: meetingDesc.trim() || undefined,
      link: /^https?:\/\//.test(meetingLink.trim()) ? meetingLink.trim() : undefined,
      organizer: myName, organizerId: myId,
      inviteeIds: meetingInvitees,
      inviteeNames: meetingInvitees.map(peerName),
      status: "accepted", responses: {},
      history: [{ at: Date.now(), text: meetingInvitees.length
        ? `You invited ${meetingInvitees.map(peerName).join(", ")}` : "You created the meeting" }],
    };
    setState((st) => ({ ...st, meetings: [...(st.meetings ?? []), meeting] }));
    if (meetingInvitees.length) {
      void sendOffice(identity, { type: "meeting-invite", meeting }, meetingInvitees);
      // Also drop a heads-up in each invitee's private chat.
      for (const peerId of meetingInvitees) {
        void sendOffice(identity, {
          type: "chat", channel: `private:${peerId}`, msgId: uid(),
          text: `Meeting invite: ${title} — ${new Date(meeting.startAt).toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })} (${meetingDuration} min)${meeting.link ? ` ${meeting.link}` : ""}`,
        }, [peerId]);
      }
    }
    // A reminder 10 min before, with the join link, so the island
    // and mascot card can launch it in one tap.
    const remindAt = new Date(new Date(meeting.startAt).getTime() - 10 * 60000);
    if (remindAt.getTime() > Date.now()) {
      setState((st) => ({ ...st, reminders: [...st.reminders, {
        id: uid(), kind: "meeting" as ReminderKind, title: `${title} in 10 min`,
        at: remindAt.toISOString(), repeat: "none" as ReminderRepeat, enabled: true,
        description: meeting.description, link: meeting.link,
      }] }));
    }
    setMeetingTitle(""); setMeetingLink(""); setMeetingDesc(""); setMeetingInvitees([]);
    onToast("info", "Meeting scheduled", meetingInvitees.length ? "Invite sent to friendly systems." : "Saved to your calendar.");
  };

  const respondMeeting = (m: Meeting, response: "accepted" | "declined") => {
    setState((st) => ({ ...st, meetings: (st.meetings ?? []).map((x) => x.id === m.id
      ? { ...x, status: response, history: [...x.history, { at: Date.now(), text: `You ${response}` }] } : x) }));
    void sendOffice(identity, { type: "meeting-response", meetingId: m.id, response }, [m.organizerId]);
  };

  const cancelMeeting = (m: Meeting) => {
    setState((st) => ({ ...st, meetings: (st.meetings ?? []).map((x) => x.id === m.id
      ? { ...x, status: "cancelled" as const, history: [...x.history, { at: Date.now(), text: "You cancelled the meeting" }] } : x) }));
    if (m.inviteeIds.length) void sendOffice(identity, { type: "meeting-cancel", meetingId: m.id }, m.inviteeIds);
  };

  const saveMeetingNotes = (m: Meeting) => {
    const notes = notesDraft[m.id] ?? m.notes ?? "";
    setState((st) => ({ ...st, meetings: (st.meetings ?? []).map((x) => x.id === m.id ? { ...x, notes } : x) }));
    onToast("info", "Meeting notes saved", m.title);
  };

  const actionsToTasks = (m: Meeting) => {
    const lines = (notesDraft[m.id] ?? m.notes ?? "").split("\n")
      .map((l) => l.replace(/^\s*(action:|[-*•])\s*/i, "").trim())
      .filter((l) => /^(action:)/i.test(l) || l.length > 0);
    const actionLines = (notesDraft[m.id] ?? m.notes ?? "").split("\n")
      .filter((l) => /^\s*action:/i.test(l))
      .map((l) => l.replace(/^\s*action:\s*/i, "").trim()).filter(Boolean);
    const use = actionLines.length ? actionLines : lines.slice(0, 0);
    if (!use.length) { onToast("warn", "Meeting notes", "Add lines starting with Action: to turn them into tasks."); return; }
    setState((st) => ({ ...st, tasks: [...st.tasks, ...use.map((title) => ({
      id: uid(), title, done: false, shared: true, owner: myName, ownerId: myId,
      priority: "medium" as const, assignee: myName, assigneeId: myId,
    }))] }));
    for (const title of use) send({ type: "shared-task", task: { id: uid(), title, done: false, shared: true, owner: myName, ownerId: myId, priority: "medium" } });
    onToast("info", "Tasks created", `${use.length} action item${use.length === 1 ? "" : "s"} from ${m.title}.`);
  };

  const toggleTask = (task: Task) => {
    const next = { ...task, done: !task.done, completedAt: !task.done ? Date.now() : undefined };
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


  const today = new Date();
  const todayStr = today.toISOString().slice(0, 10);
  const dueToday = state.tasks.filter((t) => !t.done && t.due === todayStr).length;
  const inProgress = state.tasks.filter((t) => !t.done).length;
  const completed = state.tasks.filter((t) => t.done).length;
  const weekStart = (() => { const d = new Date(); d.setHours(0, 0, 0, 0); d.setDate(d.getDate() - ((d.getDay() + 6) % 7)); return d.getTime(); })();
  const doneThisWeek = state.tasks.filter((t) => t.done && (t.completedAt ?? 0) >= weekStart).length;
  const weekTotal = state.tasks.filter((t) => !t.done || (t.completedAt ?? 0) >= weekStart).length;
  const focusPct = weekTotal ? Math.round((doneThisWeek * 100) / weekTotal) : 0;
  const calDate = new Date(today.getFullYear(), today.getMonth() + calOffset, 1);
  const calYear = calDate.getFullYear(); const calMonth = calDate.getMonth();
  const firstDay = new Date(calYear, calMonth, 1).getDay();
  const daysInMonth = new Date(calYear, calMonth + 1, 0).getDate();
  const calCells: Array<number | null> = [...Array(firstDay).fill(null), ...Array.from({ length: daysInMonth }, (_, i) => i + 1)];
  const eventDays = new Set(state.events
    .filter((e) => e.date.startsWith(`${calYear}-${String(calMonth + 1).padStart(2, "0")}-`))
    .map((e) => Number(e.date.slice(8, 10))));
  const taskInputRef = useRef<HTMLInputElement>(null);
  const sortedNotes = [...(state.noteItems ?? [])].sort((a, b) => Number(b.pinned ?? false) - Number(a.pinned ?? false) || b.updatedAt - a.updatedAt);
  const visibleNotes = sortedNotes.filter((n) => `${n.title} ${n.body}`.toLowerCase().includes(noteSearch.trim().toLowerCase()));
  const selectedNote = visibleNotes.find((n) => n.id === selectedNoteId) ?? visibleNotes[0] ?? null;
  const createNote = () => {
    const note = { id: uid(), title: "Untitled note", body: "", updatedAt: Date.now() };
    setState((st) => ({ ...st, noteItems: [note, ...(st.noteItems ?? [])] }));
    setSelectedNoteId(note.id); setNoteSearch("");
  };
  const updateNote = (id: string, patch: Partial<{ title: string; body: string; pinned: boolean }>) =>
    setState((st) => ({ ...st, noteItems: (st.noteItems ?? []).map((n) => n.id === id ? { ...n, ...patch, updatedAt: Date.now() } : n) }));

  return (
    <div className="dp-ofc dp-ofc-page dp-ofc-tasks">
      <header className="dp-ofc-page-head">
        <div>
          <h2>Work Desk</h2>
          <p>{today.toLocaleDateString([], { weekday: "long", day: "numeric", month: "long" })} · tasks, reminders, notes &amp; wellbeing for your desk</p>
        </div>
        <div className="dp-ofc-head-actions">
          <button type="button" className="dp-ofc-primary" onClick={() => { setTab("tasks"); window.setTimeout(() => taskInputRef.current?.focus(), 50); }}><PlusIcon /> New Task</button>
        </div>
      </header>

      {(health ?? (state.notice && Date.now() - state.notice.at < 60_000
        ? { msg: state.notice.body ?? state.notice.title } : null)) && (
        <div className="dp-health-banner" role="status">
          <Mascot pose="connected" size={52} />
          <span>{(health ?? { msg: state.notice?.body ?? state.notice?.title ?? "" }).msg}</span>
          {health?.reminderId && <button type="button" onClick={() => snoozeReminder(health.reminderId!, 10)}>Snooze 10 min</button>}
          <button type="button" onClick={() => { setHealth(null); updateOffice((st) => ({ ...st, notice: null })); }}>Done</button>
        </div>
      )}

      <nav className="dp-ofc-tabs" role="tablist" aria-label="Work Desk sections">
        {([
          { id: "upcoming", label: "Upcoming", icon: <ClockIcon size={16} /> },
          { id: "tasks", label: "Tasks", icon: <CheckSquareIcon size={16} /> },
          { id: "reminders", label: "Reminders", icon: <BellIcon size={16} /> },
          { id: "calendar", label: "Calendar", icon: <CalendarIcon size={16} /> },
          { id: "notes", label: "Notes", icon: <NoteIcon size={16} /> },
          { id: "desk", label: "More", icon: <BoardIcon size={16} /> },
        ] as const).map((t) => (
          <button key={t.id} type="button" role="tab" aria-selected={tab === t.id}
            className={tab === t.id ? "on" : ""} onClick={() => setTab(t.id)}>{t.icon}{t.label}
            {t.id === "reminders" && state.reminders.some((r) => r.enabled !== false) &&
              <span className="dp-ofc-tab-count">{state.reminders.filter((r) => r.enabled !== false).length}</span>}
            {t.id === "notes" && (state.noteItems?.length ?? 0) > 0 &&
              <span className="dp-ofc-tab-count">{state.noteItems.length}</span>}
          </button>
        ))}
      </nav>

      {tab === "upcoming" && (
      <section className="dp-ofc-upcoming">
        <div className="dp-ofc-reminders-head">
          <h3 className="dp-ofc-inline-icon"><ClockIcon size={17} /> Upcoming</h3>
          <small>meetings, reminders, due tasks &amp; pinned notes — one place, time order</small>
        </div>
        {buildUpcoming(state, Date.now()).length === 0 && (
          <div className="dp-ofc-notes-empty"><Mascot pose="connected" size={64} />
            <strong>All clear</strong><span>Schedule a meeting in Calendar, or add a task or reminder.</span></div>
        )}
        {buildUpcoming(state, Date.now()).map((u) => (
          <div key={u.id} className={`dp-ofc-upcoming-row${u.overdue ? " overdue" : ""}`}>
            <span className={`dp-ofc-rem-icon dp-ofc-rem-icon--${u.kind === "meeting" ? "meeting" : u.kind === "task" ? "task" : "custom"}`}>
              {u.kind === "meeting" ? <CalendarIcon size={16} /> : u.kind === "task" ? <CheckSquareIcon size={16} />
                : u.kind === "note" ? <NoteIcon size={16} /> : <BellIcon size={16} />}
            </span>
            <span className="dp-ofc-rem-text"><strong>{u.title}</strong>
              <small>{u.at === Number.MAX_SAFE_INTEGER ? u.detail
                : `${new Date(u.at).toLocaleString([], { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })}${u.detail ? ` · ${u.detail}` : ""}${u.overdue ? " · overdue" : ""}`}</small></span>
            {u.link && <a className="dp-ofc-primary dp-ofc-join" href={u.link} target="_blank" rel="noreferrer">Join</a>}
            <button type="button" className="dp-ofc-ghost"
              onClick={() => setTab(u.kind === "meeting" ? "calendar" : u.kind === "task" ? "tasks" : u.kind === "note" ? "notes" : "reminders")}>Open</button>
          </div>
        ))}
      </section>
      )}

      {tab === "calendar" && (
      <section className="dp-ofc-calendar-page">
        <div className="dp-ofc-reminders-head">
          <h3 className="dp-ofc-inline-icon"><CalendarIcon size={17} /> Calendar &amp; meetings</h3>
          <span className="dp-ofc-chips">
            <button type="button" className={meetingFilter === "upcoming" ? "on" : ""} onClick={() => setMeetingFilter("upcoming")}>Upcoming</button>
            <button type="button" className={meetingFilter === "history" ? "on" : ""} onClick={() => setMeetingFilter("history")}>History</button>
          </span>
        </div>

        <div className="dp-ofc-cal-layout">
          <form className="dp-ofc-meeting-form" onSubmit={(e) => { e.preventDefault(); createMeeting(); }}>
            <h4>Schedule a meeting</h4>
            <label>Title
              <input value={meetingTitle} onChange={(e) => setMeetingTitle(e.target.value)} placeholder="e.g. Q2 roadmap review" />
            </label>
            <div className="dp-ofc-form-row">
              <label>Starts
                <input type="datetime-local" value={meetingAt} onChange={(e) => setMeetingAt(e.target.value)} />
              </label>
              <label>Duration
                <select value={meetingDuration} onChange={(e) => setMeetingDuration(Number(e.target.value))}>
                  {[15, 30, 45, 60, 90].map((m) => <option key={m} value={m}>{m} min</option>)}
                </select>
              </label>
            </div>
            <label>Meeting link <small>Meet / Teams / Zoom — becomes the Join button</small>
              <input value={meetingLink} onChange={(e) => setMeetingLink(e.target.value)} placeholder="https://…" />
            </label>
            <label>Description <small>agenda, optional</small>
              <textarea rows={2} value={meetingDesc} onChange={(e) => setMeetingDesc(e.target.value)} placeholder="What is this meeting about?" />
            </label>
            <div className="dp-ofc-invitees" role="group" aria-label="Invite friendly systems">
              <small>Invite friendly systems</small>
              <span className="dp-ofc-invitee-chips">
                {friendlyPeers.length === 0 && <small>No friendly systems yet — pair once from Discover.</small>}
                {friendlyPeers.map((x) => {
                  const on = meetingInvitees.includes(x.peer_id_hex);
                  return (
                    <button key={x.peer_id_hex} type="button" className={`dp-ofc-chipbtn${on ? " on" : ""}`}
                      aria-pressed={on}
                      onClick={() => setMeetingInvitees((ids) => on ? ids.filter((i) => i !== x.peer_id_hex) : [...ids, x.peer_id_hex])}>
                      <i className={`dp-presence-dot dp-presence-dot--${connectedPeers.some((m) => m.peer_id_hex === x.peer_id_hex) ? (state.presence[x.peer_id_hex]?.status ?? "online") : "offline"}`} />
                      {peerName(x.peer_id_hex)}
                    </button>
                  );
                })}
              </span>
            </div>
            <button type="submit" className="dp-ofc-primary dp-ofc-schedule-btn">
              <CalendarIcon size={15} /> Schedule &amp; invite
            </button>
            <small className="dp-ofc-form-note">Invite goes over the Work Desk channel (queued if offline), a heads-up lands in their chat, and a Join reminder fires 10 min before.</small>
          </form>

          <div className="dp-ofc-cal-side">
            <section className="dp-ofc-calendar dp-ofc-calendar--mini">
              <div className="dp-ofc-cal-head">
                <button type="button" aria-label="Previous month" onClick={() => setCalOffset((o) => o - 1)}>‹</button>
                <strong>{calDate.toLocaleDateString([], { month: "long", year: "numeric" })}</strong>
                <button type="button" aria-label="Next month" onClick={() => setCalOffset((o) => o + 1)}>›</button>
                {calOffset !== 0 && <button type="button" onClick={() => setCalOffset(0)}>Today</button>}
              </div>
              <div className="dp-ofc-cal-grid dp-ofc-cal-dow">{["S", "M", "T", "W", "T", "F", "S"].map((d, i) => <span key={i}>{d}</span>)}</div>
              <div className="dp-ofc-cal-grid">
                {calCells.map((d, i) => d === null ? <span key={i} /> : (
                  <span key={i} className={`dp-ofc-cal-day${calOffset === 0 && d === today.getDate() ? " today" : ""}`}>{d}
                    {(eventDays.has(d) || (state.meetings ?? []).some((m) => {
                      const dt = new Date(m.startAt);
                      return m.status !== "cancelled" && dt.getFullYear() === calYear && dt.getMonth() === calMonth && dt.getDate() === d;
                    })) && <i />}</span>
                ))}
              </div>
            </section>

            <div className="dp-ofc-meeting-list">
              {[...(state.meetings ?? [])]
                .filter((m) => {
                  const end = new Date(m.startAt).getTime() + m.durationMin * 60000;
                  return meetingFilter === "upcoming"
                    ? end >= Date.now() && m.status !== "cancelled"
                    : end < Date.now() || m.status === "cancelled" || m.status === "declined";
                })
                .sort((a, b) => meetingFilter === "upcoming"
                  ? a.startAt.localeCompare(b.startAt) : b.startAt.localeCompare(a.startAt))
                .map((m) => (
                <article key={m.id} className={`dp-ofc-meeting${m.status === "cancelled" ? " cancelled" : ""}`}>
                  <div className="dp-ofc-meeting-head">
                    <span className="dp-ofc-meeting-date">
                      <strong>{new Date(m.startAt).getDate()}</strong>
                      <small>{new Date(m.startAt).toLocaleDateString([], { month: "short" })}</small>
                    </span>
                    <span className="dp-ofc-rem-text"><strong>{m.title}</strong>
                      <small>{new Date(m.startAt).toLocaleString([], { weekday: "short", hour: "2-digit", minute: "2-digit" })}
                        {" · "}{m.durationMin} min · {m.organizerId === myId ? "organized by you" : `by ${m.organizer}`}
                        {m.inviteeNames.length ? ` · with ${m.inviteeNames.join(", ")}` : ""}
                        {" · "}{m.status}</small>
                      {m.description && <small>{m.description}</small>}
                      {m.organizerId === myId && m.inviteeIds.length > 0 && (
                        <small>{m.inviteeIds.map((id) => `${peerName(id)}: ${m.responses?.[id] ?? "waiting"}`).join(" · ")}</small>
                      )}
                    </span>
                    <span className="dp-ofc-meeting-actions">
                      {m.link && m.status !== "cancelled" && (
                        <a className="dp-ofc-primary dp-ofc-join" href={m.link} target="_blank" rel="noreferrer">Join</a>
                      )}
                      {m.status === "invited" && (<>
                        <button type="button" className="dp-ofc-primary" onClick={() => respondMeeting(m, "accepted")}>Accept</button>
                        <button type="button" className="dp-ofc-ghost" onClick={() => respondMeeting(m, "declined")}>Decline</button>
                      </>)}
                      {m.organizerId === myId && m.status !== "cancelled" && (
                        <button type="button" className="dp-ofc-ghost" onClick={() => cancelMeeting(m)}>Cancel</button>
                      )}
                    </span>
                  </div>
                  <details className="dp-ofc-meeting-notes">
                    <summary>Meeting notes{m.notes ? " · saved" : ""}</summary>
                    <textarea rows={3} value={notesDraft[m.id] ?? m.notes ?? ""}
                      placeholder={"Notes from the meeting…\nAction: follow-up task"}
                      onChange={(e) => setNotesDraft((d) => ({ ...d, [m.id]: e.target.value }))} />
                    <span className="dp-ofc-meeting-note-actions">
                      <button type="button" className="dp-ofc-ghost" onClick={() => saveMeetingNotes(m)}>Save notes</button>
                      <button type="button" className="dp-ofc-ghost" onClick={() => actionsToTasks(m)}>Action lines to tasks</button>
                    </span>
                    <ul className="dp-ofc-meeting-history">
                      {m.history.map((h, i) => (
                        <li key={i}>{new Date(h.at).toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })} — {h.text}</li>
                      ))}
                    </ul>
                  </details>
                </article>
              ))}
              {(state.meetings ?? []).length === 0 && (
                <div className="dp-ofc-notes-empty"><Mascot pose="searching" size={56} />
                  <strong>No meetings yet</strong><span>Schedule one on the left and invite friendly systems.</span></div>
              )}
            </div>
          </div>
        </div>
      </section>
      )}

      {tab === "tasks" && (
      <div className="dp-ofc-tasks-top">
        <div className="dp-ofc-stat-stack">
          <section className="dp-ofc-stat-card"><small>Due Today</small><strong>{dueToday}</strong>{dueToday > 0 && <span className="dp-ofc-chip dp-ofc-chip--green">+{dueToday}</span>}</section>
          <section className="dp-ofc-stat-card"><small>In Progress</small><strong>{inProgress}</strong><span className="dp-ofc-chip dp-ofc-chip--blue">{state.tasks.filter((t) => t.shared && !t.done).length} shared</span></section>
          <section className="dp-ofc-stat-card"><small>Completed</small><strong>{completed}</strong><span className="dp-ofc-chip">this desk</span></section>
          <section className="dp-ofc-focus-card">
            <div className="dp-ofc-focus-head"><span className="dp-ofc-inline-icon"><TargetIcon size={15} /> Weekly Focus</span><strong>{focusPct}%</strong></div>
            <div className="dp-task-progress"><span style={{ width: `${focusPct}%` }} /></div>
            <small>{doneThisWeek} done this week · {completed} total completed</small>
          </section>
        </div>

        <div className="dp-ofc-cal-stack">
        <section className="dp-ofc-calendar">
          <div className="dp-ofc-cal-head">
            <button type="button" aria-label="Previous month" onClick={() => setCalOffset((o) => o - 1)}>‹</button>
            <strong>{calDate.toLocaleDateString([], { month: "long", year: "numeric" })}</strong>
            <button type="button" aria-label="Next month" onClick={() => setCalOffset((o) => o + 1)}>›</button>
            {calOffset !== 0 && <button type="button" onClick={() => setCalOffset(0)}>Today</button>}
          </div>
          <div className="dp-ofc-cal-grid dp-ofc-cal-dow">{["S", "M", "T", "W", "T", "F", "S"].map((d, i) => <span key={i}>{d}</span>)}</div>
          <div className="dp-ofc-cal-grid">
            {calCells.map((d, i) => d === null ? <span key={i} /> : (
              <span key={i} className={`dp-ofc-cal-day${calOffset === 0 && d === today.getDate() ? " today" : ""}`}>{d}{eventDays.has(d) && <i />}</span>
            ))}
          </div>
          <ul className="dp-ofc-cal-events">
            {[...state.events].sort((a, b) => a.date.localeCompare(b.date)).slice(0, 5).map((e) => (
              <li key={e.id}><CalendarIcon size={13} /> {e.title} <small>{e.date}</small>
                <button type="button" aria-label={`Delete event ${e.title}`}
                  onClick={() => setState((st) => ({ ...st, events: st.events.filter((x) => x.id !== e.id) }))}><CloseIcon size={12} /></button>
              </li>
            ))}
            {state.events.length === 0 && <li className="dp-ofc-empty">No calendar events yet.</li>}
          </ul>
        </section>
        <section className="dp-ofc-wellbeing">
          <h3>Wellbeing</h3>
          {([
            { key: "health_water_minutes" as const, label: "Drink water", pose: "water" as const, fallback: 60 },
            { key: "health_stand_minutes" as const, label: "Stand & walk", pose: "stand" as const, fallback: 45 },
            { key: "health_stretch_minutes" as const, label: "Stretch", pose: "stretch" as const, fallback: 90 },
          ]).map((h) => {
            const mins = settings[h.key] ?? h.fallback;
            return (
              <div key={h.key} className="dp-ofc-reminder-row">
                <Mascot pose={h.pose} size={36} /><span>{h.label}</span>
                <select className="dp-ofc-mini-select" aria-label={`${h.label} interval`} value={mins || h.fallback} disabled={!mins}
                  onChange={(e) => onUpdateConfig((cfg) => ({ ...cfg, settings: { ...cfg.settings, [h.key]: Number(e.target.value) } }))}>
                  {[5, 15, 20, 30, 45, 60, 90, 120].map((m) => <option key={m} value={m}>every {m} min</option>)}
                </select>
                <button type="button" role="switch" aria-checked={mins > 0} aria-label={`${h.label} reminder`}
                  className={`dp-ofc-toggle${mins > 0 ? " on" : ""}`}
                  onClick={() => onUpdateConfig((cfg) => ({ ...cfg, settings: { ...cfg.settings, [h.key]: mins > 0 ? 0 : h.fallback } }))} />
              </div>
            );
          })}
        </section>
        </div>

        <section className="dp-ofc-checklist">
          <div className="dp-ofc-chips">
            {(["all", "open", "done", "shared", "private"] as const).map((f) => (
              <button key={f} type="button" className={taskFilter === f ? "on" : ""} onClick={() => setTaskFilter(f)}>{(f[0] ?? "").toUpperCase() + f.slice(1)}</button>
            ))}
          </div>
          <ul className="dp-ofc-task-list">
            {state.tasks
              .filter((t) => taskFilter === "all" || (taskFilter === "open" && !t.done) || (taskFilter === "done" && t.done) || (taskFilter === "shared" && t.shared) || (taskFilter === "private" && !t.shared))
              .slice().sort((a, b) => ({ high: 0, medium: 1, low: 2 }[a.priority ?? "medium"] - { high: 0, medium: 1, low: 2 }[b.priority ?? "medium"]))
              .map((t) => (
              <li key={t.id} className={t.done ? "done" : ""}>
                <label><input type="checkbox" checked={t.done} onChange={() => toggleTask(t)} /><span>{t.title}</span></label>
                <span className={`dp-ofc-tag dp-ofc-tag--${t.shared ? "shared" : "private"}`}>{t.shared ? "Team" : "Private"}</span>
                <span className={`dp-priority dp-priority--${t.priority ?? "medium"}`}>{t.priority ?? "medium"}</span>
                <small>{t.due ? new Date(`${t.due}T00:00`).toLocaleDateString([], { day: "numeric", month: "short" }) : ""}{t.assignee ? ` · ${t.assignee}` : ""}</small>
                <button type="button" aria-label="Delete task" onClick={() => {
                  setState((x) => ({ ...x, tasks: x.tasks.filter((y) => y.id !== t.id) }));
                  if (t.shared) send({ type: "shared-task-delete", taskId: t.id });
                }}><CloseIcon size={13} /></button>
              </li>
            ))}
            {state.tasks.length === 0 && <li className="dp-ofc-empty"><Mascot pose="empty" size={56} /> No tasks yet — add your first below.</li>}
          </ul>
          <div className="dp-ofc-addtask">
            <input ref={taskInputRef} value={taskText} onChange={(e) => setTaskText(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && addTask()} placeholder="New task…" />
            <select value={taskPriority} onChange={(e) => setTaskPriority(e.target.value as "low"|"medium"|"high")} aria-label="Priority">
              <option value="low">Low</option><option value="medium">Medium</option><option value="high">High</option>
            </select>
            <input type="date" value={taskDue} onChange={(e) => setTaskDue(e.target.value)} aria-label="Due date" />
            <select value={taskAssignee} onChange={(e) => setTaskAssignee(e.target.value)} aria-label="Assignee">
              <option value="">Assign to me</option>
              {connectedPeers.map((m) => (
                <option key={m.peer_id_hex} value={m.peer_id_hex}>
                  {state.presence[m.peer_id_hex]?.name || m.display_name || "System"}
                </option>
              ))}
            </select>
            <label><input type="checkbox" checked={taskShared} onChange={(e) => setTaskShared(e.target.checked)} /> Shared</label>
            <button type="button" className="dp-ofc-primary" onClick={addTask}>Add</button>
          </div>
        </section>
      </div>
      )}

      {tab === "reminders" && (
      <section className="dp-ofc-reminders">
        <div className="dp-ofc-reminders-head">
          <h3 className="dp-ofc-inline-icon"><BellIcon size={17} /> Smart Reminders</h3>
          <small>{state.reminders.filter((r) => r.enabled !== false).length} active</small>
        </div>
        <div className="dp-ofc-presets" role="group" aria-label="Reminder type">
          {REMINDER_PRESETS.map((preset) => (
            <button key={preset.kind} type="button" className={reminderKind === preset.kind ? "on" : ""}
              onClick={() => pickPreset(preset.kind)}><ReminderIcon kind={preset.kind} size={15} /> {preset.label}</button>
          ))}
        </div>
        {state.reminders.length === 0 && <p className="dp-ofc-empty">No reminders yet — pick a type above and set a time.</p>}
        {state.reminders.map((r) => {
          const off = r.enabled === false;
          return (
            <div key={r.id} className={`dp-ofc-reminder-row${off ? " is-off" : ""}`}>
              <span className={`dp-ofc-rem-icon dp-ofc-rem-icon--${r.kind ?? "custom"}`}><ReminderIcon kind={r.kind ?? "custom"} /></span>
              <span className="dp-ofc-rem-text"><strong>{r.title}</strong><small>{repeatLabel(r)}{off ? " · done/off" : ""}{r.description ? ` · ${r.description}` : ""}</small></span>
              {r.link && !off && <a className="dp-ofc-primary dp-ofc-join" href={r.link} target="_blank" rel="noreferrer">Join</a>}
              {!off && new Date(r.snoozeUntil ?? r.at).getTime() <= Date.now() + 60_000 &&
                <button type="button" className="dp-ofc-snooze" onClick={() => snoozeReminder(r.id, 10)}>Snooze 10m</button>}
              <button type="button" role="switch" aria-checked={!off} aria-label={`${r.title} on/off`}
                className={`dp-ofc-toggle${off ? "" : " on"}`}
                onClick={() => setState((x) => ({ ...x, reminders: x.reminders.map((y) => y.id === r.id ? { ...y, enabled: off, snoozeUntil: undefined } : y) }))} />
              <button type="button" aria-label="Delete reminder" onClick={() => setState((x) => ({ ...x, reminders: x.reminders.filter((y) => y.id !== r.id) }))}><CloseIcon size={13} /></button>
            </div>
          );
        })}
        <div className="dp-ofc-addtask">
          <input value={reminderText} onChange={(e) => setReminderText(e.target.value)} placeholder="Reminder title…" />
          <input type="datetime-local" value={reminderAt} onChange={(e) => setReminderAt(e.target.value)} aria-label="Reminder time" />
          <select value={reminderRepeat} onChange={(e) => setReminderRepeat(e.target.value as ReminderRepeat)} aria-label="Repeat">
            <option value="none">Once</option>
            <option value="interval">Every…</option>
            <option value="daily">Daily</option>
            <option value="weekdays">Weekdays</option>
            <option value="weekly">Weekly</option>
          </select>
          {reminderRepeat === "interval" && (
            <span className="dp-ofc-every">
              <select aria-label="Every minutes"
                value={[5, 15, 30, 45, 60].includes(reminderEvery) ? reminderEvery : "custom"}
                onChange={(e) => setReminderEvery(e.target.value === "custom" ? 10 : Number(e.target.value))}>
                {[5, 15, 30, 45, 60].map((m) => <option key={m} value={m}>every {m} min</option>)}
                <option value="custom">Custom…</option>
              </select>
              {![5, 15, 30, 45, 60].includes(reminderEvery) && (
                <label>every
                  <input type="number" min={1} max={1440} value={reminderEvery}
                    onChange={(e) => setReminderEvery(Math.max(1, Number(e.target.value) || 1))} aria-label="Custom minutes" /> min
                </label>
              )}
            </span>
          )}
          <input value={reminderDesc} onChange={(e) => setReminderDesc(e.target.value)}
            placeholder="Description (optional)…" aria-label="Reminder description" />
          <input value={reminderLink} onChange={(e) => setReminderLink(e.target.value)}
            placeholder="Link — Join button (optional)…" aria-label="Reminder link" />
          <button type="button" className="dp-ofc-primary" onClick={addReminder}>Add reminder</button>
        </div>
        <div className="dp-ofc-addtask">
          <input value={eventText} onChange={(e) => setEventText(e.target.value)} placeholder="Calendar event…" />
          <input type="date" value={eventDate} onChange={(e) => setEventDate(e.target.value)} aria-label="Event date" />
          <button type="button" className="dp-ofc-ghost" onClick={() => {
              if (!eventText.trim() || !eventDate) { onToast("warn", "Calendar", "Event title and date both needed."); return; }
              setState((st) => ({ ...st, events: [...st.events, { id: uid(), title: eventText.trim(), date: eventDate }] }));
              setEventText("");
            }}>Add event</button>
        </div>
      </section>
      )}

      {tab === "notes" && (
      <section className="dp-ofc-notes">
        <aside className="dp-ofc-notes-list">
          <div className="dp-ofc-notes-tools">
            <label className="dp-ofc-search"><SearchIcon /><input value={noteSearch}
              onChange={(e) => setNoteSearch(e.target.value)} placeholder="Search notes..." aria-label="Search notes" /></label>
            <button type="button" className="dp-ofc-primary" onClick={createNote}><PlusIcon /> New note</button>
          </div>
          <div className="dp-ofc-note-cards">
            {visibleNotes.map((n) => (
              <button key={n.id} type="button" className={`dp-ofc-note-card${selectedNote?.id === n.id ? " on" : ""}`}
                onClick={() => setSelectedNoteId(n.id)}>
                <span className="dp-ofc-note-card-head"><strong>{n.title || "Untitled note"}</strong>{n.pinned && <PinIcon size={13} />}</span>
                <span>{n.body.trim().slice(0, 110) || "No text yet"}</span>
                <small><ClockIcon size={12} /> {new Date(n.updatedAt).toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })}</small>
              </button>
            ))}
            {visibleNotes.length === 0 && (
              <div className="dp-ofc-notes-empty"><Mascot pose="empty" size={64} />
                <strong>{noteSearch ? "No matching notes" : "No notes yet"}</strong>
                <span>Private notes stay on this system. Create one here, or from the Drift Island quick-note shortcut.</span>
              </div>
            )}
          </div>
        </aside>
        <div className="dp-ofc-note-editor">
          {selectedNote ? (<>
            <div className="dp-ofc-note-editor-head">
              <input value={selectedNote.title} aria-label="Note title" placeholder="Note title"
                onChange={(e) => updateNote(selectedNote.id, { title: e.target.value })} />
              <button type="button" className={`dp-ofc-iconbtn${selectedNote.pinned ? " on" : ""}`} title={selectedNote.pinned ? "Unpin note" : "Pin note"}
                aria-label={selectedNote.pinned ? "Unpin note" : "Pin note"}
                onClick={() => updateNote(selectedNote.id, { pinned: !selectedNote.pinned })}><PinIcon /></button>
              <button type="button" className="dp-ofc-iconbtn" title="Delete note" aria-label="Delete note"
                onClick={() => { setState((st) => ({ ...st, noteItems: (st.noteItems ?? []).filter((n) => n.id !== selectedNote.id) })); setSelectedNoteId(null); }}><TrashIcon /></button>
            </div>
            <textarea value={selectedNote.body} aria-label="Note text" placeholder="Start writing..."
              onChange={(e) => updateNote(selectedNote.id, { body: e.target.value })} />
            <footer><span>{selectedNote.body.trim() ? selectedNote.body.trim().split(/\s+/).length : 0} words</span>
              <span>Edited {new Date(selectedNote.updatedAt).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}</span></footer>
          </>) : (
            <div className="dp-ofc-notes-empty"><Mascot pose="idle" size={72} />
              <strong>Your fresh notes page</strong>
              <span>Pick a note on the left, or create a new one.</span>
              <button type="button" className="dp-ofc-primary" onClick={createNote}><PlusIcon /> New note</button>
            </div>
          )}
        </div>
      </section>
      )}

      {tab === "desk" && (
      <div className="dp-office-grid dp-ofc-office-grid">
        <section className="dp-office-card">
          <h3 className="dp-ofc-inline-icon"><MusicIcon size={16} /> Focus &amp; music</h3>
          <div className="dp-office-row">
            {[15, 25, 50].map((m) => <button key={m} type="button" onClick={() => setFocusLeft(m * 60)}>{m} min focus</button>)}
            {focusLeft !== null && <strong>{Math.floor(focusLeft / 60)}:{String(focusLeft % 60).padStart(2, "0")}</strong>}
          </div>
          <div className="dp-office-row">
            <button type="button" onClick={() => music("prev", false)} aria-label="Previous track"><PrevIcon /></button>
            <button type="button" onClick={() => music("play_pause", false)}><PlayPauseIcon /> This system</button>
            <button type="button" onClick={() => music("next", false)} aria-label="Next track"><NextIcon /></button>
            <button type="button" onClick={() => music("play_pause", true)}><PlayPauseIcon /> Connected systems</button>
            <button type="button" onClick={() => music("volume_down", false)} aria-label="Volume down"><VolumeIcon /></button>
            <button type="button" onClick={() => music("volume_up", false)} aria-label="Volume up"><VolumeIcon /></button>
          </div>
          <h4>Clipboard history</h4>
          <small>Copies in DriftPad are saved automatically; Capture adds the current system clipboard.</small>
          <button type="button" onClick={() => void captureClipboard()}>Save current clipboard</button>
          <ul className="dp-office-list">
            {state.clipboardHistory.map((c, i) => (
              <li key={i}><span className="dp-clip-text">{c.slice(0, 80)}</span>
                <button type="button" onClick={() => void navigator.clipboard.writeText(c).catch(() => {})}>Copy</button></li>
            ))}
          </ul>
        </section>
        <section className="dp-office-card">
          <h3 className="dp-ofc-inline-icon"><BoardIcon size={16} /> Team board</h3>
          <textarea value={state.board} rows={4} placeholder="Announcement for the desk…"
            onChange={(e) => setState((s) => ({ ...s, board: e.target.value }))} />
          <button type="button" onClick={() => {
            updateOffice((st) => ({ ...st, boardAt: Date.now(), boardFrom: myName }));
            send({ type: "board", text: state.board });
          }}>Share to desk</button>
          {state.boardFrom && <small>Last shared by {state.boardFrom}</small>}
          <h4>Quick poll</h4>
          {state.poll ? (
            <div>
              <strong>{state.poll.question}</strong>
              {state.poll.options.map((o) => (
                <div key={o} className="dp-office-row">
                  <button type="button" disabled={Boolean(state.poll?.myVote)}
                    onClick={() => {
                      setState((s) => {
                        if (!s.poll) return s;
                        const votesBy = { ...(s.poll.votesBy ?? {}), [myId]: o };
                        const votes: Record<string, number> = {};
                        for (const v of Object.values(votesBy)) votes[v] = (votes[v] ?? 0) + 1;
                        return { ...s, poll: { ...s.poll, myVote: o, votesBy, votes } };
                      });
                      send({ type: "poll-vote", pollId: state.poll?.id, option: o });
                    }}>{o}</button>
                  <span>{state.poll?.votes[o] ?? 0} votes</span>
                </div>
              ))}
            </div>
          ) : <p className="dp-office-empty">No poll yet.</p>}
          <div className="dp-office-row">
            <input value={pollQ} onChange={(e) => setPollQ(e.target.value)} placeholder="Poll question…" />
            <input value={pollOptions} onChange={(e) => setPollOptions(e.target.value)}
              placeholder="Options, comma separated" aria-label="Poll options" />
            <button type="button" onClick={() => {
              const q = pollQ.trim();
              const options = [...new Set(pollOptions.split(",").map((x) => x.trim()).filter(Boolean))].slice(0, 6);
              if (!q || options.length < 2) { onToast("warn", "Poll", "Question plus at least two options needed."); return; }
              setPollQ("");
              const pollId = uid();
              setState((s) => ({ ...s, poll: { id: pollId, question: q, options, votes: {}, votesBy: {} } }));
              send({ type: "poll", pollId, question: q, options });
            }}>Start poll</button>
          </div>
        </section>
      </div>
      )}
    </div>
  );
}
