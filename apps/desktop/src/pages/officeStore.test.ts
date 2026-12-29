import { describe, expect, it } from "vitest";
import {
  advanceReminder, buildUpcoming, applyOfficeEvent, channelTargets, emptyOffice, getOffice,
  snoozeReminderAt, updateOffice, type Reminder,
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
    applyOfficeEvent("peer-a", { type: "chat", channel: "private:peer-a", msgId: "x2", text: "hi", fromName: "A" }, me);
    expect(getOffice().chat).toHaveLength(1);
    expect(getOffice().chat[0]?.fromId).toBe("peer-a");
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
  it("interval advances from max(due, now)", () => {
    const next = advanceReminder(base, 2_000_000);
    expect(new Date(next.at).getTime()).toBe(2_000_000 + 15 * 60000);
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
