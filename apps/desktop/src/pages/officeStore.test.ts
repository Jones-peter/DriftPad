import { describe, expect, it } from "vitest";
import {
  advanceReminder, buildDaySchedule, buildSmartDay, deliveryProof, liveActivity, buildUpcoming, monthDayKinds, applyOfficeEvent, channelTargets, emptyOffice, getOffice,
  hashPin, verifyPin, markAllNotificationsRead, markChannelRead, dueReminder, snoozeReminderAt, unreadNotificationCount, updateOffice, parseQuickCapture, meetingConflicts, nextFreeSlot, type Reminder,
} from "./officeStore";

const me = { myId: "peer-me", myName: "Me" };

describe("channelTargets", () => {
  const state = {
    ...emptyOffice,
    groups: [{ id: "g1", name: "Team", members: ["Me", "A"], memberIds: ["peer-me", "peer-a"] }],
  };
  it("desk broadcasts, private/group target members only", () => {
    expect(channelTargets("desk", state, "peer-me")).toBeNull();
    expect(channelTargets("private:peer-a", state, "peer-me")).toEqual(["peer-a"]);
    expect(channelTargets("group:g1", state, "peer-me")).toEqual(["peer-a"]);
    expect(channelTargets("private:Me|A", state, "peer-me")).toEqual([]);
  });
});

describe("applyOfficeEvent identity", () => {
  it("private chat only from the addressed peer, edit only by sender id", () => {
    updateOffice(() => ({ ...emptyOffice }));
    // Spoofed channel: peer-b claims private:peer-a channel.
    applyOfficeEvent("peer-b", { type: "chat", channel: "private:peer-a", msgId: "x1", text: "spoof", fromName: "A" }, me);
    expect(getOffice().chat).toHaveLength(0);
    // Real wire form: the sender addresses the channel by the
    // recipient id; locally it is stored under the sender id.
    applyOfficeEvent("peer-a", { type: "chat", channel: "private:peer-me", msgId: "x2", text: "hi", fromName: "A" }, me);
    expect(getOffice().chat).toHaveLength(1);
    expect(getOffice().chat[0]?.fromId).toBe("peer-a");
    expect(getOffice().chat[0]?.channel).toBe("private:peer-a");
    // Another peer cannot edit/delete it by claiming the name.
    applyOfficeEvent("peer-b", { type: "chat-edit", msgId: "x2", text: "hacked", fromName: "A" }, me);
    applyOfficeEvent("peer-b", { type: "chat-delete", msgId: "x2", fromName: "A" }, me);
    expect(getOffice().chat[0]?.text).toBe("hi");
    applyOfficeEvent("peer-a", { type: "chat-edit", msgId: "x2", text: "edited", fromName: "A" }, me);
    expect(getOffice().chat[0]?.text).toBe("edited");
  });

  it("presence is stored by peer id and poll votes dedupe per peer", () => {
    updateOffice(() => ({
      ...emptyOffice,
      poll: { id: "p1", question: "Q?", options: ["Yes", "No"], votes: {}, votesBy: {} },
    }));
    applyOfficeEvent("peer-a", { type: "presence", name: "A", status: "away" }, me);
    expect(getOffice().presence["peer-a"]?.status).toBe("away");
    applyOfficeEvent("peer-a", { type: "poll-vote", pollId: "p1", option: "Yes" }, me);
    applyOfficeEvent("peer-a", { type: "poll-vote", pollId: "p1", option: "Yes" }, me);
    applyOfficeEvent("peer-a", { type: "poll-vote", pollId: "p1", option: "No" }, me);
    expect(getOffice().poll?.votes).toEqual({ No: 1 });
  });

  it("group-create requires membership incl. creator", () => {
    updateOffice(() => ({ ...emptyOffice }));
    applyOfficeEvent("peer-a", {
      type: "group-create",
      group: { id: "g9", name: "X", members: [], memberIds: ["peer-me", "peer-b"] },
    }, me);
    expect(getOffice().groups).toHaveLength(0);
    applyOfficeEvent("peer-a", {
      type: "group-create",
      group: { id: "g9", name: "X", members: ["Me", "A"], memberIds: ["peer-me", "peer-a"] },
    }, me);
    expect(getOffice().groups).toHaveLength(1);
  });
});

