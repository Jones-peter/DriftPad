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
- **Work Desk — one calendar base** — no tab hunting: **Calendar** is the whole desk and **Notes** is the only other tab. A mascot **Now strip** shows your availability (Free / Busy in a meeting / focus guard / do-not-disturb), the day plan (morning) or evening summary, and anything queued offline. **Quick add** understands one line — “tomorrow 3pm meeting with Priya”, “task submit report friday”, “remind water in 15 min”, “next friday”, “in 2 days”, “tomorrow noon” — and creates the right item. Pick any date and the full day opens beside the month calendar with meetings, due tasks, reminders and events combined in time order (coloured dots mark what each day carries; tasks tick off and meetings join/accept right there). Below sit **Tasks** (priority, due, filters, weekly-focus progress, private lock vs shared team, hand a task over to a connected system) and **Reminders & wellbeing** (water/stand/stretch mascot reminders with adjustable timings). Meetings, tasks and reminders are created in **modals** — meeting templates (standup/review/focus block), type-ahead **Invite friends** suggestions, a conflict warning with **Use next free slot** (09:00–20:00), Meet/Teams/Zoom link for easy launch, description, Accept/Decline tracking, and a meeting-details modal with notes (`Action:` lines become shared tasks), history, cancel and **Move to next free slot** rescheduling. Invites ride the Work Desk channel, queue while a system is offline, and drop a heads-up in their private chat; a Join reminder fires 10 minutes before. Past and cancelled meetings stay in **History**. **Focus guard** sets you Busy + do-not-disturb until the timer ends (chat still lands in the bell), and focus/music, clipboard history, team board and polls live on the same page. The page is a calm **bento grid**: Now strip and a full-width Quick add sit on top, the month calendar sits beside the unified day, Tasks and Reminders sit beside each other, Meetings run full width, and focus/music/clipboard/board/polls are tucked under **More tools**. The **notification center** — a topbar bell with an unread badge — slides in from the right over a blurred backdrop (the page underneath never stretches) and gathers everything in groups: **Chat** (messages, mentions, replies, reactions, pins, edits, deletes, group adds), **Tasks & reminders** (shared-task updates, tasks due today or overdue, reminders, health, focus), **Meetings & team** (invites, responses, cancels, starting soon with Join, board, polls) and **System** failures, above the coming-up list. Clicking a notification opens the right page and marks it read; reading a chat channel reads its notifications automatically, **Mark all read** reads chat too, and the badge never counts a chat message twice.
- **Notes** — private notes page (search, pin, editor) that stays on this system, plus the island quick-note shortcut.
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
message and picture (resized locally). The editor shows a live profile-card preview (avatar, presence,
status) that updates as you type, with add/change/remove photo. The same card and editor are in Settings →
**Profile & Work Desk**. Water/stand/stretch intervals live with the
wellbeing reminders in Work Desk, not in the profile.

## Delivery proof, live activities, smart day, meeting mode, privacy

- **Delivery proof** — open a sent message's menu → **Delivery proof** to see queued → sent → delivered → read with times. Messages sent while a system is offline queue locally, retry with backoff, and sync automatically when it reconnects; **Retry now** forces an attempt.
- **Live activities** — the notch shows one compact live pill (with progress) for a running focus timer, a meeting in progress or starting within 10 minutes, or a reminder due within 5 minutes. Notifications still only widen the pill; only approvals/transfers expand it.
- **Smart day** — the Work Desk Now strip reads your day: next action, biggest free gap before 20:00, a heavy-day warning, and a focus block sized to the gap you actually have.
- **Meeting mode** — from 10 minutes before a meeting until it ends, Work Desk shows a meeting strip with countdown, **Join**, notes, and **Actions to tasks**.
- **Privacy lock & audit** — Settings → **Privacy lock & audit** sets an optional PIN (stored only as a hash on this system) with auto-lock after inactivity. While locked, chat/notes/Work Desk are covered; connection approvals still work. Lock/unlock, failed attempts and meeting joins are recorded in a local audit trail — actions only, never message content — next to the tamper-evident audit-log export.
- **Updates** — in-app updates install only signed releases: the signature and checksum are verified before install, and unsigned builds are refused.


## Backup and privacy lock

Settings → Privacy lock sets an optional PIN (salted PBKDF2 hash only,
guessing throttled by a lockout) that covers chat, notes and Work Desk
on screen. **Export Work Desk backup** saves chat, tasks, notes and
meetings as a JSON file on this system; **Restore backup** replaces them
from such a file. The PIN is never included in a backup and is kept when
restoring. Meeting Join links open in your system browser and must be
https.
