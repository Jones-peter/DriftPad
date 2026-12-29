import { useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { Mascot } from "../ui/Mascot";
import { BellIcon, CalendarIcon, CheckSquareIcon, ChatIcon, CloseIcon, NoteIcon } from "../ui/Icons";
import { openJoinUrl } from "../../daemonClient";
import { buildUpcoming, markAllNotificationsRead, markChannelRead, unreadNotificationCount, updateOffice, useOfficeState, type AlertItem } from "../../pages/officeStore";

/**
 * Notifications overlay: a bell in the topbar opens a panel that
 * slides in from the right over a blurred backdrop. It floats above
 * the page — opening or closing it never resizes or stretches the
 * layout underneath. Mascot + icons only, no emoji.
 */
export function NotificationsSidebar(props: {
  onOpenTab: (tab: "home" | "chat" | "workdesk" | "people") => void;
  /** Open Chat on the exact conversation a notification came from. */
  onOpenChat?: (channel?: string) => void;
  /** Live pending connection/approval requests, counted in the bell. */
  pendingRequests?: number;
}) {
  const office = useOfficeState();
  const [open, setOpen] = useState(() =>
    import.meta.env.DEV
    && new URLSearchParams(window.location.search).get("notifMock") === "1");
  const close = () => setOpen(false);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") close(); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open]);

  const unread = useMemo(() => {
    const read = office.chatRead ?? {};
    return office.chat.filter((m) => !m.mine && !m.deleted
      && m.at > (read[m.channel ?? "desk"] ?? 0)).length;
  }, [office.chat, office.chatRead]);
  const pendingRequests = props.pendingRequests ?? 0;
  const badge = unreadNotificationCount(office, pendingRequests);
  const upcoming = useMemo(() => buildUpcoming(office, Date.now()).slice(0, 6), [office]);

  // Mark-all-read also reads chat — bell, center and chat sync.
  const markAllRead = () => updateOffice((s) => markAllNotificationsRead(s, Date.now()));
  const openAlert = (a: AlertItem) => {
    updateOffice((s) => a.channel
      ? markChannelRead({ ...s, alerts: s.alerts.map((x) => x.id === a.id ? { ...x, read: true } : x) }, a.channel, Date.now())
      : { ...s, alerts: s.alerts.map((x) => x.id === a.id ? { ...x, read: true } : x) });
    if (a.kind === "chat" || a.kind === "mention" || a.kind === "reaction" || a.kind === "group" || a.channel) {
      close(); if (props.onOpenChat) props.onOpenChat(a.channel); else props.onOpenTab("chat");
    } else if (a.kind === "task" || a.kind === "reminder" || a.kind === "meeting" || a.kind === "health" || a.kind === "focus" || a.kind === "board" || a.kind === "poll") go("workdesk");
    else go("home"); // system alerts land on Discover, never a dead click
  };
  const groups: Array<{ label: string; items: AlertItem[] }> = [
    { label: "Chat", items: office.alerts.filter((a) => ["chat", "mention", "reaction", "group"].includes(a.kind ?? "") || a.channel) },
    { label: "Tasks & reminders", items: office.alerts.filter((a) => ["task", "reminder", "health", "focus"].includes(a.kind ?? "")) },
    { label: "Meetings & team", items: office.alerts.filter((a) => ["meeting", "board", "poll"].includes(a.kind ?? "")) },
    { label: "System", items: office.alerts.filter((a) => !a.kind || a.kind === "system") },
  ].filter((g) => g.items.length > 0);
  const clearAlerts = () => updateOffice((s) => ({ ...s, alerts: [] }));
  const go = (tab: "home" | "chat" | "workdesk" | "people") => { close(); props.onOpenTab(tab); };

  const kindIcon = (kind: string) => kind === "meeting" ? <CalendarIcon size={14} />
    : kind === "task" ? <CheckSquareIcon size={14} />
    : kind === "note" ? <NoteIcon size={14} /> : <BellIcon size={14} />;

  return (
    <>
      <button type="button" className="dp-notif-bell" onClick={() => setOpen(true)}
        title="Notifications" aria-label={`Open notifications${badge ? `, ${badge} unread` : ""}`}
        aria-expanded={open}>
        <BellIcon size={15} />
        {badge > 0 && <b>{badge > 99 ? "99+" : badge}</b>}
      </button>

      {/* Portal: the topbar's backdrop-filter would otherwise trap
          this fixed overlay inside the 54px header. */}
      {createPortal(
      <div className={`dp-notif-overlay${open ? " open" : ""}`} aria-hidden={!open}>
        <button type="button" className="dp-notif-backdrop" onClick={close}
          aria-label="Close notifications" tabIndex={open ? 0 : -1} />
        <aside className="dp-notif-panel" role="dialog" aria-modal="true" aria-label="Notifications">
          <header>
            <span className="dp-notif-title"><Mascot pose={badge ? "approval" : "connected"} size={34} />
              <span><strong>Notifications</strong>
                <small>{badge ? `${badge} unread` : "All caught up"}</small></span></span>
            <button type="button" className="dp-ofc-iconbtn" onClick={close}
              title="Close notifications" aria-label="Close notifications"
              tabIndex={open ? 0 : -1}><CloseIcon size={14} /></button>
          </header>

          {pendingRequests > 0 && (
            <button type="button" className="dp-notif-chat dp-notif-request" onClick={() => go("home")}
              tabIndex={open ? 0 : -1}>
              <BellIcon size={15} /> {pendingRequests} connection request{pendingRequests === 1 ? "" : "s"} waiting
              <span>Review</span>
            </button>
          )}

          {unread > 0 && (
            <button type="button" className="dp-notif-chat" onClick={() => go("chat")}
              tabIndex={open ? 0 : -1}>
              <ChatIcon size={15} /> {unread} unread message{unread === 1 ? "" : "s"}
              <span>Open Chat</span>
            </button>
          )}

          <section>
            <div className="dp-notif-sec-head"><h3>Coming up</h3>
              <button type="button" onClick={() => go("workdesk")} tabIndex={open ? 0 : -1}>Work Desk</button></div>
            {upcoming.length === 0 && <p className="dp-notif-empty">Nothing coming up. Meetings, reminders and due tasks land here together.</p>}
            {upcoming.map((u) => (
              <div key={u.id} className={`dp-notif-item${u.overdue ? " overdue" : ""}`}>
                <button type="button" className="dp-notif-main" onClick={() => go("workdesk")}
                  tabIndex={open ? 0 : -1} title="Open in Work Desk">
                  <span className="dp-notif-kind">{kindIcon(u.kind)}</span>
                  <span className="dp-notif-text"><strong>{u.title}</strong>
                    <small>{u.at === Number.MAX_SAFE_INTEGER ? u.detail
                      : `${new Date(u.at).toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })}${u.detail ? ` · ${u.detail}` : ""}`}</small></span>
                </button>
                {u.link && <button type="button" className="dp-notif-join" onClick={() => void openJoinUrl(u.link!)}
                  tabIndex={open ? 0 : -1}>Join</button>}
              </div>
            ))}
          </section>

          <section>
            <div className="dp-notif-sec-head"><h3>Recent</h3>
              <span>
                {badge > 0 && <button type="button" onClick={markAllRead} tabIndex={open ? 0 : -1}>Mark all read</button>}
                {office.alerts.length > 0 && <button type="button" onClick={clearAlerts} tabIndex={open ? 0 : -1}>Clear</button>}
              </span></div>
            {office.alerts.length === 0 && (
              <div className="dp-notif-empty dp-notif-empty--mascot">
                <Mascot pose="idle" size={52} /><span>No notifications yet. Chat, tasks, reminders and meetings land here.</span>
              </div>
            )}
            {groups.map((g) => (
              <div key={g.label} className="dp-notif-group">
                <h4>{g.label}<small>{g.items.filter((a) => !a.read).length || ""}</small></h4>
                {g.items.slice(0, 12).map((a) => (
                  <div key={a.id} className={`dp-notif-item dp-notif-alert${a.read ? "" : " unread"}`}>
                    <button type="button" className="dp-notif-main" tabIndex={open ? 0 : -1} onClick={() => openAlert(a)}>
                      <span className="dp-notif-kind">{a.kind === "meeting" ? <CalendarIcon size={13} />
                        : a.kind === "task" ? <CheckSquareIcon size={13} />
                        : a.channel || a.kind === "chat" || a.kind === "mention" || a.kind === "reaction" || a.kind === "group" ? <ChatIcon size={13} />
                        : <BellIcon size={13} />}</span>
                      <span className="dp-notif-text"><strong>{a.title}</strong>
                        {a.body && <small className="dp-notif-body">{a.body}</small>}
                        <small className="dp-notif-time">{new Date(a.at).toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })}</small></span>
                      {!a.read && <i className="dp-notif-dot" />}
                    </button>
                    {a.link && <button type="button" className="dp-notif-join" onClick={() => void openJoinUrl(a.link!)} tabIndex={open ? 0 : -1}>Join</button>}
                  </div>
                ))}
              </div>
            ))}
          </section>
        </aside>
      </div>, document.body)}
    </>
  );
}
