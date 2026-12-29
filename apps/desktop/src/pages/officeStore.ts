import { useSyncExternalStore } from "react";
import { sendOfficeEvent } from "../daemonClient";

/**
 * Central Work Desk store — the single owner of chat / groups /
 * tasks / reminders / notes / presence state.
 *
 * Identity is the stable peer id (hex), never the display name:
 * private channels are `private:<peerId>`, groups carry member
 * peer ids, and inbound events are attributed to the peer id the
 * backend reports for the session — a peer cannot impersonate
 * another by claiming a name. Private/group events are sent only
 * to their member peers (targeted send), never broadcast.
 *
 * The main window drains the backend inbox once (App-level engine)
 * and applies every event here, so nothing is lost when a page is
 * not open. Other windows (island, quick note) sync through the
 * `storage` event and re-read before writing, so a stale window
 * cannot overwrite newer state.
 */

export interface ChatAttachment { name: string; size: number; mime: string; dataUrl?: string }
export interface ChatMsg {
  id: string; from: string; fromId?: string; text: string; at: number; mine?: boolean; channel?: string;
  replyTo?: { id: string; from: string; text: string };
  /** emoji -> peer ids (legacy entries may hold display names). */
  reactions?: Record<string, string[]>;
  pinned?: boolean; starred?: boolean;
  edited?: boolean; deleted?: boolean; forwarded?: boolean;
  attachment?: ChatAttachment; voice?: { dataUrl: string; duration: number };
  /** Peer ids (legacy entries may hold display names). */
  readBy?: string[]; deliveredBy?: string[];
  /** True while queued in the outbox (peer offline). */
  queued?: boolean;
  /** Delivery proof timeline (epoch ms): sent -> delivered -> read. */
  sentAt?: number; deliveredAt?: number; readAt?: number;
}
export interface Group { id: string; name: string; members: string[]; memberIds?: string[] }
export interface Task {
  id: string; title: string; done: boolean; shared?: boolean; owner?: string; ownerId?: string;
  priority?: "low" | "medium" | "high"; due?: string; assignee?: string; assigneeId?: string;
  completedAt?: number;
}
export type ReminderKind = "water" | "stand" | "eye" | "stretch" | "medicine" | "meeting" | "task" | "custom";
export type ReminderRepeat = "none" | "interval" | "daily" | "weekdays" | "weekly";
export interface Reminder {
  id: string; title: string; at: string;
  kind?: ReminderKind; repeat?: ReminderRepeat;
  everyMinutes?: number; enabled?: boolean; snoozeUntil?: string;
  description?: string; link?: string;
}
export const REMINDER_PRESETS: Array<{ kind: ReminderKind; label: string; title: string; repeat: ReminderRepeat; everyMinutes?: number }> = [
  { kind: "water", label: "Water", title: "Drink water", repeat: "interval", everyMinutes: 60 },
  { kind: "stand", label: "Stand", title: "Stand up & walk", repeat: "interval", everyMinutes: 45 },
  { kind: "eye", label: "Eye break", title: "Eye break — look 20 ft away, 20 sec", repeat: "interval", everyMinutes: 20 },
  { kind: "stretch", label: "Stretch", title: "Stretch neck, shoulders & back", repeat: "interval", everyMinutes: 90 },
  { kind: "medicine", label: "Medicine", title: "Take medicine", repeat: "daily" },
  { kind: "meeting", label: "Meeting", title: "Meeting starts soon", repeat: "none" },
  { kind: "task", label: "Task", title: "Task due", repeat: "none" },
  { kind: "custom", label: "Custom", title: "", repeat: "none" },
];
export interface NoteItem { id: string; title: string; body: string; pinned?: boolean; updatedAt: number }
export interface CalEvent { id: string; title: string; date: string }
export type MeetingStatus = "invited" | "accepted" | "declined" | "cancelled";
export interface Meeting {
  id: string; title: string; startAt: string; durationMin: number;
  description?: string; link?: string;
  organizer: string; organizerId: string;
  inviteeIds: string[]; inviteeNames: string[];
  status: MeetingStatus;
  /** peerId -> response, for the organizer's view. */
  responses?: Record<string, "accepted" | "declined">;
  notes?: string;
  history: Array<{ at: number; text: string }>;
}
export interface PresenceInfo { name: string; status: "online" | "away" | "busy"; picture?: string; at: number }
export interface FriendList { id: string; name: string; memberIds: string[] }
export interface OutboxItem { id: string; peerId: string; json: string; at: number; msgId?: string; attempts?: number; nextRetryAt?: number }
export type AlertKind = "chat" | "mention" | "reaction" | "group" | "task" | "reminder" | "meeting" | "health" | "focus" | "board" | "poll" | "system";
export interface AlertItem { id: string; title: string; body?: string; at: number; read?: boolean;
  kind?: AlertKind; channel?: string; refId?: string; link?: string }
export interface OfficeState {
  chat: ChatMsg[]; groups: Group[]; notes: string; noteItems: NoteItem[]; tasks: Task[];
  reminders: Reminder[]; events: CalEvent[]; meetings: Meeting[]; board: string; boardAt?: number; boardFrom?: string;
  poll: { id?: string; question: string; options: string[]; votes: Record<string, number>; votesBy?: Record<string, string>; myVote?: string } | null;
  clipboardHistory: string[]; chatRead?: Record<string, number>;
  presence: Record<string, PresenceInfo>;
  friendLists: FriendList[];
  outbox: OutboxItem[];
  alerts: AlertItem[];
  focusEndsAt?: number | null;
  /** Latest island notice (chat/health/reminder), auto-expires. */
  notice?: { title: string; body?: string; at: number } | null;
  typing?: Record<string, { peerId: string; name: string; until: number }>;
  /** Privacy lock (PIN stored only as SHA-256 hash) + local audit
   *  trail of security-relevant actions. No message content ever. */
  privacy?: { pinHash?: string; locked?: boolean; autoLockMinutes?: number; lastUnlockAt?: number;
    failedAttempts?: number; lockoutUntil?: number };
  auditTrail?: Array<{ at: number; action: string; detail?: string }>;
}
export const OFFICE_KEY = "driftpad.office.v1";
export const emptyOffice: OfficeState = {
  chat: [], groups: [], notes: "", noteItems: [], tasks: [], reminders: [], events: [], meetings: [],
  board: "", poll: null, clipboardHistory: [], presence: {}, friendLists: [], outbox: [], alerts: [],
};
export const uid = () =>
  (typeof crypto !== "undefined" && "randomUUID" in crypto
    ? crypto.randomUUID().replace(/-/g, "").slice(0, 16)
    : Math.random().toString(36).slice(2, 10) + Date.now().toString(36).slice(-4));