describe("reminders", () => {
  const base: Reminder = {
    id: "r", title: "Water", kind: "water", repeat: "interval", everyMinutes: 15,
    at: new Date(1_000_000).toISOString(), enabled: true,
  };
  it("interval keeps its schedule phase even when it fires late", () => {
    // Due 1_000_000, fired at 2_000_000: next phase slot, not now+15m.
    const next = advanceReminder(base, 2_000_000);
    expect(new Date(next.at).getTime()).toBe(1_000_000 + 2 * 15 * 60000);
  });
  it("daily keeps local time-of-day; dueReminder picks the earliest", () => {
    const daily = { ...base, repeat: "daily" as const, at: new Date(2026, 11, 20, 9, 30).toISOString() };
    const next = new Date(advanceReminder(daily, new Date(2026, 11, 29, 10, 0).getTime()).at);
    expect([next.getDate(), next.getHours(), next.getMinutes()]).toEqual([30, 9, 30]);
    const state = { ...emptyOffice, reminders: [
      { ...base, id: "later", at: new Date(5000).toISOString() },
      { ...base, id: "earliest", at: new Date(3000).toISOString() },
      { ...base, id: "future", at: new Date(999999).toISOString() },
    ] };
    expect(dueReminder(state, 10000)?.id).toBe("earliest");
  });
  it("snooze never pulls a future reminder earlier", () => {
    const future = { ...base, at: new Date(10_000_000).toISOString() };
    expect(new Date(snoozeReminderAt(future, 10, 2_000_000)).getTime())
      .toBe(10_000_000 + 10 * 60000);
  });
});

describe("meetings + upcoming", () => {
  it("meeting invite only from organizer to invitees; upcoming combines", () => {
    updateOffice(() => ({ ...emptyOffice }));
    const meeting = {
      id: "mt1", title: "Review", startAt: new Date(Date.now() + 3600000).toISOString(),
      durationMin: 30, link: "https://meet.example.com/x", organizer: "A", organizerId: "peer-a",
      inviteeIds: ["peer-me"], inviteeNames: ["Me"], status: "invited", history: [],
    };
    // Spoofed organizer (sender is not the organizer) is dropped.
    applyOfficeEvent("peer-b", { type: "meeting-invite", meeting }, me);
    expect(getOffice().meetings).toHaveLength(0);
    applyOfficeEvent("peer-a", { type: "meeting-invite", meeting }, me);
    expect(getOffice().meetings).toHaveLength(1);
    expect(getOffice().meetings[0]?.status).toBe("invited");
    updateOffice((st) => ({ ...st,
      reminders: [{ id: "r9", title: "Water", at: new Date(Date.now() + 600000).toISOString(), enabled: true }],
      tasks: [{ id: "t9", title: "Due task", done: false, due: new Date().toISOString().slice(0, 10) }],
      noteItems: [{ id: "n9", title: "Pinned", body: "", pinned: true, updatedAt: Date.now() }],
    }));
    const up = buildUpcoming(getOffice(), Date.now());
    expect(up.map((u) => u.kind)).toContain("meeting");
    expect(up.map((u) => u.kind)).toContain("reminder");
    expect(up[up.length - 1]?.kind).toBe("note");
    // Cancel only by organizer.
    applyOfficeEvent("peer-b", { type: "meeting-cancel", meetingId: "mt1" }, me);
    expect(getOffice().meetings[0]?.status).toBe("invited");
    applyOfficeEvent("peer-a", { type: "meeting-cancel", meetingId: "mt1" }, me);
    expect(getOffice().meetings[0]?.status).toBe("cancelled");
  });
});

