import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { type LivePeerMetric, type UiSnapshotData } from "../daemonClient";
import {
  channelTargets, deliveryProof, flushOutbox, identityFor, markChannelRead, retryQueued, sendOffice, uid, updateOffice, useOfficeState,
  type ChatMsg, type Group,
} from "./officeStore";
import { Mascot } from "../components/ui/Mascot";
import {
  ChevronDownIcon, ChevronUpIcon, CloseIcon, CopyIcon, DotsIcon, FileIcon, ForwardIcon,
  InfoIcon, MicIcon, PaperclipIcon, PencilIcon, PinIcon, PlayIcon, PlusIcon,
  ReplyIcon, SearchIcon, SendIcon, SmileIcon, StarIcon, TrashIcon,
} from "../components/ui/Icons";

const QUICK_REACTIONS = ["❤️", "👍", "😂", "😮", "😢", "🙏"];
const EMOJIS = ["😀","😁","😂","🤣","😊","😍","😘","😎","🤔","😴","😢","😭","😡","🥳","😇","🙂","🙃","😉","😌","🤗","👍","👎","👏","🙏","💪","🔥","❤️","💙","🎉","✅","⭐","🚀","☕","🍵","🌧️","☀️","💡","📌","📎","🗓️","⏰","💬","👋","🤝","🙌","👀","💯","🎯"];
/** Office events are capped at 64 KiB on the wire; keep inline payloads well under it. */
const MAX_INLINE_BYTES = 28_000;
const fmtTime = (at: number) => new Date(at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
const fmtSize = (n: number) => n < 1024 ? `${n} B` : n < 1024 * 1024 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1048576).toFixed(1)} MB`;
const dayLabel = (at: number) => {
  const d = new Date(at), now = new Date();
  const same = (a: Date, b: Date) => a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
  if (same(d, now)) return "Today";
  const y = new Date(now); y.setDate(now.getDate() - 1);
  return same(d, y) ? "Yesterday" : d.toLocaleDateString([], { day: "numeric", month: "short", year: "numeric" });
};
const previewOf = (m: ChatMsg) => m.deleted ? "This message was deleted"
  : m.voice ? "Voice message" : m.attachment ? `Attachment: ${m.attachment.name}` : m.text;

/** Chat: private (1:1), group (created here) and whole-desk channels, WhatsApp-style. */
export function ChatPage(props: {
  snapshot: UiSnapshotData; liveMetrics: LivePeerMetric[];
  onToast: (k: "info"|"warn"|"error", t: string, b?: string) => void;
  initialChannel?: string | null; onChannelConsumed?: () => void;
}) {
  const { snapshot, liveMetrics, onToast, initialChannel, onChannelConsumed } = props;
  const identity = identityFor(snapshot);
  const myName = identity.myName;
  const myId = identity.myId;
  const mock = import.meta.env.DEV && new URLSearchParams(window.location.search).get("officeMock") === "1";
  const state = useOfficeState();
  const setState = updateOffice;
  const [channel, setChannel] = useState(() => mock ? "group:product" : "desk");
  const [text, setText] = useState("");
  const [search, setSearch] = useState("");
  const [creating, setCreating] = useState(false);
  const [chip, setChip] = useState<"all"|"unread"|"teams"|"mentions">("all");
  const [showInfo, setShowInfo] = useState(true);
  const [groupName, setGroupName] = useState("");
  const [groupMembers, setGroupMembers] = useState<string[]>([]);
  const [replyTo, setReplyTo] = useState<ChatMsg | null>(null);
  const [editing, setEditing] = useState<ChatMsg | null>(null);
  const [menuFor, setMenuFor] = useState<string | null>(null);
  const [forwarding, setForwarding] = useState<ChatMsg | null>(null);
  const [emojiOpen, setEmojiOpen] = useState(false);
  const [chatSearch, setChatSearch] = useState<string | null>(null);
  const [matchIdx, setMatchIdx] = useState(0);
  const [flash, setFlash] = useState<string | null>(null);
  const [proofFor, setProofFor] = useState<string | null>(null);
  const typing = state.typing ?? {};
  const [, setNowTick] = useState(0);
  useEffect(() => {
    const id = window.setInterval(() => setNowTick((n) => n + 1), 1000);
    return () => window.clearInterval(id);
  }, []);
  useEffect(() => {
    if (initialChannel) { setChannel(initialChannel); onChannelConsumed?.(); }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [initialChannel]);
  const [recording, setRecording] = useState(0); // seconds elapsed, 0 = not recording
  const logRef = useRef<HTMLDivElement>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  const recorderRef = useRef<{ rec: MediaRecorder; chunks: Blob[]; started: number; timer: number } | null>(null);
  const lastTypingSent = useRef(0);
  const connected = useMemo(() => liveMetrics.filter((m) => m.connected), [liveMetrics]);
  const nameFor = useCallback((peerId: string, fallback?: string) =>
    state.presence[peerId]?.name
    || connected.find((m) => m.peer_id_hex === peerId)?.display_name?.trim()
    || snapshot.peers.find((x) => x.peer_id_hex === peerId)?.display_name
    || fallback || "System", [state.presence, connected, snapshot.peers]);
  const people = useMemo(() => {
    const byId = new Map<string, { id: string; name: string; online: boolean }>();
    for (const m of connected) byId.set(m.peer_id_hex, { id: m.peer_id_hex, name: nameFor(m.peer_id_hex, m.display_name), online: true });
    for (const x of snapshot.peers.filter((y) => !y.revoked)) {
      if (!byId.has(x.peer_id_hex)) byId.set(x.peer_id_hex, { id: x.peer_id_hex, name: nameFor(x.peer_id_hex, x.display_name), online: false });
    }
    if (mock) for (const [id, pr] of Object.entries(state.presence)) {
      if (!byId.has(id)) byId.set(id, { id, name: pr.name, online: true });
    }
    return [...byId.values()];
  }, [connected, snapshot.peers, state.presence, nameFor, mock]);

  const send = useCallback((event: Record<string, unknown>, ch: string, msgId?: string) => {
    const targets = channelTargets(ch, state, myId);
    void sendOffice(identity, event, targets, msgId).then((reached) => {
      if (event.type === "chat" && reached === 0) {
        onToast("info", "Queued", "Nobody is connected right now — the message will send when they reconnect.");
      }
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state, myId, myName]);
  const patchMsg = useCallback((id: string, fn: (m: ChatMsg) => ChatMsg) =>
    updateOffice((st) => ({ ...st, chat: st.chat.map((m) => m.id === id ? fn(m) : m) })), []);

  const messages = state.chat.filter((m) => (m.channel ?? "desk") === channel);
  useEffect(() => { logRef.current?.scrollTo({ top: logRef.current.scrollHeight }); }, [messages.length, channel]);

  // Read receipts + unread bookkeeping for the open channel —
  // only while the window is actually visible and focused.
  useEffect(() => {
    const markRead = () => {
      if (document.visibilityState !== "visible" || !document.hasFocus()) return;
      const unreadIds = messages.filter((m) => !m.mine && !(m.readBy ?? []).includes(myId)).map((m) => m.id);
      if (unreadIds.length) {
        send({ type: "chat-read", channel, msgIds: unreadIds }, channel);
        updateOffice((st) => ({ ...st, chat: st.chat.map((m) => unreadIds.includes(m.id) ? { ...m, readBy: [...new Set([...(m.readBy ?? []), myId])] } : m) }));
      }
      // Reading the channel also reads its notifications.
      updateOffice((st) => markChannelRead(st, channel, Date.now()));
    };
    markRead();
    window.addEventListener("focus", markRead);
    document.addEventListener("visibilitychange", markRead);
    return () => {
      window.removeEventListener("focus", markRead);
      document.removeEventListener("visibilitychange", markRead);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [channel, messages.length]);

  const channelLabel = channel === "desk" ? "Whole desk"
    : channel.startsWith("group:") ? (state.groups.find((g) => `group:${g.id}` === channel)?.name ?? "Group")
    : channel.startsWith("private:") ? nameFor(channel.slice(8)) : "Private";
  const typingHere = typing[channel] && typing[channel].until > Date.now() ? typing[channel].name : null;
  const pinned = [...messages].reverse().find((m) => m.pinned && !m.deleted);
  const starred = messages.filter((m) => m.starred && !m.deleted);

  const jumpTo = (id: string) => {
    document.getElementById(`dp-msg-${id}`)?.scrollIntoView({ behavior: "smooth", block: "center" });
    setFlash(id); window.setTimeout(() => setFlash((f) => f === id ? null : f), 1600);
  };

  const postMessage = (ch: string, partial: Partial<ChatMsg>) => {
    const msg: ChatMsg = { id: uid(), from: myName, fromId: myId, text: "", at: Date.now(), mine: true, channel: ch, ...partial };
    const targets = channelTargets(ch, state, myId);
    const anyoneOnline = targets === null
      ? connected.length > 0
      : targets.some((id) => connected.some((m) => m.peer_id_hex === id));
    if (!anyoneOnline) msg.queued = true; else msg.sentAt = Date.now();
    setState((s) => ({ ...s, chat: [...s.chat.slice(-399), msg] }));
    send({ type: "chat", channel: ch, msgId: msg.id, text: msg.text,
      replyTo: msg.replyTo, attachment: msg.attachment, voice: msg.voice, forwarded: msg.forwarded }, ch, msg.id);
    return msg;
  };

  const sendChat = () => {
    const t = text.trim(); if (!t) return; setText(""); setEmojiOpen(false);
    if (editing) {
      patchMsg(editing.id, (m) => ({ ...m, text: t, edited: true }));
      send({ type: "chat-edit", channel, msgId: editing.id, text: t }, channel);
      setEditing(null); return;
    }
    postMessage(channel, { text: t, replyTo: replyTo ? { id: replyTo.id, from: replyTo.from, text: previewOf(replyTo).slice(0, 140) } : undefined });
    setReplyTo(null);
  };

  const onType = (v: string) => {
    setText(v);
    if (v.trim() && Date.now() - lastTypingSent.current > 2000) {
      lastTypingSent.current = Date.now();
      send({ type: "typing", channel }, channel);
    }
  };

  const react = (m: ChatMsg, emoji: string) => {
    const on = !(m.reactions?.[emoji] ?? []).includes(myId);
    patchMsg(m.id, (x) => {
      const reactions = { ...(x.reactions ?? {}) };
      const who = new Set(reactions[emoji] ?? []);
      if (on) who.add(myId); else who.delete(myId);
      if (who.size) reactions[emoji] = [...who]; else delete reactions[emoji];
      return { ...x, reactions };
    });
    send({ type: "chat-react", channel, msgId: m.id, emoji, on }, channel);
    setMenuFor(null);
  };
  const togglePin = (m: ChatMsg) => {
    patchMsg(m.id, (x) => ({ ...x, pinned: !x.pinned }));
    send({ type: "chat-pin", channel, msgId: m.id, on: !m.pinned }, channel);
    setMenuFor(null);
  };
  const deleteMsg = (m: ChatMsg) => {
    if (m.mine) {
      patchMsg(m.id, (x) => ({ ...x, deleted: true, text: "", attachment: undefined, voice: undefined }));
      send({ type: "chat-delete", channel, msgId: m.id }, channel);
    } else {
      setState((s) => ({ ...s, chat: s.chat.filter((x) => x.id !== m.id) })); // delete for me
    }
    setMenuFor(null);
  };
  const forwardTo = (ch: string) => {
    if (!forwarding) return;
    postMessage(ch, { text: forwarding.text, attachment: forwarding.attachment, voice: forwarding.voice, forwarded: true });
    setForwarding(null); setChannel(ch);
    onToast("info", "Forwarded", "Message forwarded.");
  };

  const attachFile = (file: File) => {
    if (file.size > MAX_INLINE_BYTES) {
      onToast("warn", "File too large for chat", `${file.name} is ${fmtSize(file.size)}. Chat carries small files inline (up to ${fmtSize(MAX_INLINE_BYTES)}); use Transfers or drag it across screens for bigger files.`);
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      postMessage(channel, { text: text.trim(), attachment: { name: file.name, size: file.size, mime: file.type || "application/octet-stream", dataUrl: String(reader.result) } });
      setText("");
    };
    reader.readAsDataURL(file);
  };

  const toggleVoice = async () => {
    const cur = recorderRef.current;
    if (cur) { cur.rec.stop(); return; }
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      const rec = new MediaRecorder(stream);
      const chunks: Blob[] = [];
      const started = Date.now();
      const timer = window.setInterval(() => {
        const secs = Math.floor((Date.now() - started) / 1000);
        setRecording(secs + 1);
        if (secs >= 15) rec.stop();
      }, 500);
      recorderRef.current = { rec, chunks, started, timer };
      setRecording(1);
      rec.ondataavailable = (e) => { if (e.data.size) chunks.push(e.data); };
      rec.onstop = () => {
        window.clearInterval(timer); setRecording(0); recorderRef.current = null;
        stream.getTracks().forEach((t) => t.stop());
        const blob = new Blob(chunks, { type: rec.mimeType || "audio/webm" });
        const duration = Math.max(1, Math.round((Date.now() - started) / 1000));
        if (blob.size > MAX_INLINE_BYTES) {
          onToast("warn", "Voice note too long", "Chat voice notes are short inline clips — keep it under about 15 seconds.");
          return;
        }
        const reader = new FileReader();
        reader.onload = () => postMessage(channel, { voice: { dataUrl: String(reader.result), duration } });
        reader.readAsDataURL(blob);
      };
      rec.start();
    } catch {
      onToast("warn", "Microphone unavailable", "Allow microphone access to record a voice note.");
    }
  };

  const createGroup = () => {
    const name = groupName.trim(); if (!name) return;
    const memberIds = [myId, ...groupMembers];
    const group: Group = {
      id: uid(), name, memberIds,
      members: memberIds.map((id) => id === myId ? myName : nameFor(id)),
    };
    setState((s) => ({ ...s, groups: [...s.groups, group] }));
    // Targeted to members only; offline members get it from the
    // outbox when they reconnect.
    void sendOffice(identity, { type: "group-create", group }, groupMembers);
    setCreating(false); setGroupName(""); setGroupMembers([]); setChannel(`group:${group.id}`);
    onToast("info", "Group created", name);
  };

  // One pass over chat builds every conversation's last message,
  // unread count, mention flag and search hit — O(messages +
  // conversations), replacing a full chat rescan per conversation
  // per filter. Recent activity sorts first (unread breaks ties).
  const convIndex = useMemo(() => {
    const q = search.trim().toLowerCase();
    const mention = `@${myName}`;
    const map = new Map<string, { last?: ChatMsg; unread: number; mention: boolean; hit: boolean }>();
    for (const m of state.chat) {
      const id = m.channel ?? "desk";
      let e = map.get(id);
      if (!e) { e = { unread: 0, mention: false, hit: false }; map.set(id, e); }
      if (!e.last || m.at >= e.last.at) e.last = m;
      if (!m.mine && m.at > (state.chatRead?.[id] ?? 0)) e.unread++;
      if (!e.mention && m.text.includes(mention)) e.mention = true;
      if (q && !e.hit && m.text.toLowerCase().includes(q)) e.hit = true;
    }
    return map;
  }, [state.chat, state.chatRead, search, myName]);
  const convAll = [
    { id: "desk", label: "Whole desk", sub: `${connected.length} on your network`, kind: "team" as const, online: connected.length > 0 },
    ...state.groups.map((g) => ({ id: `group:${g.id}`, label: g.name, sub: `${(g.memberIds ?? g.members).length} members`, kind: "team" as const, online: (g.memberIds ?? []).some((id) => connected.some((m) => m.peer_id_hex === id)) })),
    ...people.map((person) => ({ id: `private:${person.id}`, label: person.name, sub: person.online ? "Private chat" : "Offline · messages queue", kind: "private" as const, online: person.online })),
  ].map((c) => {
    const e = convIndex.get(c.id);
    const last = e?.last;
    return { ...c, preview: last ? `${last.mine ? "You: " : c.kind === "team" ? `${last.from}: ` : ""}${previewOf(last)}` : c.sub, at: last?.at,
      unread: c.id === channel ? 0 : (e?.unread ?? 0), mention: e?.mention ?? false, hit: e?.hit ?? false };
  }).sort((a, b) => (b.at ?? 0) - (a.at ?? 0) || b.unread - a.unread || a.label.localeCompare(b.label));
  const q = search.trim().toLowerCase();
  const conv = convAll.filter((c) => !q || c.label.toLowerCase().includes(q) || c.hit)
    .filter((c) => chip === "all" || (chip === "teams" && c.kind === "team") || (chip === "unread" && c.unread > 0)
      || (chip === "mentions" && c.mention));

  const matches = chatSearch?.trim()
    ? messages.filter((m) => !m.deleted && m.text.toLowerCase().includes(chatSearch.trim().toLowerCase()))
    : [];
  const jumpMatch = (dir: 1 | -1) => {
    if (!matches.length) return;
    const next = (matchIdx + dir + matches.length) % matches.length;
    setMatchIdx(next); const hit = matches[next]; if (hit) jumpTo(hit.id);
  };
  const highlight = (t: string) => {
    const q = chatSearch?.trim(); if (!q) return t;
    const i = t.toLowerCase().indexOf(q.toLowerCase()); if (i < 0) return t;
    return <>{t.slice(0, i)}<mark className="dp-wa-mark">{t.slice(i, i + q.length)}</mark>{t.slice(i + q.length)}</>;
  };
  const whoNames = (ids: string[] = []) => ids.map((id) => nameFor(id, id)).join(", ");
  const ticks = (m: ChatMsg) => m.queued
    ? <span className="dp-wa-ticks-grey" title="Queued — sends when they reconnect">◷</span>
    : (m.readBy ?? []).length
    ? <span className="dp-ofc-ticks" title={`Read by ${whoNames(m.readBy)}`}>✓✓</span>
    : (m.deliveredBy ?? []).length
      ? <span className="dp-wa-ticks-grey" title={`Delivered to ${whoNames(m.deliveredBy)}`}>✓✓</span>
      : <span className="dp-wa-ticks-grey" title="Sent">✓</span>;

  const renderMsg = (m: ChatMsg, showDay: boolean) => (
    <div key={m.id} id={`dp-msg-${m.id}`} className={`dp-wa-row${flash === m.id ? " dp-wa-flash" : ""}`}>
      {showDay && <span className="dp-ofc-day">{dayLabel(m.at)}</span>}
      <div className={`dp-ofc-msg${m.mine ? " dp-ofc-msg--mine" : ""}`}>
        {!m.mine && <span className={`dp-ofc-avatar dp-ofc-avatar--sm dp-ofc-avatar--${m.from.length % 4}`}>{m.from.slice(0, 1)}</span>}
        <div className="dp-wa-bubblewrap">
          {!m.mine && <small className="dp-ofc-msgmeta"><strong>{m.from}</strong> {fmtTime(m.at)}</small>}
          <div className={`dp-ofc-bubble${m.mine ? " dp-ofc-bubble--mine" : ""}`}>
            {m.forwarded && !m.deleted && <span className="dp-wa-forwarded"><ForwardIcon size={12} /> Forwarded</span>}
            {m.replyTo && !m.deleted && (
              <button type="button" className="dp-wa-quote" onClick={() => jumpTo(m.replyTo!.id)}>
                <strong>{m.replyTo.from}</strong><span>{m.replyTo.text}</span>
              </button>
            )}
            {m.deleted ? <em className="dp-wa-deleted">This message was deleted</em> : <>
              {m.attachment && (m.attachment.mime.startsWith("image/") && m.attachment.dataUrl
                ? <span className="dp-wa-file"><img className="dp-wa-img" src={m.attachment.dataUrl} alt={m.attachment.name} />
                    <a href={m.attachment.dataUrl} download={m.attachment.name}>Download</a></span>
                : <span className="dp-wa-file">
                    <FileIcon size={20} />
                    <span><strong>{m.attachment.name}</strong><small>{fmtSize(m.attachment.size)}</small></span>
                    {m.attachment.dataUrl
                      ? <a href={m.attachment.dataUrl} download={m.attachment.name}>Download</a>
                      : <small>via Transfers</small>}
                  </span>)}
              {m.voice && (
                <span className="dp-wa-voice">
                  <PlayIcon size={14} />
                  <audio controls src={m.voice.dataUrl} preload="metadata" />
                  <small>{Math.floor(m.voice.duration / 60)}:{String(m.voice.duration % 60).padStart(2, "0")}</small>
                </span>
              )}
              {m.text && <span className="dp-wa-text">{highlight(m.text)}</span>}
              {m.edited && <small className="dp-wa-edited">edited</small>}
              {m.starred && <span className="dp-wa-starred" title="Starred"><StarIcon size={12} /></span>}
              {m.pinned && <span className="dp-wa-starred" title="Pinned"><PinIcon size={12} /></span>}
            </>}
          </div>
          {m.reactions && Object.keys(m.reactions).length > 0 && (
            <div className="dp-wa-reactions">
              {Object.entries(m.reactions).map(([emoji, who]) => (
                <button key={emoji} type="button" className={who.includes(myId) ? "on" : ""}
                  title={whoNames(who)} onClick={() => react(m, emoji)}>{emoji} {who.length}</button>
              ))}
            </div>
          )}
          {m.mine && <small>You&nbsp; {fmtTime(m.at)} {ticks(m)}</small>}
          {!m.deleted && (
            <div className="dp-wa-actions" onClick={(e) => e.stopPropagation()}>
              {QUICK_REACTIONS.slice(0, 3).map((e) => (
                <button key={e} type="button" aria-label={`React ${e}`} onClick={() => react(m, e)}>{e}</button>
              ))}
              <button type="button" aria-label="Reply" title="Reply" onClick={() => { setReplyTo(m); setEditing(null); }}><ReplyIcon size={14} /></button>
              <button type="button" aria-label="More actions" title="More" onClick={() => setMenuFor(menuFor === m.id ? null : m.id)}><DotsIcon size={14} /></button>
              {menuFor === m.id && (
                <div className="dp-wa-menu" role="menu">
                  {QUICK_REACTIONS.map((e) => <button key={e} type="button" className="dp-wa-menu-emoji" onClick={() => react(m, e)}>{e}</button>)}
                  <button type="button" onClick={() => { setReplyTo(m); setMenuFor(null); }}><ReplyIcon size={14} /> Reply</button>
                  <button type="button" onClick={() => togglePin(m)}><PinIcon size={14} /> {m.pinned ? "Unpin" : "Pin"}</button>
                  <button type="button" onClick={() => { patchMsg(m.id, (x) => ({ ...x, starred: !x.starred })); setMenuFor(null); }}>
                    <StarIcon size={14} /> {m.starred ? "Unstar" : "Star"}</button>
                  <button type="button" onClick={() => { setForwarding(m); setMenuFor(null); }}><ForwardIcon size={14} /> Forward</button>
                  <button type="button" onClick={() => { void navigator.clipboard?.writeText(m.text); setMenuFor(null); }}><CopyIcon size={14} /> Copy</button>
                  {m.mine && m.text && <button type="button" onClick={() => { setEditing(m); setText(m.text); setReplyTo(null); setMenuFor(null); }}><PencilIcon size={14} /> Edit</button>}
                  {m.mine && <button type="button" onClick={() => { setProofFor(m.id); setMenuFor(null); }}><InfoIcon size={14} /> Delivery proof</button>}
                  <button type="button" className="danger" onClick={() => deleteMsg(m)}>
                    <TrashIcon size={14} /> {m.mine ? "Delete for everyone" : "Delete for me"}</button>
                </div>
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );

  return (
    <div className="dp-ofc dp-ofc-chat" onClick={() => { if (menuFor) setMenuFor(null); }}>
      <aside className="dp-ofc-chats">
        <div className="dp-ofc-chats-head">
          <h2>Chats</h2>
          <button type="button" className="dp-ofc-iconbtn" title="New group" aria-label="New group" onClick={() => setCreating(true)}><PencilIcon size={15} /></button>
        </div>
        <label className="dp-ofc-search"><SearchIcon size={14} /><input value={search} onChange={(e) => setSearch(e.target.value)} placeholder="Search messages, people…" /></label>
        <div className="dp-ofc-chips">
          {(["all", "unread", "teams", "mentions"] as const).map((c) => (
            <button key={c} type="button" className={chip === c ? "on" : ""} onClick={() => setChip(c)}>
              {(c[0] ?? "").toUpperCase() + c.slice(1)}{c === "unread" && convAll.reduce((a, x) => a + x.unread, 0) > 0 ? ` ${convAll.reduce((a, x) => a + x.unread, 0)}` : ""}
            </button>
          ))}
        </div>
        <div className="dp-ofc-convlist">
          {conv.map((c) => (
            <button key={c.id} type="button" className={`dp-ofc-conv${channel === c.id ? " on" : ""}`} onClick={() => setChannel(c.id)}>
              <span className="dp-ofc-avatarwrap">
                <span className={`dp-ofc-avatar dp-ofc-avatar--${c.label.length % 4}`}>{c.kind === "team" ? c.label.split(" ").map((w) => w[0]).slice(0, 2).join("") : c.label.slice(0, 1)}</span>
                {c.online && <i className="dp-ofc-dot" />}
              </span>
              <span className="dp-ofc-convtext">
                <span className="dp-ofc-convtop"><strong>{c.label}</strong><small>{c.at ? fmtTime(c.at) : ""}</small></span>
                <span className="dp-ofc-convsub">
                  <span>{(typing[c.id]?.until ?? 0) > Date.now() ? <em className="dp-wa-typing-label">{typing[c.id]?.name} is typing…</em> : c.preview}</span>
                  {c.unread > 0 ? <b className="dp-ofc-badge">{c.unread}</b> : null}
                </span>
              </span>
            </button>
          ))}
          {conv.length === 0 && <p className="dp-ofc-empty">No conversations here yet.</p>}
          {people.length === 0 && <p className="dp-ofc-empty">Systems paired once from Discover appear here automatically — no connect step for chat.</p>}
        </div>
        <button type="button" className="dp-ofc-newgroup" onClick={() => setCreating(true)}><PlusIcon size={14} /> New group</button>
      </aside>

      <section className="dp-ofc-thread">
        <div className="dp-ofc-thread-head">
          <span className="dp-ofc-avatarwrap"><span className={`dp-ofc-avatar dp-ofc-avatar--${channelLabel.length % 4}`}>{channelLabel.split(" ").map((w) => w[0]).slice(0, 2).join("")}</span>{connected.length > 0 && <i className="dp-ofc-dot" />}</span>
          <div className="dp-ofc-thread-title">
            <strong>{channelLabel}</strong>
            <small>{typingHere ? <span className="dp-wa-typing-label">{typingHere} is typing…</span>
              : channel.startsWith("group:") ? `${state.groups.find((g) => `group:${g.id}` === channel)?.members.length ?? 0} members, ${connected.length} online`
              : channel === "desk" ? `${connected.length} on your network` : "Private · encrypted on your network"}</small>
          </div>
          <div className="dp-ofc-thread-actions">
            <button type="button" aria-label="Search in chat" title="Search in chat" className={chatSearch !== null ? "on" : ""}
              onClick={() => { setChatSearch(chatSearch === null ? "" : null); setMatchIdx(0); }}><SearchIcon size={16} /></button>
            <button type="button" aria-label="Team info" className={showInfo ? "on" : ""} onClick={() => setShowInfo((v) => !v)}><InfoIcon size={16} /></button>
            {messages.length > 0 && (
              <button type="button" aria-label="Clear this chat on this system" title="Clear this chat on this system"
                onClick={() => {
                  if (!window.confirm(`Clear ${channelLabel} messages on this system? Other systems keep their copy.`)) return;
                  setState((st) => ({ ...st, chat: st.chat.filter((m) => (m.channel ?? "desk") !== channel) }));
                  onToast("info", "Chat cleared", "Messages removed on this system.");
                }}><TrashIcon size={16} /></button>
            )}
          </div>
        </div>
        {chatSearch !== null && (
          <div className="dp-wa-searchbar">
            <SearchIcon size={14} />
            <input autoFocus value={chatSearch} onChange={(e) => { setChatSearch(e.target.value); setMatchIdx(0); }} placeholder="Search in this chat…" />
            <small>{matches.length ? `${Math.min(matchIdx + 1, matches.length)} of ${matches.length}` : "No matches"}</small>
            <button type="button" aria-label="Previous match" onClick={() => jumpMatch(-1)}><ChevronUpIcon size={15} /></button>
            <button type="button" aria-label="Next match" onClick={() => jumpMatch(1)}><ChevronDownIcon size={15} /></button>
            <button type="button" aria-label="Close search" onClick={() => setChatSearch(null)}><CloseIcon size={15} /></button>
          </div>
        )}
        {pinned && (
          <button type="button" className="dp-wa-pinnedbar" onClick={() => jumpTo(pinned.id)}>
            <PinIcon size={14} />
            <span><strong>Pinned · {pinned.from}</strong><small>{previewOf(pinned)}</small></span>
          </button>
        )}
        <div className="dp-ofc-log" ref={logRef}>
          {messages.length === 0 && (
            <div className="dp-ofc-thread-empty"><Mascot pose="connected" size={96} /><strong>No messages yet</strong><p>Say hi — it stays on your local network. No cloud, no account.</p></div>
          )}
          {messages.map((m, i) => renderMsg(m, i === 0 || dayLabel(m.at) !== dayLabel(messages[i - 1]?.at ?? m.at)))}
          {typingHere && (
            <div className="dp-ofc-msg">
              <span className={`dp-ofc-avatar dp-ofc-avatar--sm dp-ofc-avatar--${typingHere.length % 4}`}>{typingHere.slice(0, 1)}</span>
              <div className="dp-ofc-bubble dp-wa-typing"><i /><i /><i /></div>
            </div>
          )}
        </div>
        {(replyTo || editing) && (
          <div className="dp-wa-composebar">
            {editing ? <PencilIcon size={14} /> : <ReplyIcon size={14} />}
            <span>
              <strong>{editing ? "Editing message" : `Replying to ${replyTo!.from}`}</strong>
              <small>{previewOf((editing ?? replyTo)!)}</small>
            </span>
            <button type="button" aria-label="Cancel" onClick={() => { setReplyTo(null); setEditing(null); if (editing) setText(""); }}><CloseIcon size={15} /></button>
          </div>
        )}
        {emojiOpen && (
          <div className="dp-wa-emojipicker">
            {EMOJIS.map((e) => <button key={e} type="button" onClick={() => setText((t) => t + e)}>{e}</button>)}
          </div>
        )}
        <div className="dp-ofc-compose">
          <button type="button" className={`dp-ofc-emoji${emojiOpen ? " on" : ""}`} aria-label="Emoji" title="Emoji" onClick={() => setEmojiOpen((v) => !v)}><SmileIcon size={19} /></button>
          <button type="button" className="dp-ofc-plus" aria-label="Attach file" title="Attach a small file" onClick={() => fileRef.current?.click()}><PaperclipIcon size={18} /></button>
          <input ref={fileRef} type="file" hidden onChange={(e) => { const f = e.target.files?.[0]; if (f) attachFile(f); e.target.value = ""; }} />
          <input value={text} onChange={(e) => onType(e.target.value)}
            onKeyDown={(e) => { if (e.key === "Enter") sendChat(); if (e.key === "Escape") { setReplyTo(null); setEditing(null); } }}
            placeholder={recording ? `Recording voice note… ${recording}s — tap mic to send` : "Type a message…   @ to mention"} />
          {text.trim() || editing
            ? <button type="button" className="dp-ofc-send" aria-label="Send" onClick={sendChat}><SendIcon size={17} /></button>
            : <button type="button" className={`dp-ofc-send${recording ? " dp-wa-recording" : ""}`} aria-label={recording ? "Stop and send voice note" : "Record voice note"}
                title="Voice note (short clip)" onClick={() => void toggleVoice()}><MicIcon size={17} /></button>}
        </div>
      </section>

      {showInfo && (
        <aside className="dp-ofc-info">
          <h3>Team Info</h3>
          <div className="dp-ofc-info-hero"><Mascot pose="connected" size={104} /></div>
          <strong className="dp-ofc-info-name">{channelLabel}</strong>
          <small>{channel === "desk" ? "Everyone connected" : channel.startsWith("group:") ? "Group chat" : "Private chat"} · local network</small>
          <div className="dp-ofc-info-row"><span>On your network</span><b>{connected.length}</b></div>
          <div className="dp-ofc-info-row"><span>Messages</span><b>{messages.length}</b></div>
          <div className="dp-ofc-info-row"><span>Groups</span><b>{state.groups.length}</b></div>
          {starred.length > 0 && <>
            <h4>Starred</h4>
            <div className="dp-wa-starredlist">
              {starred.map((m) => (
                <button key={m.id} type="button" onClick={() => jumpTo(m.id)}>
                  <StarIcon size={13} /><span>{previewOf(m)}</span><small>{fmtTime(m.at)}</small>
                </button>
              ))}
            </div>
          </>}
          <h4>Members</h4>
          <div className="dp-ofc-members">
            <span className="dp-ofc-member"><span className={`dp-ofc-avatar dp-ofc-avatar--sm dp-ofc-avatar--${myName.length % 4}`}>{myName.slice(0, 1)}</span>{myName} (you)<i className="dp-ofc-dot" /></span>
            {people.map((person) => (
              <span key={person.id} className="dp-ofc-member">
                {state.presence[person.id]?.picture
                  ? <img className="dp-ofc-avatar dp-ofc-avatar--sm" src={state.presence[person.id]?.picture} alt="" />
                  : <span className={`dp-ofc-avatar dp-ofc-avatar--sm dp-ofc-avatar--${person.name.length % 4}`}>{person.name.slice(0, 1)}</span>}
                {person.name}
                <i className={`dp-presence-dot dp-presence-dot--${person.online ? (state.presence[person.id]?.status ?? "online") : "offline"}`} />
                <small>{person.online ? (state.presence[person.id]?.status ?? "online") : "offline"}</small>
              </span>
            ))}
          </div>
          <p className="dp-ofc-info-note">Encrypted in transit (TLS 1.3) between paired systems only — sniffing the network shows no message text. Friendly systems pair once; mouse/keyboard control still asks approval every time.</p>
        </aside>
      )}

      {forwarding && (
        <div className="dp-modal-backdrop" role="dialog" aria-modal="true" aria-label="Forward message">
          <div className="dp-modal dp-ofc-modal">
            <h3>Forward to…</h3>
            <p className="dp-office-empty">{previewOf(forwarding)}</p>
            {convAll.map((c) => (
              <button key={c.id} type="button" className="dp-wa-forwardrow" onClick={() => forwardTo(c.id)}>
                <span className={`dp-ofc-avatar dp-ofc-avatar--sm dp-ofc-avatar--${c.label.length % 4}`}>{c.label.slice(0, 1)}</span>{c.label}
              </button>
            ))}
            <div className="dp-office-row">
              <button type="button" onClick={() => setForwarding(null)}>Cancel</button>
            </div>
          </div>
        </div>
      )}

      {creating && (
        <div className="dp-modal-backdrop" role="dialog" aria-modal="true" aria-label="Create group">
          <div className="dp-modal dp-ofc-modal">
            <h3>Create group</h3>
            <input value={groupName} onChange={(e) => setGroupName(e.target.value)} placeholder="Group name — e.g. Design team" autoFocus />
            <p className="dp-office-empty">Add connected people:</p>
            {people.length === 0 && <p className="dp-office-empty">No friendly systems yet — pair one from Discover first.</p>}
            {people.map((person) => (
              <label key={person.id} className="dp-ofc-check">
                <input type="checkbox" checked={groupMembers.includes(person.id)}
                  onChange={(e) => setGroupMembers((m) => e.target.checked ? [...m, person.id] : m.filter((x) => x !== person.id))} />
                {person.name}{person.online ? "" : " (offline — invite queued)"}
              </label>
            ))}
            <div className="dp-office-row">
              <button type="button" onClick={() => setCreating(false)}>Cancel</button>
              <button type="button" className="dp-ofc-primary" onClick={createGroup}>Create group</button>
            </div>
          </div>
        </div>
      )}
      {proofFor && (() => { const m = state.chat.find((x) => x.id === proofFor); if (!m) return null; return (
        <div className="dp-modal-backdrop" onClick={() => setProofFor(null)}>
          <div className="dp-modal dp-proof-modal" role="dialog" aria-label="Delivery proof" onClick={(e) => e.stopPropagation()}>
            <h3>Delivery proof</h3>
            <p className="dp-proof-text">{previewOf(m).slice(0, 140)}</p>
            <ol className="dp-proof-steps">
              {deliveryProof(m, state).map((step) => (
                <li key={step.label} className={step.done ? "done" : ""}>
                  <span>{step.done ? "✓" : "◷"}</span><strong>{step.label}</strong>
                  <small>{step.at ? new Date(step.at).toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }) : "waiting"}</small>
                </li>))}
            </ol>
            <p className="dp-proof-note">Encrypted peer-to-peer. Queued messages retry automatically with backoff and sync when the system reconnects.</p>
            <div className="dp-modal-actions">
              {m.queued && <button type="button" className="dp-ofc-primary" onClick={() => { retryQueued(m.id); void flushOutbox(connected.map((x) => x.peer_id_hex)); }}>Retry now</button>}
              <button type="button" onClick={() => setProofFor(null)}>Close</button>
            </div>
          </div>
        </div>); })()}

    </div>
  );
}
