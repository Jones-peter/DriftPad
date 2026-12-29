import { useMemo, useState } from "react";
import { Mascot } from "../ui/Mascot";
import { BellIcon, CalendarIcon, CheckSquareIcon, ChatIcon, CloseIcon, NoteIcon } from "../ui/Icons";
import { buildUpcoming, updateOffice, useOfficeState } from "../../pages/officeStore";

/**
 * Right-side notifications sidebar: collapsible to a slim rail,
 * remembers its state, and is the one place for alerts, unread
 * chat and what's coming up next. Mascot + icons only, no emoji.
 */
export function NotificationsSidebar(props: {
  onOpenTab: (tab: "chat" | "workdesk" | "people") => void;
}) {
  const office = useOfficeState();
  const [open, setOpen] = useState(() => {
    try { return localStorage.getItem("driftpad.notifSidebar") !== "closed"; } catch { return true; }
  });
  const toggle = () => setOpen((o) => {
    try { localStorage.setItem("driftpad.notifSidebar", o ? "closed" : "open"); } catch { /* ignore */ }
    return !o;
  });

  const unread = useMemo(() => {
    const read = office.chatRead ?? {};
    return office.chat.filter((m) => !m.mine && !m.deleted
      && m.at > (read[m.channel ?? "desk"] ?? 0)).length;
  }, [office.chat, office.chatRead]);
  const unreadAlerts = office.alerts.filter((a) => !a.read).length;
  const badge = unread + unreadAlerts;
  const upcoming = useMemo(() => buildUpcoming(office, Date.now()).slice(0, 6), [office]);

  const markAllRead = () => updateOffice((s) => ({
    ...s, alerts: s.alerts.map((a) => ({ ...a, read: true })),
  }));
  const clearAlerts = () => updateOffice((s) => ({ ...s, alerts: [] }));

  if (!open) {
    return (
      <aside className="dp-notif-rail" aria-label="Notifications">
        <button type="button" className="dp-notif-rail-btn" onClick={toggle}
          title="Open notifications" aria-label={`Open notifications${badge ? `, ${badge} unread` : ""}`}>
          <BellIcon size={17} />
          {badge > 0 && <b>{badge > 99 ? "99+" : badge}</b>}
        </button>
        <span className="dp-notif-rail-mascot"><Mascot pose={badge ? "approval" : "idle"} size={30} /></span>
      </aside>
    );
  }

  const kindIcon = (kind: string) => kind === "meeting" ? <CalendarIcon size={14} />
    : kind === "task" ? <CheckSquareIcon size={14} />
    : kind === "note" ? <NoteIcon size={14} /> : <BellIcon size={14} />;

  return (
    <aside className="dp-notif-sidebar" aria-label="Notifications">
      <header>
        <span className="dp-notif-title"><Mascot pose={badge ? "approval" : "connected"} size={34} />
          <span><strong>Notifications</strong>
            <small>{badge ? `${badge} unread` : "All caught up"}</small></span></span>
        <button type="button" className="dp-ofc-iconbtn" onClick={toggle}
          title="Collapse notifications" aria-label="Collapse notifications"><CloseIcon size={14} /></button>
      </header>

      {unread > 0 && (
        <button type="button" className="dp-notif-chat" onClick={() => props.onOpenTab("chat")}>
          <ChatIcon size={15} /> {unread} unread message{unread === 1 ? "" : "s"}
          <span>Open Chat</span>
        </button>
      )}

      <section>
        <div className="dp-notif-sec-head"><h3>Coming up</h3>
          <button type="button" onClick={() => props.onOpenTab("workdesk")}>Work Desk</button></div>
        {upcoming.length === 0 && <p className="dp-notif-empty">Nothing coming up. Meetings, reminders and due tasks land here together.</p>}
        {upcoming.map((u) => (
          <div key={u.id} className={`dp-notif-item${u.overdue ? " overdue" : ""}`}>
            <span className="dp-notif-kind">{kindIcon(u.kind)}</span>
            <span className="dp-notif-text"><strong>{u.title}</strong>
              <small>{u.at === Number.MAX_SAFE_INTEGER ? u.detail
                : `${new Date(u.at).toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })}${u.detail ? ` · ${u.detail}` : ""}`}</small></span>
            {u.link && <a className="dp-notif-join" href={u.link} target="_blank" rel="noreferrer">Join</a>}
          </div>
        ))}
      </section>

      <section>
        <div className="dp-notif-sec-head"><h3>Recent</h3>
          <span>
            {unreadAlerts > 0 && <button type="button" onClick={markAllRead}>Mark read</button>}
            {office.alerts.length > 0 && <button type="button" onClick={clearAlerts}>Clear</button>}
          </span></div>
        {office.alerts.length === 0 && (
          <div className="dp-notif-empty dp-notif-empty--mascot">
            <Mascot pose="idle" size={52} /><span>No notifications yet.</span>
          </div>
        )}
        {office.alerts.slice(0, 20).map((a) => (
          <button key={a.id} type="button" className={`dp-notif-item dp-notif-alert${a.read ? "" : " unread"}`}
            onClick={() => updateOffice((s) => ({
              ...s, alerts: s.alerts.map((x) => x.id === a.id ? { ...x, read: true } : x),
            }))}>
            <span className="dp-notif-kind"><BellIcon size={14} /></span>
            <span className="dp-notif-text"><strong>{a.title}</strong>
              {a.body && <small>{a.body}</small>}
              <small>{new Date(a.at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}</small></span>
            {!a.read && <i className="dp-notif-dot" />}
          </button>
        ))}
      </section>
    </aside>
  );
}