/** Dev-only populated preview (?officeMock=1) for reference screenshots. */
function devOfficeSeed(): OfficeState | null {
  if (!import.meta.env.DEV || typeof window === "undefined") return null;
  if (new URLSearchParams(window.location.search).get("officeMock") !== "1") return null;
  const now = Date.now(); const today = new Date().toISOString().slice(0, 10);
  const seed: OfficeState = {
    ...emptyOffice,
    chat: [
      { id: "m1", from: "Priya Nair", fromId: "peer-priya", text: "Hi team. The updated Q2 roadmap is ready for review. Can everyone check the deck before 3 PM?", at: now - 11 * 60000, channel: "group:product", pinned: true },
      { id: "m2", from: "Jones Peter", fromId: "peer-me", text: "On it! Reviewed the slides — great progress on the metrics section.", at: now - 8 * 60000, mine: true, channel: "group:product", starred: true, reactions: { "❤️": ["peer-priya"], "👍": ["peer-alex", "peer-sarah"] }, readBy: ["peer-priya", "peer-alex"], deliveredBy: ["peer-priya", "peer-alex", "peer-sarah"], sentAt: now - 8 * 60000, deliveredAt: now - 7 * 60000, readAt: now - 5 * 60000 },
      { id: "m3", from: "Alex Morgan", fromId: "peer-alex", text: "I've added the new enterprise dashboard screens — file attached.", at: now - 6 * 60000, channel: "group:product", attachment: { name: "dashboard-screens.pdf", size: 18432, mime: "application/pdf" } },
      { id: "m4", from: "Priya Nair", fromId: "peer-priya", text: "Perfect, thank you! Let's finalize in today's standup.", at: now - 4 * 60000, channel: "group:product", replyTo: { id: "m1", from: "Priya Nair", text: "Hi team. The updated Q2 roadmap is ready for review." } },
      { id: "m5", from: "Priya Nair", fromId: "peer-priya", text: "That works! Let's sync at 3 PM", at: now - 21 * 60000, channel: "private:peer-priya" },
      { id: "m6", from: "Alex Morgan", fromId: "peer-alex", text: "Sent the design files", at: now - 55 * 60000, channel: "private:peer-alex" },
    ],
    groups: [
      { id: "product", name: "Product Team", members: ["Jones Peter", "Priya Nair", "Alex Morgan", "Sarah Chen", "Raj Patel"], memberIds: ["peer-me", "peer-priya", "peer-alex", "peer-sarah", "peer-raj"] },
      { id: "design", name: "Design Guild", members: ["Jones Peter", "Priya Nair", "Emma Wilson"], memberIds: ["peer-me", "peer-priya", "peer-emma"] },
    ],
    noteItems: [
      { id: "n1", title: "Standup notes", body: "Roadmap review at 3 PM.\nFinalize the Q2 deck and share updates with the team.", pinned: true, updatedAt: now - 3600000 },
      { id: "n2", title: "Ideas for DriftPad", body: "Quick note from the island.\nClipboard history polish.", updatedAt: now - 7200000 },
    ],
    tasks: [
      { id: "t1", title: "Finalize Q2 deck", done: true, shared: true, owner: "Priya Nair", priority: "high", due: today, assignee: "Jones Peter", completedAt: now - 3600000 },
      { id: "t2", title: "Review client feedback", done: true, shared: true, owner: "Alex Morgan", priority: "medium", due: today, completedAt: now - 7200000 },
      { id: "t3", title: "Team standup notes", done: false, shared: true, owner: "Jones Peter", priority: "medium", due: today },
      { id: "t4", title: "Submit expense report", done: false, priority: "low", due: today },
      { id: "t5", title: "Prepare demo for client", done: false, shared: true, owner: "Sarah Chen", priority: "high" },
      { id: "t6", title: "Water the plants", done: false, priority: "low" },
      { id: "t7", title: "Update DriftPad docs", done: true, priority: "medium", completedAt: now - 86400000 },
    ],
    reminders: [
      { id: "r1", kind: "meeting", title: "Q2 Review in 15 min", description: "Bring the updated deck.", link: "https://meet.example.com/q2-review", at: new Date(now + 15 * 60000).toISOString(), repeat: "none", enabled: true },
      { id: "r2", kind: "eye", title: "Eye break — look 20 ft away, 20 sec", at: new Date(now + 20 * 60000).toISOString(), repeat: "interval", everyMinutes: 20, enabled: true },
      { id: "r3", kind: "medicine", title: "Take medicine", at: new Date(now + 180 * 60000).toISOString(), repeat: "daily", enabled: true },
      { id: "r4", kind: "task", title: "Call with Alex at 3:00 PM", at: new Date(now + 120 * 60000).toISOString(), repeat: "weekdays", enabled: true },
    ],
    events: [{ id: "e1", title: "Product standup", date: today }],
    meetings: [
      { id: "mt1", title: "Q2 roadmap review", startAt: new Date(now + 8 * 60000).toISOString(), durationMin: 30,
        description: "Finalize the deck before the client demo.", link: "https://meet.example.com/q2-review",
        organizer: "Priya Nair", organizerId: "peer-priya", inviteeIds: ["peer-me", "peer-alex"],
        inviteeNames: ["Jones Peter", "Alex Morgan"], status: "invited",
        history: [{ at: now - 3600000, text: "Priya Nair invited you" }] },
      { id: "mt0", title: "Design sync", startAt: new Date(now - 86400000).toISOString(), durationMin: 45,
        organizer: "Jones Peter", organizerId: "peer-me", inviteeIds: ["peer-priya"], inviteeNames: ["Priya Nair"],
        status: "accepted", notes: "Dashboard screens approved.\nAction: share final files with the team.",
        history: [{ at: now - 90000000, text: "You created the meeting" }] },
    ],
    presence: {
      "peer-priya": { name: "Priya Nair", status: "online", at: now },
      "peer-alex": { name: "Alex Morgan", status: "away", at: now },
      "peer-sarah": { name: "Sarah Chen", status: "busy", at: now },
    },
    chatRead: { "group:product": now },
    alerts: [
      { id: "al1", kind: "chat", channel: "private:peer-priya", refId: "m5", title: "Priya Nair", body: "That works! Let's sync at 3 PM", at: now - 21 * 60000 },
      { id: "al2", kind: "chat", channel: "private:peer-alex", refId: "m6", title: "Alex Morgan", body: "Sent the design files", at: now - 55 * 60000 },
      { id: "al3", kind: "meeting", refId: "mt1", title: "Meeting invite", body: "Q2 roadmap review", at: now - 3600000 },
      { id: "al4", kind: "task", refId: "t3", title: "Task due today", body: "Team standup notes", at: now - 7200000 },
      { id: "al5", kind: "reminder", title: "Reminder", body: "Eye break — look 20 ft away, 20 sec", at: now - 10800000, read: true },
    ],
    typing: { "group:product": { peerId: "peer-sarah", name: "Sarah Chen", until: now + 600_000 } },
  };
  return seed;
}

function parseOffice(raw: string | null): OfficeState {
  if (!raw) return emptyOffice;
  try {
    const parsed = { ...emptyOffice, ...(JSON.parse(raw) as OfficeState) };
    if ((!parsed.noteItems || parsed.noteItems.length === 0) && parsed.notes?.trim()) {
      parsed.noteItems = [{ id: "legacy-note", title: "My note", body: parsed.notes, updatedAt: Date.now() }];
    }
    return parsed;
  } catch { return emptyOffice; }
}

export function loadOffice(): OfficeState {
  const seed = devOfficeSeed(); if (seed) return seed;
  try { return parseOffice(localStorage.getItem(OFFICE_KEY)); } catch { return emptyOffice; }
}

/** Persist, pruning inline media oldest-first only as far as needed
 *  if storage is full (newest attachments survive longest). */
export function saveOffice(s: OfficeState): boolean {
  try { localStorage.setItem(OFFICE_KEY, JSON.stringify(s)); return true; } catch { /* prune below */ }
  // Media carriers oldest-first; strip in quarters so a slightly
  // over-quota state keeps most of its recent media.
  const carriers = s.chat
    .filter((m) => m.attachment?.dataUrl || m.voice)
    .sort((a, b) => a.at - b.at)
    .map((m) => m.id);
  const strip = (ids: Set<string>, pictures: boolean): OfficeState => ({
    ...s,
    chat: s.chat.map((m) => (ids.has(m.id) ? {
      ...m,
      attachment: m.attachment ? { ...m.attachment, dataUrl: undefined } : undefined,
      voice: undefined,
    } : m)),
    presence: pictures
      ? Object.fromEntries(Object.entries(s.presence).map(([k, v]) => [k, { ...v, picture: undefined }]))
      : s.presence,
  });
  for (const frac of [0.25, 0.5, 0.75, 1]) {
    const ids = new Set(carriers.slice(0, Math.ceil(carriers.length * frac)));
    try { localStorage.setItem(OFFICE_KEY, JSON.stringify(strip(ids, frac === 1))); return true; } catch { /* strip more */ }
  }
  return false;
}

// ---- central store -------------------------------------------------------

let current: OfficeState = loadOffice();
let lastRaw: string | null = null;
try { lastRaw = localStorage.getItem(OFFICE_KEY); } catch { /* ignore */ }
const listeners = new Set<() => void>();
const isMock = () => devOfficeSeed() !== null;

function emit() { listeners.forEach((fn) => fn()); }

/** Adopt newer state written by another window, if any. */
function syncFromStorage() {
  if (isMock()) return;
  try {
    const raw = localStorage.getItem(OFFICE_KEY);
    if (raw && raw !== lastRaw) {
      lastRaw = raw;
      current = parseOffice(raw);
      emit();
    }
  } catch { /* ignore */ }
}