describe("unreadNotificationCount", () => {
  it("counts chat + alerts + pending requests once each", () => {
    const state = {
      ...emptyOffice,
      chat: [
        { id: "1", channel: "desk", text: "hi", at: 200, mine: false },
        { id: "2", channel: "desk", text: "old", at: 50, mine: false },
        { id: "3", channel: "desk", text: "mine", at: 300, mine: true },
      ],
      chatRead: { desk: 100 },
      alerts: [
        { id: "a1", title: "Reminder", at: 1 },
        { id: "a2", title: "Meeting invite", at: 2, read: true },
      ],
    } as unknown as typeof emptyOffice;
    expect(unreadNotificationCount(state)).toBe(2);
    expect(unreadNotificationCount(state, 1)).toBe(3);
  });

  it("chat alert dedupes with unread chat; reading channel or mark-all syncs both", () => {
    const state = {
      ...emptyOffice,
      chat: [{ id: "m9", channel: "private:peer-a", text: "hi", at: 200, mine: false }],
      chatRead: {},
      alerts: [{ id: "a9", kind: "chat", channel: "private:peer-a", refId: "m9", title: "A", at: 200 }],
    } as unknown as typeof emptyOffice;
    expect(unreadNotificationCount(state)).toBe(1); // not 2
    const read = markChannelRead(state, "private:peer-a", 300);
    expect(unreadNotificationCount(read)).toBe(0);
    expect(read.alerts[0]?.read).toBe(true);
    const all = markAllNotificationsRead(state, 300);
    expect(unreadNotificationCount(all)).toBe(0);
    expect(all.chatRead?.["private:peer-a"]).toBe(300);
  });

  it("chat mention/reaction notices carry channel for the center", () => {
    updateOffice(() => ({ ...emptyOffice, chat: [{ id: "mine1", from: "Me", fromId: "peer-me", text: "hello", at: 1, mine: true, channel: "desk" }] }));
    const mention = applyOfficeEvent("peer-a",
      { type: "chat", channel: "desk", msgId: "mm1", text: "@Me look", fromName: "A" }, me);
    expect(mention?.kind).toBe("mention");
    expect(mention?.channel).toBe("desk");
    const react = applyOfficeEvent("peer-a",
      { type: "chat-react", msgId: "mine1", emoji: "👍", on: true, fromName: "A" }, me);
    expect(react?.kind).toBe("reaction");
  });
});

describe("buildDaySchedule", () => {
  it("unifies meetings, reminders, due tasks and events for one day", () => {
    const day = "2026-12-29";
    const state = {
      ...emptyOffice,
      meetings: [{ id: "m1", title: "Review", startAt: new Date(2026, 11, 29, 10, 0).toISOString(),
        durationMin: 30, organizer: "A", organizerId: "peer-a", inviteeIds: [], inviteeNames: [],
        status: "accepted", history: [] }],
      reminders: [
        { id: "r1", title: "Water", at: new Date(2026, 11, 20, 9, 0).toISOString(), repeat: "daily", enabled: true },
        { id: "r2", title: "Other day", at: new Date(2026, 11, 30, 9, 0).toISOString(), repeat: "none", enabled: true },
      ],
      tasks: [{ id: "t1", title: "Due", done: false, due: day }, { id: "t2", title: "Later", done: false, due: "2026-12-30" }],
      events: [{ id: "e1", title: "Standup", date: day }],
    } as unknown as typeof emptyOffice;
    const items = buildDaySchedule(state, day);
    expect(items.map((i) => i.kind)).toEqual(["event", "task", "reminder", "meeting"]);
    expect(monthDayKinds(state, 2026, 11).get(29)).toEqual(new Set(["event", "task", "reminder", "meeting"]));
    expect(buildDaySchedule(state, "2026-12-28").map((i) => i.title)).toEqual(["Water"]);
  });
});

