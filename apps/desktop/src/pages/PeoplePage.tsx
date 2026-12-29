import { useMemo, useState } from "react";
import type {
  DaemonPersistentConfig, LivePeerMetric, PendingPairingRequest, UiSnapshotData,
} from "../daemonClient";
import { Mascot } from "../components/ui/Mascot";
import { ChatIcon, PlusIcon, SearchIcon, TrashIcon } from "../components/ui/Icons";
import { identityFor, uid, updateOffice, useOfficeState } from "./officeStore";

/**
 * Friends: manage friendly (paired-once) systems with real
 * presence (received over the Work Desk lane), chat groups as
 * Teams, custom friend lists, and live connection requests.
 */
export function PeoplePage(props: {
  snapshot: UiSnapshotData; liveMetrics: LivePeerMetric[];
  onUpdateConfig: (u: (p: DaemonPersistentConfig) => DaemonPersistentConfig) => void;
  onToast: (k: "info" | "warn" | "error", t: string, b?: string) => void;
  onOpenChat?: (channel?: string) => void;
  onAddFriend?: () => void;
  pendingPairing?: PendingPairingRequest | null;
  onConnectPeer?: (peerIdHex: string) => void;
}) {
  const { snapshot, liveMetrics, onUpdateConfig, onOpenChat, onAddFriend, pendingPairing, onConnectPeer } = props;
  const settings = snapshot.config.settings;
  const identity = identityFor(snapshot);
  const myName = identity.myName;
  const office = useOfficeState();
  const [search, setSearch] = useState("");
  const [tab, setTab] = useState<"all" | "online" | "teams" | "lists" | "requests">("all");
  const [sort, setSort] = useState<"recent" | "name">("recent");
  const [newListName, setNewListName] = useState("");
  const [listMembers, setListMembers] = useState<Record<string, string>>({});

  const connected = useMemo(() => liveMetrics.filter((m) => m.connected), [liveMetrics]);
  const connectedIds = new Set(connected.map((m) => m.peer_id_hex));

  interface Person { id: string; name: string; online: boolean; status: string; picture?: string; detail: string; lastChatAt: number }
  const people: Person[] = useMemo(() => {
    const byId = new Map<string, Person>();
    const lastChat = (peerId: string) =>
      office.chat.filter((m) => m.channel === `private:${peerId}`).reduce((a, m) => Math.max(a, m.at), 0);
    for (const m of connected) {
      const pr = office.presence[m.peer_id_hex];
      byId.set(m.peer_id_hex, {
        id: m.peer_id_hex,
        name: pr?.name || m.display_name?.trim() || "System",
        online: true,
        status: pr?.status ?? "online",
        picture: pr?.picture,
        detail: `Connected system · ${m.rtt_ms} ms${m.battery_percent != null ? ` · Battery ${m.battery_percent}%${m.charging ? " charging" : ""}` : ""}${m.volume_percent != null ? ` · Volume ${m.muted ? "muted" : `${m.volume_percent}%`}` : ""}`,
        lastChatAt: lastChat(m.peer_id_hex),
      });
    }
    for (const x of snapshot.peers.filter((y) => !y.revoked)) {
      if (byId.has(x.peer_id_hex)) continue;
      const pr = office.presence[x.peer_id_hex];
      byId.set(x.peer_id_hex, {
        id: x.peer_id_hex,
        name: pr?.name || x.display_name,
        online: false,
        status: "offline",
        picture: pr?.picture,
        detail: "Friendly system · remembered, pairs once",
        lastChatAt: lastChat(x.peer_id_hex),
      });
    }
    return [...byId.values()];
  }, [connected, snapshot.peers, office.presence, office.chat]);

  const q = search.trim().toLowerCase();
  const visible = people
    .filter((person) => !q || person.name.toLowerCase().includes(q))
    .filter((person) => tab !== "online" || person.online)
    .sort((a, b) => sort === "name"
      ? a.name.localeCompare(b.name)
      : b.lastChatAt - a.lastChatAt || Number(b.online) - Number(a.online) || a.name.localeCompare(b.name));
  const onlineVisible = visible.filter((person) => person.online);

  const setStatus = (status: "online" | "away" | "busy") =>
    onUpdateConfig((cfg) => ({ ...cfg, settings: { ...cfg.settings, presence_status: status } }));
  const avatarCls = (n: string) => `dp-ofc-avatar dp-ofc-avatar--${n.length % 4}`;
  const avatar = (person: Person) => person.picture
    ? <img className="dp-ofc-avatar" src={person.picture} alt="" />
    : <span className={avatarCls(person.name)}>{person.name.slice(0, 1).toUpperCase()}</span>;

  const createList = () => {
    const name = newListName.trim();
    if (!name) return;
    updateOffice((s) => ({ ...s, friendLists: [...s.friendLists, { id: uid(), name, memberIds: [] }] }));
    setNewListName("");
  };

  return (
    <div className="dp-ofc dp-ofc-page">
      <header className="dp-ofc-page-head">
        <div>
          <h2>Friends</h2>
          <p>Manage your network &amp; teams · friendly systems pair once, no daily re-connect</p>
        </div>
        <div className="dp-ofc-head-actions">
          <div className="dp-ofc-presence" role="group" aria-label="My status">
            {settings.profile_picture
              ? <img className="dp-ofc-avatar dp-ofc-avatar--sm" src={settings.profile_picture} alt="" />
              : <span className={`${avatarCls(myName)} dp-ofc-avatar--sm`}>{myName.slice(0, 1).toUpperCase()}</span>}
            <strong>{myName}</strong>
            {(["online", "away", "busy"] as const).map((st) => (
              <button key={st} type="button" className={settings.presence_status === st ? "on" : ""} onClick={() => setStatus(st)}>
                <i className={`dp-presence-dot dp-presence-dot--${st}`} />{st}
              </button>
            ))}
            <label className="dp-ofc-dnd">
              <input type="checkbox" checked={settings.dnd_enabled ?? false}
                onChange={(e) => onUpdateConfig((cfg) => ({ ...cfg, settings: { ...cfg.settings, dnd_enabled: e.target.checked } }))} />
              DND
            </label>
          </div>
          <button type="button" className="dp-ofc-primary" onClick={() => onAddFriend?.()}><PlusIcon size={14} /> Add Friend</button>
        </div>
      </header>

      <label className="dp-ofc-search dp-ofc-search--wide"><SearchIcon size={14} />
        <input value={search} onChange={(e) => setSearch(e.target.value)} placeholder="Search friends, teams, or systems…" />
      </label>

      <div className="dp-ofc-tabs">
        <button type="button" className={tab === "all" ? "on" : ""} onClick={() => setTab("all")}>All <b>{people.length}</b></button>
        <button type="button" className={tab === "online" ? "on" : ""} onClick={() => setTab("online")}>Online <b>{connectedIds.size}</b></button>
        <button type="button" className={tab === "teams" ? "on" : ""} onClick={() => setTab("teams")}>Teams <b>{office.groups.length}</b></button>
        <button type="button" className={tab === "lists" ? "on" : ""} onClick={() => setTab("lists")}>My Lists <b>{office.friendLists.length}</b></button>
        <button type="button" className={tab === "requests" ? "on" : ""} onClick={() => setTab("requests")}>
          Requests{pendingPairing ? <b>1</b> : null}
        </button>
        <span className="dp-ofc-sort">Sort:
          <select value={sort} onChange={(e) => setSort(e.target.value as "recent" | "name")} aria-label="Sort friends">
            <option value="recent">Recent chat</option><option value="name">Name</option>
          </select>
        </span>
      </div>

      {(tab === "all" || tab === "online") && onlineVisible.length > 0 && (
        <section className="dp-ofc-online-now">
          <h3>Online Now — {onlineVisible.length}</h3>
          <div className="dp-ofc-online-row">
            {onlineVisible.map((person) => (
              <button key={person.id} type="button" className="dp-ofc-online-person"
                onClick={() => onOpenChat?.(`private:${person.id}`)}>
                <span className="dp-ofc-avatarwrap">{avatar(person)}
                  <i className={`dp-presence-dot dp-presence-dot--${person.status}`} /></span>
                <span>{person.name.split(" ")[0]}</span>
                <small>{person.status}</small>
              </button>
            ))}
          </div>
        </section>
      )}

      {(tab === "all" || tab === "online") && (
        <section className="dp-ofc-friend-list">
          {visible.map((person) => (
            <article key={person.id} className="dp-ofc-friend-row">
              <span className="dp-ofc-avatarwrap">{avatar(person)}
                <i className={`dp-presence-dot dp-presence-dot--${person.status}`} /></span>
              <div className="dp-ofc-friend-text">
                <strong>{person.name}</strong>
                <small>{person.detail}</small>
              </div>
              <span className={`dp-ofc-status${person.online ? " dp-ofc-status--online" : ""}`}>
                {person.online ? `● ${person.status}` : "○ Offline"}
              </span>
              <button type="button" className="dp-ofc-ghost" onClick={() => onOpenChat?.(`private:${person.id}`)}>
                <ChatIcon size={14} /> Message
              </button>
              {!person.online && (
                <button type="button" className="dp-ofc-ghost" onClick={() => onConnectPeer?.(person.id)}>Connect</button>
              )}
            </article>
          ))}
          {visible.length === 0 && (
            <div className="dp-ofc-thread-empty">
              <Mascot pose="empty" size={96} />
              <strong>{q ? "No matching friends" : "No one here yet"}</strong>
              <p>Connect a system once from Discover — it becomes a friendly system here, remembered for chat, tasks and files.</p>
              <button type="button" className="dp-ofc-primary" onClick={() => onAddFriend?.()}><PlusIcon size={14} /> Add Friend</button>
            </div>
          )}
        </section>
      )}

      {tab === "teams" && (
        <section className="dp-ofc-friend-list">
          {office.groups
            .filter((g) => !q || g.name.toLowerCase().includes(q))
            .map((g) => (
              <article key={g.id} className="dp-ofc-friend-row">
                <span className={avatarCls(g.name)}>{g.name.split(" ").map((w) => w[0]).slice(0, 2).join("")}</span>
                <div className="dp-ofc-friend-text">
                  <strong>{g.name}</strong>
                  <small>{(g.memberIds ?? g.members).length} members · {(g.memberIds ?? []).filter((id) => connectedIds.has(id)).length} online
                    {g.members.length ? ` · ${g.members.join(", ")}` : ""}</small>
                </div>
                <button type="button" className="dp-ofc-ghost" onClick={() => onOpenChat?.(`group:${g.id}`)}>
                  <ChatIcon size={14} /> Open chat
                </button>
              </article>
            ))}
          {office.groups.length === 0 && (
            <div className="dp-ofc-thread-empty">
              <Mascot pose="searching" size={88} />
              <strong>No teams yet</strong>
              <p>Create a group in Chat — it becomes a team here.</p>
              <button type="button" className="dp-ofc-primary" onClick={() => onOpenChat?.()}>Open Chat</button>
            </div>
          )}
        </section>
      )}

      {tab === "lists" && (
        <section className="dp-ofc-friend-list">
          <div className="dp-ofc-addtask">
            <input value={newListName} onChange={(e) => setNewListName(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && createList()} placeholder="New list name — e.g. Design team" />
            <button type="button" className="dp-ofc-primary" onClick={createList}><PlusIcon size={14} /> Create list</button>
          </div>
          {office.friendLists.map((list) => (
            <article key={list.id} className="dp-ofc-friend-row dp-ofc-list-row">
              <div className="dp-ofc-friend-text">
                <strong>{list.name}</strong>
                <small>{list.memberIds.length === 0 ? "No members yet"
                  : list.memberIds.map((id) => people.find((x) => x.id === id)?.name ?? office.presence[id]?.name ?? "System").join(", ")}</small>
              </div>
              <select aria-label={`Add to ${list.name}`} value={listMembers[list.id] ?? ""}
                onChange={(e) => setListMembers((m) => ({ ...m, [list.id]: e.target.value }))}>
                <option value="">Add friend…</option>
                {people.filter((x) => !list.memberIds.includes(x.id)).map((x) => (
                  <option key={x.id} value={x.id}>{x.name}</option>
                ))}
              </select>
              <button type="button" className="dp-ofc-ghost" disabled={!listMembers[list.id]}
                onClick={() => {
                  const peerId = listMembers[list.id];
                  if (!peerId) return;
                  updateOffice((s) => ({
                    ...s,
                    friendLists: s.friendLists.map((l) => l.id === list.id
                      ? { ...l, memberIds: [...new Set([...l.memberIds, peerId])] } : l),
                  }));
                  setListMembers((m) => ({ ...m, [list.id]: "" }));
                }}>Add</button>
              {list.memberIds.map((id) => (
                <button key={id} type="button" className="dp-ofc-chipbtn" title="Remove from list"
                  onClick={() => updateOffice((s) => ({
                    ...s,
                    friendLists: s.friendLists.map((l) => l.id === list.id
                      ? { ...l, memberIds: l.memberIds.filter((x) => x !== id) } : l),
                  }))}>
                  {people.find((x) => x.id === id)?.name ?? "System"} ×
                </button>
              ))}
              <button type="button" aria-label={`Delete list ${list.name}`}
                onClick={() => updateOffice((s) => ({ ...s, friendLists: s.friendLists.filter((l) => l.id !== list.id) }))}>
                <TrashIcon size={14} />
              </button>
            </article>
          ))}
          {office.friendLists.length === 0 && (
            <div className="dp-ofc-thread-empty">
              <Mascot pose="idle" size={88} />
              <strong>No lists yet</strong>
              <p>Create a list above and add friendly systems to it.</p>
            </div>
          )}
        </section>
      )}

      {tab === "requests" && (
        pendingPairing ? (
          <section className="dp-ofc-friend-list">
            <article className="dp-ofc-friend-row">
              <span className={avatarCls(pendingPairing.peer_name)}>{pendingPairing.peer_name.slice(0, 1).toUpperCase()}</span>
              <div className="dp-ofc-friend-text">
                <strong>{pendingPairing.peer_name} wants to connect</strong>
                <small>{pendingPairing.remote_address} · code {pendingPairing.confirmation_code} · approval popup is open</small>
              </div>
              <span className="dp-ofc-status">Waiting for you</span>
            </article>
          </section>
        ) : (
          <div className="dp-ofc-thread-empty">
            <Mascot pose="approval" size={88} />
            <strong>No pending requests</strong>
            <p>Connection requests appear here and in the notch, and always need your approval.</p>
          </div>
        )
      )}

      <section className="dp-ofc-suggest">
        <Mascot pose="connected" size={54} />
        <div><strong>Friendly connect — pair once</strong>
          <small>Approved systems are remembered for chat, tasks and files. Mouse/keyboard control still asks approval every time.</small></div>
        <button type="button" className="dp-ofc-ghost" onClick={() => onAddFriend?.()}>Discover</button>
      </section>
    </div>
  );
}