if (typeof window !== "undefined") {
  window.addEventListener("storage", (e) => { if (e.key === OFFICE_KEY) syncFromStorage(); });
}

export function getOffice(): OfficeState { return current; }

export function updateOffice(fn: (s: OfficeState) => OfficeState): OfficeState {
  syncFromStorage(); // never overwrite a newer window's state
  const next = fn(current);
  if (next === current) return current;
  current = next;
  if (!isMock()) {
    saveOffice(next);
    try { lastRaw = localStorage.getItem(OFFICE_KEY); } catch { /* ignore */ }
  }
  emit();
  return current;
}

export function useOfficeState(): OfficeState {
  return useSyncExternalStore(
    (cb) => { listeners.add(cb); return () => { listeners.delete(cb); }; },
    () => current,
    () => current,
  );
}

// ---- identity / addressing ----------------------------------------------

export interface OfficeIdentity { myId: string; myName: string }

/** Peer ids an event for `channel` must go to (null = desk broadcast). */
export function channelTargets(channel: string, state: OfficeState, myId: string): string[] | null {
  if (channel === "desk") return null;
  if (channel.startsWith("private:")) {
    const peer = channel.slice("private:".length);
    // Legacy name-based channel: cannot target safely; caller maps it.
    return peer && !peer.includes("|") ? [peer] : [];
  }
  if (channel.startsWith("group:")) {
    const g = state.groups.find((x) => `group:${x.id}` === channel);
    return (g?.memberIds ?? []).filter((id) => id !== myId);
  }
  return [];
}

const EPHEMERAL = new Set(["typing", "chat-read", "chat-delivered", "presence"]);

/**
 * Send an office event. `targets` null = broadcast to the desk;
 * otherwise only those peers receive it. Offline peers get the
 * event queued in the outbox (except ephemeral events) and it is
 * flushed when they reconnect — nothing is silently lost.
 * Returns how many peers it reached immediately.
 */
export async function sendOffice(
  identity: OfficeIdentity,
  event: Record<string, unknown>,
  targets: string[] | null,
  msgId?: string,
): Promise<number> {
  const json = JSON.stringify({ ...event, fromName: identity.myName, fromId: identity.myId, at: Date.now() });
  if (targets === null) {
    const n = await sendOfficeEvent(json);
    if (n === 0 && !EPHEMERAL.has(String(event.type))) {
      // Nobody connected: queue per known friendly peer is unknown
      // here; queue as desk item flushed to whoever connects next.
      updateOffice((s) => ({ ...s, outbox: [...s.outbox.slice(-99), { id: uid(), peerId: "*", json, at: Date.now(), msgId }] }));
    }
    return n;
  }
  let reached = 0;
  for (const peerId of targets) {
    const n = await sendOfficeEvent(json, peerId);
    if (n > 0) reached += 1;
    else if (!EPHEMERAL.has(String(event.type))) {
      updateOffice((s) => s.outbox.some((o) => o.peerId === peerId && o.json === json)
        ? s
        : { ...s, outbox: [...s.outbox.slice(-99), { id: uid(), peerId, json, at: Date.now(), msgId }] });
    }
  }
  return reached;
}

/** Exponential backoff so offline retries never spin (5s..5min). */
function backoff(item: OutboxItem): OutboxItem {
  const attempts = (item.attempts ?? 0) + 1;
  return { ...item, attempts, nextRetryAt: Date.now() + Math.min(300_000, 5000 * 2 ** Math.min(attempts, 6)) };
}

/** Manual "retry now" for one queued message: clears backoff. */
export function retryQueued(msgId: string): void {
  updateOffice((s) => ({ ...s, outbox: s.outbox.map((o) => o.msgId === msgId ? { ...o, nextRetryAt: 0 } : o) }));
}

/** Delivery proof for one of my messages, for the info panel. */
export function deliveryProof(m: ChatMsg, state: OfficeState): Array<{ label: string; at: number | null; done: boolean }> {
  const queued = state.outbox.some((o) => o.msgId === m.id);
  return [
    { label: queued ? "Queued — sends when they reconnect" : "Sent", at: queued ? null : (m.sentAt ?? m.at), done: !queued },
    { label: (m.deliveredBy ?? []).length ? `Delivered to ${(m.deliveredBy ?? []).length} system(s)` : "Delivered", at: m.deliveredAt ?? null, done: Boolean(m.deliveredAt || (m.deliveredBy ?? []).length) },
    { label: (m.readBy ?? []).length ? `Read by ${(m.readBy ?? []).length} system(s)` : "Read", at: m.readAt ?? null, done: Boolean(m.readAt || (m.readBy ?? []).length) },
  ];
}

/** Flush queued events to peers that are connected now. */
export async function flushOutbox(connectedPeerIds: string[]): Promise<void> {
  const state = getOffice();
  if (state.outbox.length === 0 || connectedPeerIds.length === 0) return;
  const remaining: OutboxItem[] = [];
  const sentMsgIds = new Set<string>();
  for (const item of state.outbox) {
    if (item.nextRetryAt && item.nextRetryAt > Date.now()) { remaining.push(item); continue; }
    if (item.peerId === "*") {
      const n = await sendOfficeEvent(item.json);
      if (n > 0) { if (item.msgId) sentMsgIds.add(item.msgId); continue; }
      remaining.push(backoff(item));
    } else if (connectedPeerIds.includes(item.peerId)) {
      const n = await sendOfficeEvent(item.json, item.peerId);
      if (n > 0) { if (item.msgId) sentMsgIds.add(item.msgId); continue; }
      remaining.push(backoff(item));
    } else remaining.push(item);
  }
  if (remaining.length !== state.outbox.length) {
    updateOffice((s) => ({
      ...s,
      outbox: remaining,
      chat: s.chat.map((m) => sentMsgIds.has(m.id) ? { ...m, queued: false, sentAt: m.sentAt ?? Date.now() } : m),
    }));
  }
}

// ---- inbound event application -------------------------------------------

export interface OfficeNotice { title: string; body?: string; kind: AlertKind; channel?: string; refId?: string; link?: string }

function displayName(state: OfficeState, peerId: string, claimed?: unknown): string {
  return state.presence[peerId]?.name
    || (typeof claimed === "string" && claimed.trim() ? claimed.trim().slice(0, 64) : "System");
}

/**
 * Canonical local channel for an inbound event. A private message
 * is addressed by its sender as `private:<recipient id>`; locally
 * the conversation is keyed by the other system, so it becomes
 * `private:<sender id>`. The legacy sender-keyed form is accepted
 * too. A channel naming a third system is spoofed -> null.
 */
export function inboundChannel(raw: unknown, peerId: string, myId: string): string | null {
  const ch = String(raw ?? "desk");
  if (ch === "desk" || ch.startsWith("group:")) return ch;
  if (ch === `private:${myId}` || ch === `private:${peerId}`) return `private:${peerId}`;
  return null;
}

/**
 * Apply one inbound event from `peerId` (backend-attributed).
 * Returns a notice for toast/island, or null. Events for channels
 * we are not a member of are dropped — and with targeted sending
 * they are never delivered to non-members in the first place.
 */
