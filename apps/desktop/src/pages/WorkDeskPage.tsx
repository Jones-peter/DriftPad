import { useCallback, useEffect, useRef, useState } from "react";
import {
  type DaemonPersistentConfig,
  type LivePeerMetric,
  type UiSnapshotData,
} from "../daemonClient";
import { Mascot } from "../components/ui/Mascot";
import { ActivityIcon, BellIcon, BoardIcon, CalendarIcon, CheckSquareIcon, ClockIcon, CloseIcon, DropletIcon, EyeIcon, MusicIcon, NextIcon, NoteIcon, PillIcon, PinIcon, PlayPauseIcon, PlusIcon, PrevIcon, SearchIcon, TargetIcon, TrashIcon, VolumeIcon, WalkIcon, LockIcon, SparklesIcon } from "../components/ui/Icons";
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
  buildDaySchedule, buildUpcoming, identityFor, meetingConflicts, monthDayKinds, nextFreeSlot, parseQuickCapture, sendOffice, snoozeReminderAt, uid, updateOffice, useOfficeState,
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
  const [meetingAt, setMeetingAt] = useState(() => {
    const d = new Date();
    return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}T10:00`;
  });
  const [meetingDuration, setMeetingDuration] = useState(30);
  const [meetingLink, setMeetingLink] = useState("");
  const [meetingDesc, setMeetingDesc] = useState("");
  const [meetingInvitees, setMeetingInvitees] = useState<string[]>([]);
  const [meetingFilter, setMeetingFilter] = useState<"upcoming" | "history">("upcoming");
  const dayKeyOf = (d: Date) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
  const [selectedDay, setSelectedDay] = useState(() => dayKeyOf(new Date()));
  const [inviteQuery, setInviteQuery] = useState("");
  const [inviteOpen, setInviteOpen] = useState(false);
  const [inviteHi, setInviteHi] = useState(0);
  const meetingTitleRef = useRef<HTMLInputElement>(null);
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
  // One calendar base for everything; Notes is the only other tab.
  // Legacy officeTab values (tasks/reminders/desk/…) land on Calendar.
  const [tab, setTab] = useState<"calendar"|"notes">(() =>
    new URLSearchParams(window.location.search).get("officeTab") === "notes" ? "notes" : "calendar");
  const [modal, setModal] = useState<null | "meeting" | "task" | "reminder">(null);
  const [meetingDetailId, setMeetingDetailId] = useState<string | null>(null);
  const [quickText, setQuickText] = useState("");
  const focusGuardRef = useRef<{ presence: "online"|"away"|"busy"; dnd: boolean } | null>(null);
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
    setReminderText(""); setReminderDesc(""); setReminderLink(""); setModal(null);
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
    setModal(null);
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
    setMeetingTitle(""); setMeetingLink(""); setMeetingDesc(""); setMeetingInvitees([]); setModal(null);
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
  const todayStr = dayKeyOf(today);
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
  const dayKinds = monthDayKinds(state, calYear, calMonth);
  const dayItems = buildDaySchedule(state, selectedDay);
  const selectedDate = new Date(`${selectedDay}T00:00`);
  const selectDay = (key: string) => {
    setSelectedDay(key);
    // Scheduling follows the day you picked (keep the chosen time).
    setMeetingAt((prev) => `${key}T${prev.slice(11, 16) || "10:00"}`);
  };
  const inviteCandidates = friendlyPeers.filter((x) =>
    !meetingInvitees.includes(x.peer_id_hex)
    && peerName(x.peer_id_hex).toLowerCase().includes(inviteQuery.trim().toLowerCase()));
  const addInvitee = (peerId: string) => {
    setMeetingInvitees((ids) => [...new Set([...ids, peerId])]);
    setInviteQuery(""); setInviteHi(0); setInviteOpen(true);
  };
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


  // ---- single calendar base: derived day-OS state + actions ----
  const upcomingItems = buildUpcoming(state, Date.now());
  const nextItem = upcomingItems.find((u) => u.at !== Number.MAX_SAFE_INTEGER);
  const meetingsToday = (state.meetings ?? []).filter((m) => m.status !== "cancelled"
    && dayKeyOf(new Date(m.startAt)) === todayStr).length;
  const doneToday = state.tasks.filter((t) => t.done && (t.completedAt ?? 0) >= new Date(`${todayStr}T00:00`).getTime()).length;
  const busyMeeting = (state.meetings ?? []).find((m) => m.status !== "cancelled" && m.status !== "declined"
    && new Date(m.startAt).getTime() <= Date.now()
    && Date.now() < new Date(m.startAt).getTime() + m.durationMin * 60000);
  const focusActive = focusLeft !== null && focusLeft > 0;
  const availability = busyMeeting ? `Busy · in ${busyMeeting.title}`
    : focusActive ? "Busy · focus guard on"
    : settings.dnd_enabled ? "Do not disturb"
    : "Free";
  const dayPlan = today.getHours() >= 17
    ? `Evening summary: ${doneToday} done today, ${inProgress} still open${nextItem ? `, next is ${nextItem.title}` : ""}.`
    : `${meetingsToday} meeting${meetingsToday === 1 ? "" : "s"} today · ${dueToday} task${dueToday === 1 ? "" : "s"} due · ${inProgress} open${nextItem ? ` · next: ${nextItem.title}` : " · all clear"}`;
  const formConflicts = meetingAt
    ? meetingConflicts(state, new Date(meetingAt).getTime(), meetingDuration) : [];
  const toLocalInput = (ms: number) => {
    const d = new Date(ms);
    return `${dayKeyOf(d)}T${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
  };
  const applyNextFree = () => {
    const from = meetingAt ? new Date(meetingAt).getTime() : Date.now();
    const slot = nextFreeSlot(state, from, meetingDuration);
    setMeetingAt(toLocalInput(slot)); selectDay(dayKeyOf(new Date(slot)));
    onToast("info", "Next free slot", new Date(slot).toLocaleString([], { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }));
  };
  const rescheduleMeeting = (m: Meeting) => {
    const slot = nextFreeSlot(state, Math.max(Date.now(), new Date(m.startAt).getTime() + 15 * 60000), m.durationMin, m.id);
    const moved: Meeting = { ...m, startAt: new Date(slot).toISOString(),
      history: [...m.history, { at: Date.now(), text: `You moved it to ${new Date(slot).toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })} (next free slot)` }] };
    setState((st) => ({ ...st,
      meetings: (st.meetings ?? []).map((x) => x.id === m.id ? moved : x),
      reminders: st.reminders.map((r) => r.title === `${m.title} in 10 min`
        ? { ...r, at: new Date(slot - 10 * 60000).toISOString(), enabled: slot - 10 * 60000 > Date.now() } : r),
    }));
    if (m.inviteeIds.length) void sendOffice(identity, { type: "meeting-invite", meeting: moved }, m.inviteeIds);
    onToast("info", "Meeting moved", `${m.title} → ${new Date(slot).toLocaleString([], { weekday: "short", hour: "2-digit", minute: "2-digit" })}`);
  };
  const handover = (task: Task, peerId: string) => {
    const peer = connectedPeers.find((m) => m.peer_id_hex === peerId);
    const next: Task = { ...task, assigneeId: peerId,
      assignee: peer ? (state.presence[peerId]?.name || peer.display_name || "System") : myName,
      shared: task.shared || peerId !== myId };
    setState((st) => ({ ...st, tasks: st.tasks.map((t) => t.id === task.id ? next : t) }));
    if (next.shared) send({ type: "shared-task", task: next });
    onToast("info", "Task handed over", `${task.title} → ${next.assignee}`);
  };
  const startFocus = (minutes: number) => {
    if (!focusGuardRef.current) {
      focusGuardRef.current = { presence: settings.presence_status ?? "online", dnd: settings.dnd_enabled ?? false };
    }
    onUpdateConfig((cfg) => ({ ...cfg, settings: { ...cfg.settings, presence_status: "busy", dnd_enabled: true } }));
    setFocusLeft(minutes * 60);
  };
  const stopFocus = useCallback(() => {
    setFocusLeft(null);
    const prev = focusGuardRef.current; focusGuardRef.current = null;
    if (prev) onUpdateConfig((cfg) => ({ ...cfg, settings: { ...cfg.settings, presence_status: prev.presence, dnd_enabled: prev.dnd } }));
  }, [onUpdateConfig]);
  useEffect(() => {
    if (state.focusEndsAt && state.focusEndsAt <= Date.now() && focusGuardRef.current) stopFocus();
  }, [state.focusEndsAt, stopFocus]);
  const openUpcoming = (u: (typeof upcomingItems)[number]) => {
    const ref = u.id.split(":").slice(1).join(":");
    if (u.kind === "meeting") setMeetingDetailId(ref);
    else if (u.kind === "note") setTab("notes");
    else if (u.at !== Number.MAX_SAFE_INTEGER) selectDay(dayKeyOf(new Date(u.at)));
  };
  const quickParsed = quickText.trim() ? parseQuickCapture(quickText, Date.now(), selectedDay) : null;
  const submitQuick = () => {
    const q = quickParsed; if (!q) return;
    setQuickText("");
    if (q.kind === "note") {
      const note = { id: uid(), title: q.title, body: "", updatedAt: Date.now() };
      setState((st) => ({ ...st, noteItems: [note, ...(st.noteItems ?? [])] }));
      setSelectedNoteId(note.id); setTab("notes");
    } else if (q.kind === "task") {
      const task: Task = { id: uid(), title: q.title, done: false, shared: false, owner: myName, ownerId: myId,
        priority: "medium", due: q.due, assignee: myName, assigneeId: myId };
      setState((st) => ({ ...st, tasks: [...st.tasks, task] }));
      selectDay(q.due); onToast("info", "Task added", q.title);
    } else if (q.kind === "reminder") {
      setState((st) => ({ ...st, reminders: [...st.reminders, { id: uid(), kind: "custom" as ReminderKind,
        title: q.title, at: new Date(q.at).toISOString(), repeat: "none" as ReminderRepeat, enabled: true }] }));
      selectDay(q.due); onToast("info", "Reminder set", q.title);
    } else {
      setMeetingTitle(q.title); setMeetingAt(toLocalInput(q.at)); setMeetingDuration(q.durationMin);
      const match = q.inviteName ? friendlyPeers.find((x) => {
        const name = peerName(x.peer_id_hex).toLowerCase(); const want = (q.inviteName ?? "").toLowerCase();
        return name.includes(want) || want.includes(name.split(" ")[0] ?? name);
      }) : undefined;
      setMeetingInvitees(match ? [match.peer_id_hex] : []);
      selectDay(q.due); setModal("meeting");
    }
  };
  const detailMeeting = meetingDetailId
    ? (state.meetings ?? []).find((m) => m.id === meetingDetailId) ?? null : null;
  useEffect(() => {
    if (!modal && !meetingDetailId) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") { setModal(null); setMeetingDetailId(null); }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [modal, meetingDetailId]);

  return (
    <div className="dp-ofc dp-ofc-page dp-ofc-tasks">
      <header className="dp-ofc-page-head">
        <div>
          <h2>Work Desk</h2>
          <p>{today.toLocaleDateString([], { weekday: "long", day: "numeric", month: "long" })} · your whole day on one calendar — meetings, tasks, reminders &amp; wellbeing</p>
        </div>
        <div className="dp-ofc-head-actions">
          <button type="button" className="dp-ofc-ghost" onClick={() => { setTaskDue(selectedDay); setModal("task"); }}><PlusIcon size={13} /> Task</button>
          <button type="button" className="dp-ofc-ghost" onClick={() => setModal("reminder")}><PlusIcon size={13} /> Reminder</button>
          <button type="button" className="dp-ofc-primary" onClick={() => setModal("meeting")}><PlusIcon size={13} /> Meeting</button>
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
        <button type="button" role="tab" aria-selected={tab === "calendar"}
          className={tab === "calendar" ? "on" : ""} onClick={() => setTab("calendar")}>
          <CalendarIcon size={16} /> Calendar
          {dayItems.length > 0 && selectedDay === todayStr && <span className="dp-ofc-tab-count">{dayItems.length}</span>}
        </button>
        <button type="button" role="tab" aria-selected={tab === "notes"}
          className={tab === "notes" ? "on" : ""} onClick={() => setTab("notes")}>
          <NoteIcon size={16} /> Notes
          {(state.noteItems?.length ?? 0) > 0 && <span className="dp-ofc-tab-count">{state.noteItems.length}</span>}
        </button>
      </nav>

      {tab === "calendar" && (<>
      <div className="dp-wd-bento">
      <section className="dp-wd-now" aria-label="Today at a glance">
        <Mascot pose={focusActive ? "searching" : busyMeeting ? "connected" : "idle"} size={54} />
        <div className="dp-wd-now-text">
          <strong>{availability}</strong>
          <span>{dayPlan}</span>
          <small>
            <LockIcon size={11} /> Private stays on this system · shared goes to friendly systems only
            {state.outbox.length > 0 ? ` · ${state.outbox.length} queued offline — sends on reconnect` : ""}
          </small>
          <span className="dp-wd-kpis">
            <b>{dayItems.filter((i) => i.kind === "meeting").length} meetings today</b>
            <b>{inProgress} open tasks</b>
            <b>{state.reminders.filter((r) => r.enabled !== false).length} reminders on</b>
            <b>{upcomingItems.filter((u) => u.overdue).length} overdue</b>
          </span>
        </div>
        <div className="dp-wd-now-actions">
          {focusActive
            ? <button type="button" className="dp-ofc-ghost" onClick={stopFocus}>Stop focus {focusLeft !== null ? `${Math.floor(focusLeft / 60)}:${String(focusLeft % 60).padStart(2, "0")}` : ""}</button>
            : <button type="button" className="dp-ofc-ghost" onClick={() => startFocus(25)}><TargetIcon size={14} /> Focus 25m</button>}
          {nextItem?.link && <a className="dp-ofc-primary dp-ofc-join" href={nextItem.link} target="_blank" rel="noreferrer">Join next</a>}
        </div>
      </section>

      <form className="dp-wd-quick" onSubmit={(e) => { e.preventDefault(); submitQuick(); }}>
        <SparklesIcon size={16} />
        <input value={quickText} onChange={(e) => setQuickText(e.target.value)}
          placeholder="Quick add — “tomorrow 3pm meeting with Priya”, “task submit report friday”, “remind water in 15 min”"
          aria-label="Quick add" />
        {quickParsed && <span className="dp-wd-quick-preview">
          {quickParsed.kind} · {new Date(quickParsed.at).toLocaleString([], { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })}
        </span>}
        <button type="submit" className="dp-ofc-primary" disabled={!quickParsed}>Add</button>
      </form>

      <section className="dp-ofc-calendar-page">
        <div className="dp-ofc-cal-top">
          <section className="dp-ofc-calendar dp-ofc-calendar--main" aria-label="Month calendar">
            <div className="dp-ofc-cal-head">
              <button type="button" aria-label="Previous month" onClick={() => setCalOffset((o) => o - 1)}>‹</button>
              <strong>{calDate.toLocaleDateString([], { month: "long", year: "numeric" })}</strong>
              <span className="dp-ofc-cal-head-actions">
                {selectedDay !== todayStr && <button type="button" className="dp-ofc-cal-today-btn"
                  onClick={() => { setCalOffset(0); selectDay(todayStr); }}>Today</button>}
                <button type="button" aria-label="Next month" onClick={() => setCalOffset((o) => o + 1)}>›</button>
              </span>
            </div>
              <div className="dp-ofc-cal-grid dp-ofc-cal-dow">{["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"].map((d) => <span key={d}>{d}</span>)}</div>
              <div className="dp-ofc-cal-grid">
                {calCells.map((d, i) => {
                  if (d === null) return <span key={i} />;
                  const key = `${calYear}-${String(calMonth + 1).padStart(2, "0")}-${String(d).padStart(2, "0")}`;
                  const kinds = [...(dayKinds.get(d) ?? [])];
                  return (
                    <button key={i} type="button" aria-pressed={selectedDay === key}
                      aria-label={`${new Date(calYear, calMonth, d).toLocaleDateString([], { weekday: "long", day: "numeric", month: "long" })}${kinds.length ? ` — has ${kinds.join(", ")}` : ""}`}
                      className={`dp-ofc-cal-day${key === todayStr ? " today" : ""}${selectedDay === key ? " selected" : ""}`}
                      onClick={() => selectDay(key)}>{d}
                      {kinds.length > 0 && (
                        <span className="dp-ofc-cal-dots">{kinds.slice(0, 4).map((k) => <i key={k} className={`dp-ofc-dot--${k}`} />)}</span>
                      )}
                    </button>
                  );
                })}
              </div>
              <div className="dp-ofc-cal-legend">
                <span><i className="dp-ofc-dot--meeting" /> Meeting</span>
                <span><i className="dp-ofc-dot--task" /> Task due</span>
                <span><i className="dp-ofc-dot--reminder" /> Reminder</span>
                <span><i className="dp-ofc-dot--event" /> Event</span>
              </div>
          </section>

          <section className="dp-ofc-day" aria-label="Selected day schedule">
            <div className="dp-ofc-day-head">
              <div>
                <strong>{selectedDate.toLocaleDateString([], { weekday: "long", day: "numeric", month: "long" })}</strong>
                <small>{dayItems.length === 0 ? "Nothing scheduled"
                  : `${dayItems.length} item${dayItems.length === 1 ? "" : "s"} · ${[...new Set(dayItems.map((i) => i.kind))].join(" · ")}`}</small>
              </div>
              <span className="dp-ofc-day-actions">
                <button type="button" className="dp-ofc-ghost" onClick={() => { setTaskDue(selectedDay); setModal("task"); }}><PlusIcon size={13} /> Task</button>
                <button type="button" className="dp-ofc-ghost" onClick={() => { setReminderAt(`${selectedDay}T09:00`); setModal("reminder"); }}><PlusIcon size={13} /> Reminder</button>
                <button type="button" className="dp-ofc-primary" onClick={() => { selectDay(selectedDay); setModal("meeting"); }}><PlusIcon size={13} /> Meeting</button>
              </span>
            </div>
            <div className="dp-ofc-day-list">
              {dayItems.map((item) => {
                const meeting = item.kind === "meeting" ? (state.meetings ?? []).find((m) => m.id === item.refId) : undefined;
                const task = item.kind === "task" ? state.tasks.find((t) => t.id === item.refId) : undefined;
                const reminder = item.kind === "reminder" ? state.reminders.find((r) => r.id === item.refId) : undefined;
                return (
                  <div key={item.id} className={`dp-ofc-day-row${item.done ? " done" : ""}`}>
                    <span className="dp-ofc-day-time">
                      {item.at === null ? "All day" : new Date(item.at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}
                      {item.endAt && <small>{new Date(item.endAt).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}</small>}
                    </span>
                    <span className={`dp-ofc-rem-icon dp-ofc-rem-icon--${item.kind === "meeting" ? "meeting" : item.kind === "task" ? "task" : item.kind === "event" ? "custom" : reminder?.kind ?? "custom"}`}>
                      {item.kind === "meeting" ? <CalendarIcon size={15} />
                        : item.kind === "task" ? <CheckSquareIcon size={15} />
                        : item.kind === "event" ? <CalendarIcon size={15} />
                        : <ReminderIcon kind={reminder?.kind ?? "custom"} size={15} />}
                    </span>
                    <span className="dp-ofc-rem-text"><strong>{item.title}</strong>
                      <small>{item.kind[0]?.toUpperCase() + item.kind.slice(1)}{item.detail ? ` · ${item.detail}` : ""}</small></span>
                    <span className="dp-ofc-day-row-actions">
                      {task && <input type="checkbox" checked={task.done} aria-label={`Mark ${task.title} done`}
                        onChange={() => toggleTask(task)} />}
                      {meeting && <button type="button" className="dp-ofc-ghost" onClick={() => setMeetingDetailId(meeting.id)}>Details</button>}
                      {item.link && <a className="dp-ofc-primary dp-ofc-join" href={item.link} target="_blank" rel="noreferrer">Join</a>}
                      {meeting?.status === "invited" && (<>
                        <button type="button" className="dp-ofc-primary" onClick={() => respondMeeting(meeting, "accepted")}>Accept</button>
                        <button type="button" className="dp-ofc-ghost" onClick={() => respondMeeting(meeting, "declined")}>Decline</button>
                      </>)}
                      {item.kind === "event" && (
                        <button type="button" aria-label={`Delete event ${item.title}`}
                          onClick={() => setState((st) => ({ ...st, events: st.events.filter((x) => x.id !== item.refId) }))}><CloseIcon size={12} /></button>
                      )}
                    </span>
                  </div>
                );
              })}
              {dayItems.length === 0 && (
                <div className="dp-ofc-notes-empty"><Mascot pose="idle" size={56} />
                  <strong>Free day</strong>
                  <span>No meetings, tasks or reminders on this date. Add one above.</span></div>
              )}
            </div>
          </section>
        </div>

      </section>

      <div className="dp-wd-grid3">
      <section className="dp-ofc-upcoming dp-wd-card">
        <div className="dp-ofc-reminders-head">
          <h3 className="dp-ofc-inline-icon"><ClockIcon size={17} /> Upcoming</h3>
          <small>one place, time order</small>
        </div>
        {upcomingItems.length === 0 && (
          <div className="dp-ofc-notes-empty"><Mascot pose="connected" size={64} />
            <strong>All clear</strong><span>Add a meeting, task or reminder above.</span></div>
        )}
        {upcomingItems.slice(0, 6).map((u) => (
          <div key={u.id} className={`dp-ofc-upcoming-row${u.overdue ? " overdue" : ""}`}>
            <span className={`dp-ofc-rem-icon dp-ofc-rem-icon--${u.kind === "meeting" ? "meeting" : u.kind === "task" ? "task" : "custom"}`}>
              {u.kind === "meeting" ? <CalendarIcon size={16} /> : u.kind === "task" ? <CheckSquareIcon size={16} />
                : u.kind === "note" ? <NoteIcon size={16} /> : <BellIcon size={16} />}
            </span>
            <span className="dp-ofc-rem-text"><strong>{u.title}</strong>
              <small>{u.at === Number.MAX_SAFE_INTEGER ? u.detail
                : `${new Date(u.at).toLocaleString([], { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })}${u.detail ? ` · ${u.detail}` : ""}${u.overdue ? " · overdue" : ""}`}</small></span>
            {u.link && <a className="dp-ofc-primary dp-ofc-join" href={u.link} target="_blank" rel="noreferrer">Join</a>}
            <button type="button" className="dp-ofc-ghost" onClick={() => openUpcoming(u)}>Open</button>
          </div>
        ))}
      </section>
        <section className="dp-ofc-checklist dp-wd-card">
          <div className="dp-wd-card-head">
            <h3 className="dp-ofc-inline-icon"><CheckSquareIcon size={17} /> Tasks</h3>
            <small>{inProgress} open · {dueToday} due today · weekly focus {focusPct}% · {completed} done</small>
            <button type="button" className="dp-ofc-ghost" onClick={() => { setTaskDue(selectedDay); setModal("task"); }}><PlusIcon size={13} /> Task</button>
          </div>
          <div className="dp-task-progress" aria-hidden="true"><span style={{ width: `${focusPct}%` }} /></div>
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
                <span className={`dp-ofc-tag dp-ofc-tag--${t.shared ? "shared" : "private"}`}>{t.shared ? "Team" : <><LockIcon size={11} /> Private</>}</span>
                <span className={`dp-priority dp-priority--${t.priority ?? "medium"}`}>{t.priority ?? "medium"}</span>
                {!t.done && <select className="dp-wd-handover" aria-label={`Hand over ${t.title}`} value={t.assigneeId ?? myId}
                  onChange={(e) => handover(t, e.target.value)}>
                  <option value={myId}>{myName} (me)</option>
                  {connectedPeers.map((m) => <option key={m.peer_id_hex} value={m.peer_id_hex}>{state.presence[m.peer_id_hex]?.name || m.display_name || "System"}</option>)}
                </select>}
                <small>{t.due ? new Date(`${t.due}T00:00`).toLocaleDateString([], { day: "numeric", month: "short" }) : ""}{t.assignee ? ` · ${t.assignee}` : ""}</small>
                <button type="button" aria-label="Delete task" onClick={() => {
                  setState((x) => ({ ...x, tasks: x.tasks.filter((y) => y.id !== t.id) }));
                  if (t.shared) send({ type: "shared-task-delete", taskId: t.id });
                }}><CloseIcon size={13} /></button>
              </li>
            ))}
            {state.tasks.length === 0 && <li className="dp-ofc-empty"><Mascot pose="empty" size={56} /> No tasks yet — add your first above.</li>}
          </ul>
        </section>
      <section className="dp-ofc-reminders dp-wd-card">
        <div className="dp-ofc-reminders-head">
          <h3 className="dp-ofc-inline-icon"><BellIcon size={17} /> Smart Reminders</h3>
          <small>{state.reminders.filter((r) => r.enabled !== false).length} active</small>
          <button type="button" className="dp-ofc-ghost" onClick={() => setModal("reminder")}><PlusIcon size={13} /> Reminder</button>
        </div>
        {state.reminders.length === 0 && <p className="dp-ofc-empty">No reminders yet — add one above.</p>}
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
      </section>
      </div>

      <section className="dp-wd-card dp-wd-meetings">
        <div className="dp-wd-card-head">
          <h3 className="dp-ofc-inline-icon"><CalendarIcon size={17} /> Meetings</h3>
          <small>invite, join, notes &amp; history</small>
          <span className="dp-ofc-chips">
            <button type="button" className={meetingFilter === "upcoming" ? "on" : ""} onClick={() => setMeetingFilter("upcoming")}>Upcoming</button>
            <button type="button" className={meetingFilter === "history" ? "on" : ""} onClick={() => setMeetingFilter("history")}>History</button>
          </span>
          <button type="button" className="dp-ofc-primary" onClick={() => setModal("meeting")}><PlusIcon size={13} /> Meeting</button>
        </div>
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
                <button type="button" className="dp-ofc-ghost dp-wd-meeting-details" onClick={() => setMeetingDetailId(m.id)}>Notes &amp; history</button>
              </article>
            ))}
            {(state.meetings ?? []).length === 0 && (
              <div className="dp-ofc-notes-empty"><Mascot pose="searching" size={56} />
                <strong>No meetings yet</strong><span>Schedule one and invite friendly systems.</span></div>
            )}
          </div>
      </section>

      <div className="dp-office-grid dp-ofc-office-grid">
        <section className="dp-office-card">
          <h3 className="dp-ofc-inline-icon"><MusicIcon size={16} /> Focus guard &amp; music</h3>
          <small>Focus sets you Busy + do-not-disturb until it ends; chat still lands in the bell.</small>
          <div className="dp-office-row">
            {[15, 25, 50].map((m) => <button key={m} type="button" onClick={() => startFocus(m)}>{m} min focus</button>)}
            {focusLeft !== null && focusLeft > 0 && <button type="button" onClick={stopFocus}>Stop focus</button>}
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
      </div>
      </>)}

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

      {modal === "meeting" && (
        <div className="dp-modal-backdrop" onClick={() => setModal(null)}>
          <div className="dp-modal dp-wd-modal dp-wd-modal--wide" role="dialog" aria-modal="true" aria-label="Schedule a meeting"
            onClick={(e) => e.stopPropagation()}>
            <div className="dp-wd-modal-head">
              <h3>Schedule a meeting</h3>
              <button type="button" aria-label="Close" onClick={() => setModal(null)}><CloseIcon size={14} /></button>
            </div>
          <form className="dp-ofc-meeting-form" onSubmit={(e) => { e.preventDefault(); createMeeting(); }}>
            <div className="dp-wd-templates" role="group" aria-label="Meeting templates">
              {[{ label: "Standup · 15m", title: "Team standup", mins: 15 },
                { label: "Review · 30m", title: "Review", mins: 30 },
                { label: "Focus block · 50m", title: "Focus block", mins: 50 }].map((tpl) => (
                <button key={tpl.label} type="button" className="dp-ofc-chipbtn"
                  onClick={() => { setMeetingTitle(tpl.title); setMeetingDuration(tpl.mins); }}>{tpl.label}</button>
              ))}
            </div>
            <label>Title
              <input ref={meetingTitleRef} autoFocus value={meetingTitle} onChange={(e) => setMeetingTitle(e.target.value)} placeholder="e.g. Q2 roadmap review" />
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
              <small>Invite friends <span className="dp-ofc-invite-hint">type a name, pick from suggestions</span></small>
              <div className="dp-ofc-invite-box"
                onBlur={(e) => { if (!e.currentTarget.contains(e.relatedTarget)) setInviteOpen(false); }}>
                {meetingInvitees.map((id) => (
                  <span key={id} className="dp-ofc-invite-chip">
                    <i className={`dp-presence-dot dp-presence-dot--${connectedPeers.some((m) => m.peer_id_hex === id) ? (state.presence[id]?.status ?? "online") : "offline"}`} />
                    {peerName(id)}
                    <button type="button" aria-label={`Remove ${peerName(id)}`}
                      onClick={() => setMeetingInvitees((ids) => ids.filter((i) => i !== id))}><CloseIcon size={11} /></button>
                  </span>
                ))}
                <input value={inviteQuery} role="combobox" aria-expanded={inviteOpen}
                  aria-label="Invite friends — type a name"
                  placeholder={meetingInvitees.length ? "Add another…" : "Type a name…"}
                  onFocus={() => setInviteOpen(true)}
                  onChange={(e) => { setInviteQuery(e.target.value); setInviteHi(0); setInviteOpen(true); }}
                  onKeyDown={(e) => {
                    if (e.key === "ArrowDown") { e.preventDefault(); setInviteOpen(true); setInviteHi((h) => Math.min(h + 1, inviteCandidates.length - 1)); }
                    else if (e.key === "ArrowUp") { e.preventDefault(); setInviteHi((h) => Math.max(h - 1, 0)); }
                    else if (e.key === "Enter" && inviteOpen && inviteCandidates[inviteHi]) {
                      e.preventDefault(); addInvitee(inviteCandidates[inviteHi].peer_id_hex);
                    } else if (e.key === "Backspace" && !inviteQuery && meetingInvitees.length) {
                      setMeetingInvitees((ids) => ids.slice(0, -1));
                    } else if (e.key === "Escape") setInviteOpen(false);
                  }} />
                {inviteOpen && (
                  <div className="dp-ofc-invite-suggest" role="listbox" aria-label="Friendly systems">
                    {inviteCandidates.map((x, i) => {
                      const connected = connectedPeers.some((m) => m.peer_id_hex === x.peer_id_hex);
                      return (
                        <button key={x.peer_id_hex} type="button" role="option" aria-selected={i === inviteHi}
                          className={i === inviteHi ? "hi" : ""}
                          onMouseEnter={() => setInviteHi(i)}
                          onClick={() => addInvitee(x.peer_id_hex)}>
                          <span className="dp-ofc-avatar dp-ofc-invite-avatar">{peerName(x.peer_id_hex).slice(0, 1).toUpperCase()}</span>
                          <span className="dp-ofc-rem-text"><strong>{peerName(x.peer_id_hex)}</strong>
                            <small>{connected ? "Connected for chat" : "Friendly system · invite queues offline"}</small></span>
                          <i className={`dp-presence-dot dp-presence-dot--${connected ? (state.presence[x.peer_id_hex]?.status ?? "online") : "offline"}`} />
                        </button>
                      );
                    })}
                    {inviteCandidates.length === 0 && (
                      <p>{friendlyPeers.length === 0
                        ? "No friendly systems yet — pair once from Discover."
                        : inviteQuery.trim() ? `No friendly system matches “${inviteQuery.trim()}”.` : "Everyone is already invited."}</p>
                    )}
                  </div>
                )}
              </div>
            </div>
{formConflicts.length > 0 && (
              <div className="dp-wd-conflict" role="alert">
                <span>Overlaps {formConflicts.map((c) => c.title).join(", ")}.</span>
                <button type="button" className="dp-ofc-ghost" onClick={applyNextFree}>Use next free slot</button>
              </div>
            )}
            <button type="submit" className="dp-ofc-primary dp-ofc-schedule-btn">
              <CalendarIcon size={15} /> Schedule &amp; invite
            </button>
            <small className="dp-ofc-form-note">Invite goes over the Work Desk channel (queued if offline), a heads-up lands in their chat, and a Join reminder fires 10 min before.</small>
          </form>

          </div>
        </div>
      )}
      {modal === "task" && (
        <div className="dp-modal-backdrop" onClick={() => setModal(null)}>
          <div className="dp-modal dp-wd-modal" role="dialog" aria-modal="true" aria-label="New task"
            onClick={(e) => e.stopPropagation()}>
            <div className="dp-wd-modal-head">
              <h3>New task</h3>
              <button type="button" aria-label="Close" onClick={() => setModal(null)}><CloseIcon size={14} /></button>
            </div>
            <form onSubmit={(e) => { e.preventDefault(); addTask(); }}>
          <div className="dp-ofc-addtask">
            <input ref={taskInputRef} autoFocus value={taskText} onChange={(e) => setTaskText(e.target.value)}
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
            </form>
          </div>
        </div>
      )}
      {modal === "reminder" && (
        <div className="dp-modal-backdrop" onClick={() => setModal(null)}>
          <div className="dp-modal dp-wd-modal" role="dialog" aria-modal="true" aria-label="New reminder"
            onClick={(e) => e.stopPropagation()}>
            <div className="dp-wd-modal-head">
              <h3>New reminder</h3>
              <button type="button" aria-label="Close" onClick={() => setModal(null)}><CloseIcon size={14} /></button>
            </div>
        <div className="dp-ofc-presets" role="group" aria-label="Reminder type">
          {REMINDER_PRESETS.map((preset) => (
            <button key={preset.kind} type="button" className={reminderKind === preset.kind ? "on" : ""}
              onClick={() => pickPreset(preset.kind)}><ReminderIcon kind={preset.kind} size={15} /> {preset.label}</button>
          ))}
        </div>
        <div className="dp-ofc-addtask">
          <input autoFocus value={reminderText} onChange={(e) => setReminderText(e.target.value)} placeholder="Reminder title…" />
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
        <h4 className="dp-wd-modal-sub">Calendar event</h4>
        <div className="dp-ofc-addtask">
          <input value={eventText} onChange={(e) => setEventText(e.target.value)} placeholder="Calendar event…" />
          <input type="date" value={eventDate} onChange={(e) => setEventDate(e.target.value)} aria-label="Event date" />
          <button type="button" className="dp-ofc-ghost" onClick={() => {
              if (!eventText.trim() || !eventDate) { onToast("warn", "Calendar", "Event title and date both needed."); return; }
              setState((st) => ({ ...st, events: [...st.events, { id: uid(), title: eventText.trim(), date: eventDate }] }));
              setEventText(""); setModal(null);
            }}>Add event</button>
        </div>

          </div>
        </div>
      )}
      {detailMeeting && (
        <div className="dp-modal-backdrop" onClick={() => setMeetingDetailId(null)}>
          <div className="dp-modal dp-wd-modal dp-wd-modal--wide" role="dialog" aria-modal="true" aria-label="Meeting details"
            onClick={(e) => e.stopPropagation()}>
            <div className="dp-wd-modal-head">
              <h3>{detailMeeting.title}</h3>
              <button type="button" aria-label="Close" onClick={() => setMeetingDetailId(null)}><CloseIcon size={14} /></button>
            </div>
            <p className="dp-wd-detail-meta">
              {new Date(detailMeeting.startAt).toLocaleString([], { weekday: "long", day: "numeric", month: "long", hour: "2-digit", minute: "2-digit" })}
              {" · "}{detailMeeting.durationMin} min · {detailMeeting.organizerId === myId ? "organized by you" : `by ${detailMeeting.organizer}`}
              {detailMeeting.inviteeNames.length ? ` · with ${detailMeeting.inviteeNames.join(", ")}` : ""} · {detailMeeting.status}
            </p>
            {detailMeeting.description && <p className="dp-wd-detail-meta">{detailMeeting.description}</p>}
            {detailMeeting.organizerId === myId && detailMeeting.inviteeIds.length > 0 && (
              <p className="dp-wd-detail-meta">{detailMeeting.inviteeIds.map((id) => `${peerName(id)}: ${detailMeeting.responses?.[id] ?? "waiting"}`).join(" · ")}</p>
            )}
            <div className="dp-wd-detail-actions">
              {detailMeeting.link && detailMeeting.status !== "cancelled" && (
                <a className="dp-ofc-primary dp-ofc-join" href={detailMeeting.link} target="_blank" rel="noreferrer">Join</a>)}
              {detailMeeting.status === "invited" && (<>
                <button type="button" className="dp-ofc-primary" onClick={() => respondMeeting(detailMeeting, "accepted")}>Accept</button>
                <button type="button" className="dp-ofc-ghost" onClick={() => respondMeeting(detailMeeting, "declined")}>Decline</button>
              </>)}
              {detailMeeting.organizerId === myId && detailMeeting.status !== "cancelled" && (<>
                <button type="button" className="dp-ofc-ghost" onClick={() => rescheduleMeeting(detailMeeting)}>Move to next free slot</button>
                <button type="button" className="dp-ofc-ghost" onClick={() => { cancelMeeting(detailMeeting); setMeetingDetailId(null); }}>Cancel meeting</button>
              </>)}
            </div>
            <label className="dp-wd-detail-notes">Meeting notes
              <textarea rows={4} value={notesDraft[detailMeeting.id] ?? detailMeeting.notes ?? ""}
                placeholder={"Notes from the meeting…\nAction: follow-up task"}
                onChange={(e) => setNotesDraft((d) => ({ ...d, [detailMeeting.id]: e.target.value }))} />
            </label>
            <span className="dp-ofc-meeting-note-actions">
              <button type="button" className="dp-ofc-ghost" onClick={() => saveMeetingNotes(detailMeeting)}>Save notes</button>
              <button type="button" className="dp-ofc-ghost" onClick={() => actionsToTasks(detailMeeting)}>Action lines to tasks</button>
            </span>
            <h4 className="dp-wd-modal-sub">History</h4>
            <ul className="dp-ofc-meeting-history">
              {detailMeeting.history.map((h, i) => (
                <li key={i}>{new Date(h.at).toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })} — {h.text}</li>
              ))}
            </ul>
          </div>
        </div>
      )}
    </div>
  );
}
