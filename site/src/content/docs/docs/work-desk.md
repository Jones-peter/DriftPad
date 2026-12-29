---
title: Work Desk
description: Friendly chat, presence, shared tasks, notes, reminders, calendar, health, focus, music, team board and polls between connected systems.
---

# Work Desk

Friendly systems pair **once** and are remembered. Chat, presence and shared
tasks run on their **own Work Desk channel** between paired systems — it
connects automatically when both systems are on the network, with no daily
re-pairing, re-approval, or mouse/keyboard connection needed. Connection
approval for mouse/keyboard control is unchanged: every control session
still needs the host's Accept, and file sharing still rides control
sessions exactly as before.

## What is shared, what stays private

Shared over the bounded `O1` Work Desk stream on the separate chat channel (or a live control session) to paired friendly systems only:
private and group chat messages are sent **only to their member systems**
(identity is the stable peer id, not the display name), whole-desk chat goes
to every connected system, plus presence (online/away/busy + profile
name/picture), tasks you mark **Shared**, team-board announcements, quick
polls and votes, and music commands you explicitly send to connected
systems. Messages to offline friendly systems are queued and delivered when
they reconnect.

Private to this system: notes, private tasks, reminders, calendar events,
clipboard history and focus timer. They are stored locally in the app and
never sent.

## Pages

- **Chat** — private 1:1, group (create a group, pick members) and whole-desk channels, WhatsApp-style:
  reply with quote, emoji reactions, pin (pinned bar) and star messages, typing indicator, delivered/read
  ticks, edit and delete (for everyone, or just for you), forward to another chat, search inside a chat,
  emoji picker, small file attachments and short voice notes inline. Chat events ride the bounded Work Desk
  stream, so attachments/voice notes are small inline clips (about 28 KB); bigger files go through
  Transfers or drag-across-screens as usual.
- **People** — friendly systems with live presence (online/away/busy), Teams (your chat groups), custom friend lists, live connection requests, do-not-disturb and your profile.
- **Upcoming** — meetings, reminders, due tasks and pinned notes combined in one time-ordered place, with one-tap **Join** for linked meetings/reminders. The right-hand **notifications sidebar** (collapsible to a rail with an unread badge) shows the same coming-up list plus unread chat and recent alerts.
- **Calendar & meetings** — schedule a meeting, invite friendly systems (the invite rides the Work Desk channel and queues while they are offline, with a heads-up in their private chat), paste a Meet/Teams/Zoom link for easy launch, add a description, and track Accept/Decline responses. Meeting notes live on the meeting; lines starting with `Action:` become shared tasks. Past and cancelled meetings stay in **History**. A reminder with the Join link fires 10 minutes before.
- **Work Desk** — tabbed **Upcoming / Tasks / Reminders / Calendar / Notes / More**: advanced tasks (priority, due date, assignee, filters, progress; private or shared) with calendar and wellbeing, smart reminders, a fresh private Notes page (search, pin, editor), and focus, music, clipboard history, team board and polls on the More tab.

## Drift Island notch

The island is hidden as a thin strip flush with the top edge — hover the top
centre to reveal it, so browser tabs underneath stay clickable. Connection
requests, transfers, Work Desk chat and health reminders (water / stand / stretch, with
the mascot) expand it automatically, including while the app is minimised.
Accept/Reject lives right in the notch, with the same "Can access my shared
files" choice as the approval window; **Details** opens the full approval
window. Turn the island off in Settings and requests use the standalone
approval window again. Notifications auto-hide after a few seconds so the
island never stays expanded over your tabs. Do-not-disturb keeps Work
Desk/health notifications quiet (approval requests always show).

Hovering expands it into a black panel with date/time and the mascot, device
rows (battery, volume slider, music controls), and bottom icon tabs:
**Devices**, **Batteries** (big charge bars per system), **Today**
(reminders, tasks with checkboxes, add-a-task with optional time, month
calendar), **Note** (note chips + editor, plus the Quick note spot window)
and **Clipboard** (search what you copied, tap to copy again), alongside
Music and Alerts (notification history). Chat and Work Desk tabs open the
main window on that page. With the island **off**, wellbeing reminders
instead arrive as a mascot walk-in from the side of the screen. Reminders
chime gently and stay on screen — animated mascot card with **Snooze 10m**
and **Dismiss** — until you dismiss them; do-not-disturb keeps them silent.

## Profile

Your profile sits at the far end of the app header, Teams-style: click the
avatar to set status (Available / Busy / Do not disturb / Be right back /
Appear away) or edit the profile. Every field is optional — name (machine
name is the fallback), company, employee code, date of birth, status
message and picture (resized locally). The same editor is in Settings →
**Profile & Work Desk**. Water/stand/stretch intervals live with the
wellbeing reminders in Work Desk, not in the profile.