export function applyOfficeEvent(
  peerId: string,
  ev: Record<string, unknown>,
  identity: OfficeIdentity,
): OfficeNotice | null {
  if (!peerId || peerId === identity.myId) return null;
  const type = String(ev.type ?? "");
  let notice: OfficeNotice | null = null;

  updateOffice((s) => {
    const from = displayName(s, peerId, ev.fromName);
    switch (type) {
      case "presence": {
        const status = ev.status === "away" || ev.status === "busy" ? ev.status : "online";
        return {
          ...s,
          presence: {
            ...s.presence,
            [peerId]: {
              name: typeof ev.name === "string" && ev.name.trim() ? ev.name.trim().slice(0, 64) : from,
              status,
              picture: typeof ev.picture === "string" && ev.picture.startsWith("data:image/") && ev.picture.length < 60_000 ? ev.picture : undefined,
              at: Date.now(),
            },
          },
        };
      }
      case "group-create": {
        const g = ev.group as Group | undefined;
        if (!g || !Array.isArray(g.memberIds) || !g.memberIds.includes(identity.myId)) return s;
        if (!g.memberIds.includes(peerId)) return s; // creator must be a member
        notice = { title: "Added to group", body: String(g.name ?? "Group").slice(0, 64), kind: "group", channel: `group:${g.id}`, refId: String(g.id) };
        const clean: Group = {
          id: String(g.id), name: String(g.name ?? "Group").slice(0, 64),
          members: Array.isArray(g.members) ? g.members.map((m) => String(m).slice(0, 64)).slice(0, 64) : [],
          memberIds: g.memberIds.map((m) => String(m).slice(0, 128)).slice(0, 64),
        };
        return s.groups.some((x) => x.id === clean.id)
          ? { ...s, groups: s.groups.map((x) => x.id === clean.id ? clean : x) }
          : { ...s, groups: [...s.groups, clean] };
      }
      case "chat": {
        const ch = inboundChannel(ev.channel, peerId, identity.myId);
        if (!ch) return s;
        if (ch.startsWith("group:")) {
          const g = s.groups.find((x) => `group:${x.id}` === ch);
          if (!g || !(g.memberIds ?? []).includes(peerId)) return s;
        }
        const att = ev.attachment as ChatAttachment | undefined;
        const voi = ev.voice as ChatMsg["voice"];
        const rep = ev.replyTo as ChatMsg["replyTo"];
        const msg: ChatMsg = {
          id: String(ev.msgId ?? uid()).slice(0, 128), from, fromId: peerId,
          text: String(ev.text ?? "").slice(0, 4000),
          at: Math.min(Number(ev.at ?? Date.now()) || Date.now(), Date.now() + 5 * 60000), channel: ch,
          replyTo: rep && typeof rep.id === "string"
            ? { id: rep.id.slice(0, 128), from: String(rep.from ?? "").slice(0, 64), text: String(rep.text ?? "").slice(0, 300) }
            : undefined,
          attachment: att && typeof att.name === "string"
            ? { name: att.name.slice(0, 160), size: Math.max(0, Number(att.size ?? 0) || 0),
                mime: String(att.mime ?? "").slice(0, 80),
                dataUrl: typeof att.dataUrl === "string" && att.dataUrl.startsWith("data:") && att.dataUrl.length < 60_000 ? att.dataUrl : undefined }
            : undefined,
          voice: voi && typeof voi.dataUrl === "string" && voi.dataUrl.startsWith("data:audio/") && voi.dataUrl.length < 60_000
            ? { dataUrl: voi.dataUrl, duration: Math.min(120, Math.max(0, Number(voi.duration ?? 0) || 0)) }
            : undefined,
          forwarded: Boolean(ev.forwarded),
        };
        if (s.chat.some((m) => m.id === msg.id)) return s;
        const mentioned = identity.myName && msg.text.toLowerCase().includes(`@${identity.myName.toLowerCase()}`);
        notice = { title: mentioned ? `${from} mentioned you` : msg.replyTo ? `${from} replied` : from,
          body: msg.voice ? "Voice message" : msg.attachment ? `Attachment: ${msg.attachment.name}` : msg.text,
          kind: mentioned ? "mention" : "chat", channel: ch, refId: msg.id };
        return { ...s, chat: [...s.chat.slice(-399), msg] };
      }
      case "typing": {
        const ch = inboundChannel(ev.channel, peerId, identity.myId);
        if (!ch) return s;
        if (ch.startsWith("group:")) {
          const g = s.groups.find((x) => `group:${x.id}` === ch);
          if (!g || !(g.memberIds ?? []).includes(peerId)) return s;
        }
        return { ...s, typing: { ...(s.typing ?? {}), [ch]: { peerId, name: from, until: Date.now() + 3500 } } };
      }
      case "chat-react": case "chat-edit": case "chat-delete": case "chat-pin":
      case "chat-read": case "chat-delivered": {
        const ids = new Set(((ev.msgIds as string[] | undefined) ?? [String(ev.msgId ?? "")]).map(String));
        const target = s.chat.find((m) => ids.has(m.id));
        if (target && type === "chat-react" && ev.on && (target.mine || target.fromId === identity.myId))
          notice = { title: `${from} reacted ${String(ev.emoji ?? "")}`, body: target.text.slice(0, 120), kind: "reaction", channel: target.channel ?? "desk", refId: `react:${target.id}:${peerId}` };
        else if (target && type === "chat-pin" && ev.on)
          notice = { title: `${from} pinned a message`, body: target.text.slice(0, 120), kind: "chat", channel: target.channel ?? "desk", refId: `pin:${target.id}` };
        else if (target && type === "chat-edit" && target.fromId === peerId)
          notice = { title: `${from} edited a message`, body: String(ev.text ?? "").slice(0, 120), kind: "chat", channel: target.channel ?? "desk", refId: `edit:${target.id}:${Date.now()}` };
        else if (target && type === "chat-delete" && target.fromId === peerId)
          notice = { title: `${from} deleted a message`, kind: "chat", channel: target.channel ?? "desk", refId: `del:${target.id}` };
        return {
          ...s,
          chat: s.chat.map((m) => {
            if (!ids.has(m.id)) return m;
            // A peer may only touch messages in channels they belong
            // to: private = the two participants, group = members.
            const mch = m.channel ?? "desk";
            if (mch.startsWith("private:") && mch !== `private:${peerId}` && m.fromId !== peerId) return m;
            if (mch.startsWith("group:")) {
              const g = s.groups.find((x) => `group:${x.id}` === mch);
              if (!g || !(g.memberIds ?? []).includes(peerId)) return m;
            }
            // Read/delivered receipts only count from recipients,
            // never from the message author themselves.
            if ((type === "chat-read" || type === "chat-delivered") && m.fromId === peerId) return m;
            if (type === "chat-react") {
              const reactions = { ...(m.reactions ?? {}) };
              const emoji = String(ev.emoji ?? "").slice(0, 16); if (!emoji) return m;
              const who = new Set(reactions[emoji] ?? []);
              if (ev.on) who.add(peerId); else who.delete(peerId);
              if (who.size) reactions[emoji] = [...who]; else delete reactions[emoji];
              return { ...m, reactions };
            }
            // Only the original sender (by peer id) may edit/delete.
            if (type === "chat-edit") return m.fromId === peerId && !m.deleted ? { ...m, text: String(ev.text ?? m.text).slice(0, 4000), edited: true } : m;
            if (type === "chat-delete") return m.fromId === peerId ? { ...m, deleted: true, text: "", attachment: undefined, voice: undefined } : m;
            if (type === "chat-pin") return { ...m, pinned: Boolean(ev.on) };
            if (type === "chat-read") return { ...m, queued: false, readAt: m.readAt ?? Date.now(), deliveredAt: m.deliveredAt ?? Date.now(), readBy: [...new Set([...(m.readBy ?? []), peerId])], deliveredBy: [...new Set([...(m.deliveredBy ?? []), peerId])] };
            return { ...m, queued: false, deliveredAt: m.deliveredAt ?? Date.now(), deliveredBy: [...new Set([...(m.deliveredBy ?? []), peerId])] };
          }),
        };
      }
      case "shared-task": {
        const task = ev.task as Task | undefined;
        if (!task?.id) return s;
        const existingTask = s.tasks.find((t) => t.id === String(task.id));
        // Never let a peer overwrite a private local task, or a
        // shared task owned by someone else, by reusing its id.
        if (existingTask && (!existingTask.shared || (existingTask.ownerId && existingTask.ownerId !== peerId))) return s;
        const clean: Task = {
          id: String(task.id).slice(0, 128),
          title: String(task.title ?? "Task").slice(0, 200),
          done: Boolean(task.done), shared: true, owner: from, ownerId: peerId,
          priority: task.priority === "low" || task.priority === "high" ? task.priority : "medium",
          due: typeof task.due === "string" ? task.due.slice(0, 40) : undefined,
          assignee: typeof task.assignee === "string" ? task.assignee.slice(0, 64) : undefined,
          assigneeId: typeof task.assigneeId === "string" ? task.assigneeId.slice(0, 128) : undefined,
          completedAt: task.done ? Number(task.completedAt ?? Date.now()) : undefined,
        };
        notice = { title: clean.done ? "Shared task completed" : "Shared task updated", body: clean.title, kind: "task", refId: `task:${clean.id}:${clean.done ? "done" : Date.now()}` };
        return s.tasks.some((t) => t.id === clean.id)
          ? { ...s, tasks: s.tasks.map((t) => t.id === clean.id ? { ...clean, assignee: t.assignee, assigneeId: t.assigneeId } : t) }
          : { ...s, tasks: [...s.tasks, clean] };
      }
      case "shared-task-delete": {
        const id = String(ev.taskId ?? "");
        const existing = s.tasks.find((t) => t.id === id);
        if (!existing || (existing.ownerId && existing.ownerId !== peerId)) return s;
        notice = { title: "Shared task removed", body: existing.title, kind: "task", refId: `task-del:${id}` };
        return { ...s, tasks: s.tasks.filter((t) => t.id !== id) };
      }
      case "board": {
        // Clamp: a far-future timestamp would poison last-writer-wins
        // and block every later legitimate board update.
        const at = Math.min(Number(ev.at ?? 0) || 0, Date.now() + 5 * 60000);
        if (at && (s.boardAt ?? 0) > at) return s; // last-writer-wins
        notice = { title: "Team board updated", body: from, kind: "board", refId: `board:${at || Date.now()}` };
        return { ...s, board: String(ev.text ?? "").slice(0, 4000), boardAt: at || Date.now(), boardFrom: from };
      }
      case "poll": {
        const options = Array.isArray(ev.options) ? ev.options.map((o) => String(o).slice(0, 80)).slice(0, 6) : [];
        if (!options.length) return s;
        notice = { title: "New poll", body: String(ev.question ?? ""), kind: "poll", refId: `poll:${String(ev.pollId ?? "")}` };
        return { ...s, poll: { id: String(ev.pollId ?? uid()), question: String(ev.question ?? "").slice(0, 200), options, votes: {}, votesBy: {} } };
      }
      case "poll-vote": {
        if (!s.poll || (ev.pollId && s.poll.id && String(ev.pollId) !== s.poll.id)) return s;
        const option = String(ev.option ?? "");
        if (!s.poll.options.includes(option)) return s;
        const votesBy = { ...(s.poll.votesBy ?? {}), [peerId]: option };
        const votes: Record<string, number> = {};
        for (const o of Object.values(votesBy)) votes[o] = (votes[o] ?? 0) + 1;
        if (s.poll.myVote) votes[s.poll.myVote] = (votes[s.poll.myVote] ?? 0) + 1;
        notice = { title: "Poll vote", body: `${from} voted ${option}`, kind: "poll", refId: `poll-vote:${s.poll.id ?? ""}:${peerId}:${option}` };
        return { ...s, poll: { ...s.poll, votesBy, votes } };
      }
      case "meeting-invite": {
        const m = ev.meeting as Meeting | undefined;
        if (!m?.id || !Array.isArray(m.inviteeIds) || !m.inviteeIds.includes(identity.myId)) return s;
        if (m.organizerId !== peerId) return s; // organizer is the sender
        const clean: Meeting = {
          id: String(m.id), title: String(m.title ?? "Meeting").slice(0, 120),
          startAt: String(m.startAt ?? ""), durationMin: Math.min(480, Math.max(5, Number(m.durationMin ?? 30))),
          description: typeof m.description === "string" ? m.description.slice(0, 1000) : undefined,
          link: typeof m.link === "string" && /^https:\/\//.test(m.link) ? m.link.slice(0, 500) : undefined,
          organizer: from, organizerId: peerId,
          inviteeIds: m.inviteeIds.map(String), inviteeNames: Array.isArray(m.inviteeNames) ? m.inviteeNames.map(String) : [],
          status: "invited", notes: typeof m.notes === "string" ? m.notes.slice(0, 4000) : undefined,
          history: [{ at: Date.now(), text: `${from} invited you` }],
        };
        const existing = s.meetings.find((x) => x.id === clean.id);
        notice = { title: existing ? "Meeting updated" : "Meeting invite", body: clean.title, kind: "meeting", refId: `meeting:${clean.id}:${clean.startAt}`, link: clean.link };
        return existing
          ? { ...s, meetings: s.meetings.map((x) => x.id === clean.id
              ? { ...clean, status: x.status === "cancelled" ? "cancelled" : x.status, notes: x.notes ?? clean.notes,
                  history: [...x.history, { at: Date.now(), text: `${from} updated the meeting` }].slice(-30) } : x) }
          : { ...s, meetings: [...s.meetings, clean] };
      }
      case "meeting-response": {
        const id = String(ev.meetingId ?? "");
        const response = ev.response === "declined" ? "declined" : "accepted";
        const existing = s.meetings.find((x) => x.id === id);
        if (!existing || existing.organizerId !== identity.myId || !existing.inviteeIds.includes(peerId)) return s;
        notice = { title: "Meeting response", body: `${from} ${response} ${existing.title}`, kind: "meeting", refId: `meeting-resp:${id}:${peerId}:${response}` };
        return { ...s, meetings: s.meetings.map((x) => x.id === id
          ? { ...x, responses: { ...(x.responses ?? {}), [peerId]: response },
              history: [...x.history, { at: Date.now(), text: `${from} ${response}` }].slice(-30) } : x) };
      }
      case "meeting-cancel": {
        const id = String(ev.meetingId ?? "");
        const existing = s.meetings.find((x) => x.id === id);
        if (!existing || existing.organizerId !== peerId) return s;
        notice = { title: "Meeting cancelled", body: existing.title, kind: "meeting", refId: `meeting-cancel:${id}` };
        return { ...s, meetings: s.meetings.map((x) => x.id === id
          ? { ...x, status: "cancelled" as MeetingStatus,
              history: [...x.history, { at: Date.now(), text: `${from} cancelled the meeting` }].slice(-30) } : x) };
      }
      case "music": return s; // handled by engine (media keys)
      default: return s;
    }
  });
  return notice;
}