describe("smart capture + scheduling", () => {
  const now = new Date(2026, 11, 29, 9, 0).getTime(); // Tue
  it("parses meeting / task / reminder lines", () => {
    const m = parseQuickCapture("tomorrow 3pm meeting with Priya", now);
    expect(m?.kind).toBe("meeting");
    expect(m?.inviteName).toBe("Priya");
    expect(new Date(m?.at ?? 0).getDate()).toBe(30);
    expect(new Date(m?.at ?? 0).getHours()).toBe(15);
    const t = parseQuickCapture("task submit report friday", now);
    expect(t?.kind).toBe("task");
    expect(t?.title).toContain("Submit report");
    expect(t?.due).toBe("2027-01-01");
    const r = parseQuickCapture("remind drink water in 15 min", now);
    expect(r?.kind).toBe("reminder");
    expect(r?.at).toBe(now + 15 * 60000);
    // "next friday" = coming week; "in 2 days"; "noon".
    expect(parseQuickCapture("task report next friday", now)?.due).toBe("2027-01-08");
    expect(parseQuickCapture("task report in 2 days", now)?.due).toBe("2026-12-31");
    const noon = parseQuickCapture("tomorrow noon meeting with Priya", now);
    expect(new Date(noon?.at ?? 0).getHours()).toBe(12);
    expect(noon?.title).not.toContain("noon");
  });
  it("finds conflicts and the next free slot", () => {
    const state = { ...emptyOffice, meetings: [
      { id: "a", title: "A", startAt: new Date(2026, 11, 29, 10, 0).toISOString(), durationMin: 60,
        organizer: "Me", organizerId: "peer-me", inviteeIds: [], inviteeNames: [], status: "accepted", history: [] },
      { id: "b", title: "B", startAt: new Date(2026, 11, 29, 11, 0).toISOString(), durationMin: 30,
        organizer: "Me", organizerId: "peer-me", inviteeIds: [], inviteeNames: [], status: "cancelled", history: [] },
    ] } as unknown as typeof emptyOffice;
    const ten = new Date(2026, 11, 29, 10, 30).getTime();
    expect(meetingConflicts(state, ten, 30).map((m) => m.id)).toEqual(["a"]);
    expect(nextFreeSlot(state, ten, 30)).toBe(new Date(2026, 11, 29, 11, 0).getTime());
    expect(nextFreeSlot(state, new Date(2026, 11, 29, 19, 45).getTime(), 30))
      .toBe(new Date(2026, 11, 30, 9, 0).getTime());
    // Odd clash end (11:07) aligns to the next 5-minute boundary.
    const odd = { ...emptyOffice, meetings: [
      { id: "c", title: "C", startAt: new Date(2026, 11, 29, 10, 37).toISOString(), durationMin: 30,
        organizer: "Me", organizerId: "peer-me", inviteeIds: [], inviteeNames: [], status: "accepted", history: [] },
    ] } as unknown as typeof emptyOffice;
    expect(nextFreeSlot(odd, new Date(2026, 11, 29, 10, 40).getTime(), 30))
      .toBe(new Date(2026, 11, 29, 11, 10).getTime());
  });
});

describe("delivery proof + smart day + live activity", () => {
  const now = new Date(2026, 11, 29, 9, 0).getTime();
  it("proof timeline reflects queued/delivered/read", () => {
    const msg = { id: "m1", from: "Me", text: "hi", at: now, mine: true, queued: true } as never;
    const queued = { ...emptyOffice, outbox: [{ id: "o1", peerId: "p1", json: "{}", at: now, msgId: "m1" }] };
    expect(deliveryProof(msg, queued)[0]?.done).toBe(false);
    const read = { ...(msg as object), queued: false, sentAt: now, deliveredAt: now + 1000, readAt: now + 2000, deliveredBy: ["p1"], readBy: ["p1"] } as never;
    expect(deliveryProof(read, emptyOffice).every((x) => x.done)).toBe(true);
  });
  it("smart day finds free gap and focus size", () => {
    const state = { ...emptyOffice, meetings: [
      { id: "a", title: "A", startAt: new Date(2026, 11, 29, 10, 0).toISOString(), durationMin: 60,
        organizer: "Me", organizerId: "peer-me", inviteeIds: [], inviteeNames: [], status: "accepted", history: [] },
    ] } as unknown as typeof emptyOffice;
    const day = buildSmartDay(state, now);
    expect(day.freeGapMin).toBeGreaterThanOrEqual(60);
    expect(day.focusSuggestionMin).toBe(50);
    expect(day.overloaded).toBe(false);
  });
  it("live activity prefers focus, then meeting", () => {
    expect(liveActivity({ ...emptyOffice, focusEndsAt: now + 10 * 60000 }, now)?.kind).toBe("focus");
    const state = { ...emptyOffice, meetings: [
      { id: "a", title: "Standup", startAt: new Date(now + 5 * 60000).toISOString(), durationMin: 15,
        organizer: "Me", organizerId: "peer-me", inviteeIds: [], inviteeNames: [], status: "accepted", history: [] },
    ] } as unknown as typeof emptyOffice;
    expect(liveActivity(state, now)?.title).toBe("Standup");
    expect(liveActivity(emptyOffice, now)).toBeNull();
  });
});

