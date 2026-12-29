import { describe, expect, it } from "vitest";
import {
  advanceReminder, applyOfficeEvent, channelTargets, emptyOffice, getOffice,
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