// ---- upcoming (one place: meetings + reminders + tasks + notes) -------

export interface UpcomingItem {
  id: string; kind: "meeting" | "reminder" | "task" | "note";
  title: string; at: number; detail?: string; link?: string; overdue?: boolean;
}

/** Everything coming up, combined and time-ordered — no hunting
 *  across tabs. Pinned notes ride along at the end. */
export function buildUpcoming(state: OfficeState, now: number): UpcomingItem[] {
  const items: UpcomingItem[] = [];
  for (const m of state.meetings ?? []) {
    if (m.status === "cancelled" || m.status === "declined") continue;
    const at = new Date(m.startAt).getTime();
    if (!Number.isFinite(at) || at + m.durationMin * 60000 < now) continue;
    items.push({ id: `meeting:${m.id}`, kind: "meeting", title: m.title, at, link: m.link,
      detail: `${m.durationMin} min · ${m.organizer}${m.status === "invited" ? " · invite pending" : ""}`,
      overdue: at < now });
  }
  for (const r of state.reminders) {
    if (r.enabled === false) continue;
    const at = new Date(r.snoozeUntil ?? r.at).getTime();
    if (!Number.isFinite(at)) continue;
    items.push({ id: `reminder:${r.id}`, kind: "reminder", title: r.title, at, link: r.link,
      detail: r.description || (r.repeat === "interval" ? `every ${r.everyMinutes ?? 60} min` : r.repeat && r.repeat !== "none" ? r.repeat : undefined),
      overdue: at < now });
  }
  for (const t of state.tasks) {
    if (t.done || !t.due) continue;
    const at = new Date(`${t.due}T09:00`).getTime();
    if (!Number.isFinite(at)) continue;
    items.push({ id: `task:${t.id}`, kind: "task", title: t.title, at,
      detail: `${t.priority ?? "medium"} priority${t.assignee ? ` · ${t.assignee}` : ""}${t.shared ? " · shared" : ""}`,
      overdue: at < now });
  }
  items.sort((a, b) => a.at - b.at);
  for (const n of (state.noteItems ?? []).filter((x) => x.pinned)) {
    items.push({ id: `note:${n.id}`, kind: "note", title: n.title || "Untitled note",
      at: Number.MAX_SAFE_INTEGER, detail: "Pinned note" });
  }
  return items;
}

// ---- one day, unified (calendar date click) ------------------------------