describe("inbound hardening", () => {
  it("peer cannot overwrite a private task or another owner's shared task", () => {
    updateOffice(() => ({ ...emptyOffice, tasks: [
      { id: "mine", title: "Private", done: false },
      { id: "theirs", title: "Shared", done: false, shared: true, ownerId: "peer-a" },
    ] }));
    applyOfficeEvent("peer-b", { type: "shared-task", task: { id: "mine", title: "Hacked", done: true } }, me);
    applyOfficeEvent("peer-b", { type: "shared-task", task: { id: "theirs", title: "Hacked", done: true } }, me);
    expect(getOffice().tasks.map((t) => t.title)).toEqual(["Private", "Shared"]);
    applyOfficeEvent("peer-a", { type: "shared-task", task: { id: "theirs", title: "Updated", done: true } }, me);
    expect(getOffice().tasks[1]?.title).toBe("Updated");
  });
  it("board far-future timestamp cannot poison last-writer-wins", () => {
    updateOffice(() => ({ ...emptyOffice }));
    applyOfficeEvent("peer-a", { type: "board", text: "poison", at: Date.now() + 10 * 365 * 86400000 }, me);
    applyOfficeEvent("peer-b", { type: "board", text: "legit later", at: Date.now() + 10 * 60000 }, me);
    expect(getOffice().board).toBe("legit later");
  });
  it("oversized attachment data and spoofed read receipts are dropped", () => {
    updateOffice(() => ({ ...emptyOffice, chat: [
      { id: "m1", from: "A", fromId: "peer-a", text: "hi", at: Date.now(), channel: "private:peer-a" },
    ] }));
    applyOfficeEvent("peer-b", { type: "chat-read", msgId: "m1" }, me);
    expect(getOffice().chat[0]?.readBy ?? []).toEqual([]);
    applyOfficeEvent("peer-a", { type: "chat", channel: "private:peer-me", msgId: "m2", text: "file",
      attachment: { name: "x.bin", size: 1, mime: "x", dataUrl: "data:x;base64," + "A".repeat(70000) } }, me);
    expect(getOffice().chat.find((m) => m.id === "m2")?.attachment?.dataUrl).toBeUndefined();
  });
});

describe("privacy PIN", () => {
  it("v2 salted hash verifies, wrong PIN fails, legacy upgrades", async () => {
    const stored = await hashPin("1234");
    expect(stored.startsWith("v2:")).toBe(true);
    expect((await verifyPin("1234", stored)).ok).toBe(true);
    expect((await verifyPin("9999", stored)).ok).toBe(false);
    const legacyBuf = await crypto.subtle.digest("SHA-256", new TextEncoder().encode("driftpad:1234"));
    const legacy = [...new Uint8Array(legacyBuf)].map((b) => b.toString(16).padStart(2, "0")).join("");
    expect(await verifyPin("1234", legacy)).toEqual({ ok: true, upgrade: true });
  });
});