export interface DayItem {
  id: string; refId: string;
  kind: "meeting" | "reminder" | "task" | "event";
  title: string;
  /** Epoch ms on the selected day; null = all-day (tasks/events). */
  at: number | null;
  endAt?: number; detail?: string; link?: string; done?: boolean;
}

const localDayKey = (d: Date) =>
  `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;

/** Does a reminder land on `dayKey` (local YYYY-MM-DD)? Repeats are
 *  projected forward from their start date at the same time of day. */
function reminderOnDay(r: Reminder, dayKey: string): number | null {
  if (r.enabled === false) return null;
  const start = new Date(r.snoozeUntil ?? r.at);
  if (!Number.isFinite(start.getTime())) return null;
  if (r.snoozeUntil) return localDayKey(start) === dayKey ? start.getTime() : null;
  const [y, mo, d] = dayKey.split("-").map(Number);
  const day = new Date(y ?? 1970, (mo ?? 1) - 1, d ?? 1);
  const startDay = new Date(start.getFullYear(), start.getMonth(), start.getDate());
  if (day.getTime() < startDay.getTime()) return null;
  const at = new Date(y ?? 1970, (mo ?? 1) - 1, d ?? 1, start.getHours(), start.getMinutes()).getTime();
  switch (r.repeat ?? "none") {
    case "none": return localDayKey(start) === dayKey ? start.getTime() : null;
    case "daily": case "interval": return at;
    case "weekdays": return [0, 6].includes(day.getDay()) ? null : at;
    case "weekly": return day.getDay() === start.getDay() ? at : null;
    default: return null;
  }
}

/** Full schedule for one calendar day: meetings, reminders, due
 *  tasks and events combined — all-day first, then time order. */
export function buildDaySchedule(state: OfficeState, dayKey: string): DayItem[] {
  const items: DayItem[] = [];
  for (const e of state.events) {
    if (e.date === dayKey) items.push({ id: `event:${e.id}`, refId: e.id, kind: "event", title: e.title, at: null, detail: "Calendar event" });
  }
  for (const t of state.tasks) {
    if (t.due === dayKey) items.push({ id: `task:${t.id}`, refId: t.id, kind: "task", title: t.title, at: null,
      done: t.done, detail: `${t.priority ?? "medium"} priority${t.assignee ? ` · ${t.assignee}` : ""}${t.shared ? " · shared" : ""}` });
  }
  for (const m of state.meetings ?? []) {
    const at = new Date(m.startAt).getTime();
    if (!Number.isFinite(at) || m.status === "cancelled") continue;
    if (localDayKey(new Date(at)) !== dayKey) continue;
    items.push({ id: `meeting:${m.id}`, refId: m.id, kind: "meeting", title: m.title, at,
      endAt: at + m.durationMin * 60000, link: m.link,
      detail: `${m.durationMin} min · ${m.organizer}${m.inviteeNames.length ? ` · with ${m.inviteeNames.join(", ")}` : ""}${m.status === "invited" ? " · invite pending" : m.status === "declined" ? " · declined" : ""}` });
  }
  for (const r of state.reminders) {
    const at = reminderOnDay(r, dayKey);
    if (at === null) continue;
    items.push({ id: `reminder:${r.id}`, refId: r.id, kind: "reminder", title: r.title, at, link: r.link,
      detail: r.description || (r.repeat === "interval" ? `every ${r.everyMinutes ?? 60} min` : r.repeat && r.repeat !== "none" ? r.repeat : undefined) });
  }
  const rank = { event: 0, task: 1, reminder: 2, meeting: 3 } as const;
  items.sort((a, b) => (a.at ?? -1) - (b.at ?? -1) || rank[a.kind] - rank[b.kind] || a.title.localeCompare(b.title));
  return items;
}

/** Days of a month that carry anything, for calendar dots.
 *  Single pass over items (was: full day-schedule rebuild per day). */
export function monthDayKinds(state: OfficeState, year: number, month: number): Map<number, Set<DayItem["kind"]>> {
  const out = new Map<number, Set<DayItem["kind"]>>();
  const add = (day: number, kind: DayItem["kind"]) => {
    let set = out.get(day); if (!set) { set = new Set(); out.set(day, set); } set.add(kind);
  };
  const prefix = `${year}-${String(month + 1).padStart(2, "0")}-`;
  const dayOfKey = (key?: string) => (key?.startsWith(prefix) ? Number(key.slice(8, 10)) : 0);
  for (const e of state.events) { const d = dayOfKey(e.date); if (d) add(d, "event"); }
  for (const t of state.tasks) { const d = dayOfKey(t.due); if (d) add(d, "task"); }
  for (const m of state.meetings ?? []) {
    if (m.status === "cancelled") continue;
    const at = new Date(m.startAt);
    if (Number.isFinite(at.getTime()) && at.getFullYear() === year && at.getMonth() === month) add(at.getDate(), "meeting");
  }
  const days = new Date(year, month + 1, 0).getDate();
  for (const r of state.reminders) {
    if (r.enabled === false) continue;
    for (let d = 1; d <= days; d++) {
      const key = `${prefix}${String(d).padStart(2, "0")}`;
      if (reminderOnDay(r, key) !== null) add(d, "reminder");
    }
  }
  return out;
}

// ---- smart capture + scheduling intelligence ---------------------------

export interface QuickCapture {
  kind: "meeting" | "task" | "reminder" | "note";
  title: string;
  /** Epoch ms for meeting/reminder; due-day start for tasks. */
  at: number;
  due: string;
  durationMin: number;
  inviteName?: string;
}

/** Parse one line like "tomorrow 3pm meeting Priya" / "task submit
 *  report friday" / "remind water in 15 min" into a real item.
 *  Deterministic and local — no guessing beyond date/time words. */
export function parseQuickCapture(input: string, now: number, selectedDay?: string): QuickCapture | null {
  let text = ` ${input.trim()} `;
  if (!text.trim()) return null;
  const lower = text.toLowerCase();
  const kind: QuickCapture["kind"] = /\b(note|jot)\b/.test(lower) ? "note"
    : /\b(remind|reminder)\b/.test(lower) ? "reminder"
    : /\b(meeting|meet|call|sync|standup|stand-up|review|demo)\b/.test(lower) ? "meeting"
    : "task";
  const base = new Date(now);
  let day = selectedDay ? new Date(`${selectedDay}T00:00`) : new Date(base.getFullYear(), base.getMonth(), base.getDate());
  let explicitDay = Boolean(selectedDay);
  const inDays = lower.match(/\bin\s+(\d{1,2})\s*(day|days|week|weeks)\b/);
  if (inDays) { day = new Date(base.getFullYear(), base.getMonth(), base.getDate() + Number(inDays[1]) * (/week/.test(inDays[2] ?? "") ? 7 : 1)); explicitDay = true; }
  else if (/\btomorrow\b/.test(lower)) { day = new Date(base.getFullYear(), base.getMonth(), base.getDate() + 1); explicitDay = true; }
  else if (/\btoday\b/.test(lower)) { day = new Date(base.getFullYear(), base.getMonth(), base.getDate()); explicitDay = true; }
  else {
    const days = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];
    const di = days.findIndex((d) => new RegExp(`\\b${d}\\b`).test(lower));
    if (di >= 0) {
      // "next friday" always means the coming week's, never today.
      const add = ((di - base.getDay() + 7) % 7) + (/\bnext\s+/.test(lower) ? 7 : 0);
      day = new Date(base.getFullYear(), base.getMonth(), base.getDate() + add);
      explicitDay = true;
    }
  }
  let at: number | null = null;
  const rel = lower.match(/\bin\s+(\d{1,3})\s*(min|mins|minutes|hour|hours|hr|hrs)\b/);
  if (rel) at = now + Number(rel[1]) * (/hour|hr/.test(rel[2] ?? "") ? 3600000 : 60000);
  const tm = lower.match(/\b(\d{1,2})(?::(\d{2}))?\s*(am|pm)\b/) ?? lower.match(/\b([01]?\d|2[0-3]):([0-5]\d)\b/)
    ?? (/\bnoon\b/.test(lower) ? ["noon", "12", "0"] as unknown as RegExpMatchArray
      : /\bmidnight\b/.test(lower) ? ["midnight", "0", "0"] as unknown as RegExpMatchArray : null);
  if (at === null && tm) {
    let hour = Number(tm[1]); const minute = Number(tm[2] ?? 0);
    if (tm[3] === "pm" && hour < 12) hour += 12;
    if (tm[3] === "am" && hour === 12) hour = 0;
    const when = new Date(day.getFullYear(), day.getMonth(), day.getDate(), hour, minute);
    if (!explicitDay && when.getTime() <= now) when.setDate(when.getDate() + 1);
    at = when.getTime();
  }
  if (at === null) {
    at = kind === "reminder" ? now + 3600000
      : new Date(day.getFullYear(), day.getMonth(), day.getDate(), 10, 0).getTime();
    if (kind === "meeting" && at <= now) at = now + 3600000;
  }
  const dur = lower.match(/\bfor\s+(\d{1,3})\s*(min|mins|minutes|hour|hours)\b/);
  const durationMin = dur ? Number(dur[1]) * (/hour/.test(dur[2] ?? "") ? 60 : 1) : 30;
  let inviteName: string | undefined;
  const withM = text.match(/\bwith\s+([A-Za-z][A-Za-z .'-]{0,40}?)(?=\s+(?:tomorrow|today|at|on|for|in)\b|$)/i);
  if (kind === "meeting" && withM) inviteName = (withM[1] ?? "").trim();
  text = text
    .replace(/\b(tomorrow|today|sunday|monday|tuesday|wednesday|thursday|friday|saturday)\b/gi, " ")
    .replace(/\bin\s+\d{1,3}\s*(min|mins|minutes|hour|hours|hr|hrs)\b/gi, " ")
    .replace(/\bin\s+\d{1,2}\s*(day|days|week|weeks)\b/gi, " ")
    .replace(/\b(next|noon|midnight)\b/gi, " ")
    .replace(/\bfor\s+\d{1,3}\s*(min|mins|minutes|hour|hours)\b/gi, " ")
    .replace(/\b\d{1,2}(?::\d{2})?\s*(am|pm)\b/gi, " ")
    .replace(/\b([01]?\d|2[0-3]):[0-5]\d\b/g, " ")
    .replace(/^\s*(task|todo|remind me to|remind|reminder|meeting|note)\b[:\s-]*/i, " ")
    .replace(/\s+/g, " ").trim();
  if (inviteName && !/\bwith\b/i.test(text)) text = `${text} with ${inviteName}`.trim();
  const title = text || (kind === "meeting" ? "Meeting" : kind === "reminder" ? "Reminder" : kind === "note" ? "Note" : "Task");
  const dueDate = new Date(at);
  return { kind, title: title[0]?.toUpperCase() + title.slice(1), at, due: localDayKey(dueDate), durationMin, inviteName };
}

/** Meetings that overlap [start, start+duration) — cancelled and
 *  declined meetings never block a slot. */
export function meetingConflicts(state: OfficeState, start: number, durationMin: number, excludeId?: string): Meeting[] {
  const end = start + durationMin * 60000;
  return (state.meetings ?? []).filter((m) => {
    if (m.id === excludeId || m.status === "cancelled" || m.status === "declined") return false;
    const ms = new Date(m.startAt).getTime();
    return Number.isFinite(ms) && ms < end && start < ms + m.durationMin * 60000;
  }).sort((a, b) => a.startAt.localeCompare(b.startAt));
}

/** First free slot at/after `from` for `durationMin`, inside
 *  09:00–20:00 local days. Busy intervals are sorted once and swept
 *  (was: full conflict rescan + sort per candidate), and the result
 *  is aligned to a 5-minute boundary. */
export function nextFreeSlot(state: OfficeState, from: number, durationMin: number, excludeId?: string): number {
  const busy = (state.meetings ?? [])
    .filter((m) => m.id !== excludeId && m.status !== "cancelled" && m.status !== "declined")
    .map((m) => { const a = new Date(m.startAt).getTime(); return [a, a + m.durationMin * 60000] as const; })
    .filter(([a, b]) => Number.isFinite(a) && b > from)
    .sort((x, y) => x[0] - y[0]);
  const align = (t: number) => Math.ceil(t / 300000) * 300000;
  let start = align(from);
  let i = 0;
  for (let guard = 0; guard < 10000; guard++) {
    const d = new Date(start);
    const dayStart = new Date(d.getFullYear(), d.getMonth(), d.getDate(), 9, 0).getTime();
    const dayEnd = new Date(d.getFullYear(), d.getMonth(), d.getDate(), 20, 0).getTime();
    if (start < dayStart) { start = dayStart; continue; }
    if (start + durationMin * 60000 > dayEnd) {
      start = new Date(d.getFullYear(), d.getMonth(), d.getDate() + 1, 9, 0).getTime();
      continue;
    }
    while (i < busy.length && (busy[i]?.[1] ?? 0) <= start) i++;
    const clash = busy[i];
    if (!clash || clash[0] >= start + durationMin * 60000) return start;
    start = align(clash[1]);
  }
  return start;
}

// ---- reminders -----------------------------------------------------------

/** Next state of a reminder after it fires at `now`.
 *  Interval repeats keep their schedule phase (every 15 min from
 *  09:00 stays on :00/:15/:30/:45 even if one fires late) instead
 *  of drifting by the lateness; daily/weekly use calendar arithmetic
 *  so the local time-of-day survives DST changes. */
export function advanceReminder(r: Reminder, now: number): Reminder {
  const base = new Date(r.at).getTime();
  const from = Number.isFinite(base) ? base : now;
  const stepDays = (days: number) => {
    const d = new Date(from);
    do { d.setDate(d.getDate() + days); } while (d.getTime() <= now);
    return d.toISOString();
  };
  switch (r.repeat ?? "none") {
    case "interval": {
      const step = Math.max(1, r.everyMinutes ?? 60) * 60000;
      const k = Math.max(1, Math.floor((now - from) / step) + 1);
      return { ...r, at: new Date(from + k * step).toISOString(), snoozeUntil: undefined };
    }
    case "daily": return { ...r, at: stepDays(1), snoozeUntil: undefined };
    case "weekly": return { ...r, at: stepDays(7), snoozeUntil: undefined };
    case "weekdays": {
      const d = new Date(from);
      do { d.setDate(d.getDate() + 1); } while (d.getTime() <= now || [0, 6].includes(d.getDay()));
      return { ...r, at: d.toISOString(), snoozeUntil: undefined };
    }
    default: return { ...r, enabled: false, snoozeUntil: undefined };
  }
}

/** Earliest due reminder (not merely the first in list order). */
export function dueReminder(state: OfficeState, now: number): Reminder | undefined {
  let best: Reminder | undefined; let bestAt = Infinity;
  for (const r of state.reminders) {
    if (r.enabled === false || !r.at) continue;
    const at = new Date(r.snoozeUntil ?? r.at).getTime();
    if (Number.isFinite(at) && at <= now && at < bestAt) { best = r; bestAt = at; }
  }
  return best;
}

/** Snooze never pulls a future reminder earlier. */
export function snoozeReminderAt(r: Reminder, minutes: number, now: number): string {
  const due = new Date(r.snoozeUntil ?? r.at).getTime();
  return new Date(Math.max(due, now) + minutes * 60000).toISOString();
}

/**
 * The one unread count behind the header bell. Every notification
 * (chat, mention, reaction, group, task, reminder, meeting,
 * health, focus, board, poll, system) lands as an alert in the
 * notification center; unread chat messages that predate alerts
 * (or arrived while alerts were pruned) still count, deduped by
 * message id so nothing is ever counted twice. Reading a chat
 * channel marks its alerts read, and Mark-all-read in the center
 * marks chat read too — the two always stay in sync.
 */
export function unreadNotificationCount(state: OfficeState, pendingRequests = 0): number {
  const read = state.chatRead ?? {};
  const alerted = new Set(state.alerts.map((a) => a.refId).filter(Boolean));
  const unreadChat = state.chat.filter((m) => !m.mine && !m.deleted
    && m.at > (read[m.channel ?? "desk"] ?? 0) && !alerted.has(m.id)).length;
  const unreadAlerts = state.alerts.filter((a) => !a.read).length;
  return unreadChat + unreadAlerts + Math.max(0, pendingRequests);
}

/** Reading a chat channel reads its notifications too. */
export function markChannelRead(state: OfficeState, channel: string, now: number): OfficeState {
  return {
    ...state,
    chatRead: { ...(state.chatRead ?? {}), [channel]: Math.max(state.chatRead?.[channel] ?? 0, now) },
    alerts: state.alerts.map((a) => a.channel === channel && !a.read ? { ...a, read: true } : a),
  };
}

/** Mark-all-read in the center also reads every chat channel. */
export function markAllNotificationsRead(state: OfficeState, now: number): OfficeState {
  const chatRead = { ...(state.chatRead ?? {}) };
  for (const m of state.chat) {
    const ch = m.channel ?? "desk";
    chatRead[ch] = Math.max(chatRead[ch] ?? 0, now);
  }
  return { ...state, chatRead, alerts: state.alerts.map((a) => ({ ...a, read: true })) };
}

export function pushAlert(title: string, body?: string,
  opts?: { kind?: AlertKind; channel?: string; refId?: string; link?: string }) {
  updateOffice((s) => {
    // Same notification twice (engine tick, resend) = one entry.
    if (opts?.refId && s.alerts.some((a) => a.refId === opts.refId)) {
      return { ...s, notice: { title, body, at: Date.now() } };
    }
    return {
      ...s,
      alerts: [{ id: uid(), title, body, at: Date.now(), ...opts }, ...s.alerts].slice(0, 60),
      notice: { title, body, at: Date.now() },
    };
  });
}


// ---- smart day + live activity + privacy --------------------------------

export interface SmartDay {
  headline: string; nextAction: string;
  freeGapMin: number | null; overloaded: boolean; focusSuggestionMin: number;
  top: UpcomingItem[];
}

/** One calm read of today: next action, biggest free gap before
 *  20:00, overload warning and a right-sized focus block. */
export function buildSmartDay(state: OfficeState, now: number): SmartDay {
  const upcoming = buildUpcoming(state, now).filter((i) => i.at !== Number.MAX_SAFE_INTEGER);
  const dayEnd = new Date(now); dayEnd.setHours(20, 0, 0, 0);
  const meetings = (state.meetings ?? [])
    .filter((m) => m.status !== "cancelled" && m.status !== "declined")
    .map((m) => ({ start: new Date(m.startAt).getTime(), end: new Date(m.startAt).getTime() + m.durationMin * 60000 }))
    .filter((m) => m.end > now && m.start < dayEnd.getTime())
    .sort((a, b) => a.start - b.start);
  let cursor = now; let freeGapMin = 0;
  for (const m of meetings) {
    freeGapMin = Math.max(freeGapMin, Math.floor((Math.max(cursor, m.start) - cursor) / 60000) > 0 ? Math.floor((m.start - cursor) / 60000) : 0);
    cursor = Math.max(cursor, m.end);
  }
  freeGapMin = Math.max(freeGapMin, Math.floor((dayEnd.getTime() - cursor) / 60000));
  const openTasks = state.tasks.filter((t) => !t.done).length;
  const overdue = upcoming.filter((i) => i.overdue).length;
  const overloaded = meetings.length >= 5 || overdue >= 3 || openTasks >= 10;
  const next = upcoming.find((i) => !i.overdue) ?? upcoming[0];
  const focusSuggestionMin = freeGapMin >= 50 ? 50 : freeGapMin >= 25 ? 25 : freeGapMin >= 10 ? 10 : 0;
  return {
    headline: overloaded ? "Heavy day — protect one focus block"
      : next ? `Next: ${next.title}` : "All clear — plan one good block",
    nextAction: overdue ? `Clear ${overdue} overdue item${overdue === 1 ? "" : "s"} first`
      : next ? `${next.kind} · ${new Date(next.at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`
      : "Add a task or meeting with quick add",
    freeGapMin: freeGapMin > 0 ? freeGapMin : null,
    overloaded, focusSuggestionMin,
    top: upcoming.slice(0, 3),
  };
}

export interface LiveActivity {
  kind: "focus" | "meeting" | "reminder";
  title: string; detail: string; progress: number; endsAt: number;
}

/** The one thing the notch should show live right now (Apple-style
 *  live activity): running focus, meeting in progress / starting,
 *  or a reminder due within 5 minutes. Null = stay hidden. */
export function liveActivity(state: OfficeState, now: number): LiveActivity | null {
  if (state.focusEndsAt && state.focusEndsAt > now) {
    const total = 25 * 60000;
    const left = state.focusEndsAt - now;
    return { kind: "focus", title: "Focus", detail: `${Math.ceil(left / 60000)} min left`,
      progress: Math.min(1, Math.max(0, 1 - left / total)), endsAt: state.focusEndsAt };
  }
  for (const m of state.meetings ?? []) {
    if (m.status === "cancelled" || m.status === "declined") continue;
    const start = new Date(m.startAt).getTime(); const end = start + m.durationMin * 60000;
    if (start - now <= 10 * 60000 && end > now) {
      return { kind: "meeting", title: m.title,
        detail: start > now ? `starts in ${Math.max(1, Math.ceil((start - now) / 60000))} min` : `${Math.ceil((end - now) / 60000)} min left`,
        progress: start > now ? 0 : Math.min(1, (now - start) / (m.durationMin * 60000)), endsAt: end };
    }
  }
  const due = state.reminders
    .filter((r) => r.enabled !== false)
    .map((r) => ({ r, at: new Date(r.snoozeUntil ?? r.at).getTime() }))
    .filter((x) => x.at > now && x.at - now <= 5 * 60000)
    .sort((a, b) => a.at - b.at)[0];
  if (due) return { kind: "reminder", title: due.r.title,
    detail: `in ${Math.max(1, Math.ceil((due.at - now) / 60000))} min`, progress: 0, endsAt: due.at };
  return null;
}

/** Append to the local audit trail (actions only, never content). */
export function recordAudit(action: string, detail?: string): void {
  updateOffice((s) => ({ ...s, auditTrail: [{ at: Date.now(), action, detail }, ...(s.auditTrail ?? [])].slice(0, 100) }));
}

const hex = (buf: ArrayBuffer) =>
  [...new Uint8Array(buf)].map((b) => b.toString(16).padStart(2, "0")).join("");
async function pinDigest(pin: string, salt: string, rounds: number): Promise<string> {
  const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(pin), "PBKDF2", false, ["deriveBits"]);
  const bits = await crypto.subtle.deriveBits(
    { name: "PBKDF2", hash: "SHA-256", salt: new TextEncoder().encode(`driftpad:${salt}`), iterations: rounds },
    key, 256);
  return hex(bits);
}
/** Salted, iterated PIN hash (v2). A bare SHA-256 of a 4-digit PIN
 *  reverses instantly from local storage; salt + PBKDF2 100k rounds make
 *  offline guessing expensive, and unlock throttling (PrivacyLock)
 *  stops online guessing. */
export async function hashPin(pin: string): Promise<string> {
  const salt = hex(crypto.getRandomValues(new Uint8Array(16)).buffer as ArrayBuffer);
  return `v2:${salt}:100000:${await pinDigest(pin, salt, 100000)}`;
}
/** Verify against v2 or legacy (pre-salt) hashes. `upgrade` is true
 *  when a legacy hash matched and should be re-stored as v2. */
export async function verifyPin(pin: string, stored: string): Promise<{ ok: boolean; upgrade: boolean }> {
  if (stored.startsWith("v2:")) {
    const [, salt, roundsRaw, want] = stored.split(":");
    const rounds = Math.min(600_000, Math.max(1, Number(roundsRaw) || 100000));
    return { ok: (await pinDigest(pin, salt ?? "", rounds)) === want, upgrade: false };
  }
  const legacy = hex(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(`driftpad:${pin}`)));
  return { ok: legacy === stored, upgrade: legacy === stored };
}

/** Identity for this system from the UI snapshot. */
export function identityFor(snapshot: {
  local_peer_id_hex?: string; connection_number: string;
  config: { machine_name: string; settings: { profile_name?: string } };
}): OfficeIdentity {
  return {
    myId: snapshot.local_peer_id_hex?.trim() || `local-${snapshot.connection_number.replace(/\s/g, "")}`,
    myName: snapshot.config.settings.profile_name?.trim() || snapshot.config.machine_name,
  };
}
