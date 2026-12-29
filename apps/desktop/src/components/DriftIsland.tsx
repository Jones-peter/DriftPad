import { useEffect, useState } from "react";
import {
  fetchLivePeerMetrics,
  fetchLocalSystemStatus,
  fetchPendingPairingRequest,
  respondToPairingRequest,
  subscribeTransferProgress,
  type LivePeerMetric,
  type SystemStatus,
  type PendingPairingRequest,
  type TransferProgressEvent,
} from "../daemonClient";
import { Mascot, type MascotPose } from "./ui/Mascot";
import {
  loadOffice, uid, updateOffice, useOfficeState, type OfficeState,
} from "../pages/officeStore";
import { BatteryIcon, BellIcon, BoltIcon, CalendarIcon, ChatIcon, ClipboardIcon, ClockIcon, ComputerIcon, MusicIcon, NextIcon, NoteIcon, PlayPauseIcon, SparklesIcon, TrashIcon, VolumeIcon } from "./ui/Icons";

/**
 * Drift Island (`?island=1`): a compact mascot pill overlay at the
 * top-centre of the screen, opened by the backend as its own
 * transparent, always-on-top, non-focusable window — it never
 * steals focus or keystrokes. It expands in place for the events
 * that matter (approval prompt, transfer progress, connection
 * change) and otherwise stays a small status pill. Clicking it
 * expands/collapses; the approval action opens the real approval
 * window (the island itself never approves anything).
 */

export type IslandKind = "approval" | "transfer" | "connected" | "idle";

export interface IslandState {
  kind: IslandKind;
  pose: MascotPose;
  title: string;
  detail: string;
  /** 0..100 for transfer, otherwise undefined. */
  progress?: number;
  chips: string[];
}

export function deriveIslandState(input: {
  pending: PendingPairingRequest | null;
  transfer: TransferProgressEvent | null;
  metrics: LivePeerMetric[];
  localStatus?: SystemStatus | null;
}): IslandState {
  const chips: string[] = [];
  const ls = input.localStatus;
  if (ls?.battery_percent != null) chips.push(`Battery ${ls.battery_percent}%${ls.charging ? " charging" : ""}`);
  if (ls?.volume_percent != null) chips.push(ls.muted ? "Muted" : `Volume ${ls.volume_percent}%`);
  for (const m of input.metrics.filter((x) => x.connected)) {
    const name = m.display_name?.trim() || "System";
    if (m.battery_percent != null) chips.push(`${name} battery ${m.battery_percent}%`);
    if (m.volume_percent != null) chips.push(`${name} volume ${m.muted ? "muted" : `${m.volume_percent}%`}`);
  }
  if (input.pending) {
    return {
      kind: "approval",
      pose: "approval",
      title: `${input.pending.peer_name} wants to connect`,
      detail: "Accept or reject right here",
      chips,
    };
  }
  const t = input.transfer;
  const transferActive = t && !["done", "complete", "completed", "failed", "error", "cancelled", "canceled"].includes((t.status ?? "").toLowerCase());
  if (t && transferActive && t.total_bytes > 0 && t.bytes_done < t.total_bytes) {
    return {
      kind: "transfer",
      pose: "transfer",
      title: t.file_name,
      detail: `Transferring to ${t.target}`,
      progress: Math.min(100, Math.round((t.bytes_done * 100) / t.total_bytes)),
      chips,
    };
  }
  const connected = input.metrics.filter((m) => m.connected);
  if (connected.length > 0) {
    const names = connected
      .map((m) => m.display_name?.trim())
      .filter((n): n is string => Boolean(n));
    return {
      kind: "connected",
      pose: "connected",
      title:
        names.length > 0
          ? `Connected to ${names.join(", ")}`
          : `${connected.length} system${connected.length === 1 ? "" : "s"} connected`,
      detail: "Drift across screens",
      chips,
    };
  }
  return {
    kind: "idle",
    pose: "idle",
    title: "DriftPad",
    detail: "Waiting for a system",
    chips,
  };
}

/** Dev preview states (?island=1&islandMock=hidden|pill|notification|open|approval|transfer|connected). */
function devMockName(): string | null {
  if (!import.meta.env.DEV || typeof window === "undefined") return null;
  return new URLSearchParams(window.location.search).get("islandMock");
}

function devMockState(): IslandState | null {
  const mock = devMockName();
  if (mock === "approval") {
    return deriveIslandState({
      pending: {
        id: 0,
        peer_name: "Studio Laptop",
        fingerprint_hex: "",
        remote_address: "192.168.1.42:24800",
        confirmation_code: "418 207",
        expires_at_unix_s: 0,
      },
      transfer: null,
      metrics: [],
      localStatus: { battery_percent: 73, charging: true, volume_percent: 40, muted: false },
    });
  }
  if (mock === "transfer") {
    return deriveIslandState({
      pending: null,
      transfer: {
        id: "mock",
        file_name: "design-assets.zip",
        target: "Home PC",
        bytes_done: 72,
        total_bytes: 100,
        status: "transferring",
      },
      metrics: [],
      localStatus: { battery_percent: 73, charging: true, volume_percent: 40, muted: false },
    });
  }
  if (mock === "notification") {
    return {
      kind: "connected",
      pose: "connected",
      title: "Priya Nair: Roadmap deck is ready for review",
      detail: "Chat · DriftPad Work Desk",
      chips: ["Battery 73% charging", "Volume 40%"],
    };
  }
  if (mock === "connected" || mock === "pill" || mock === "open" || mock === "hidden" || mock === "batteries" || mock === "today" || mock === "note" || mock === "clipboard") {
    return deriveIslandState({
      pending: null,
      transfer: null,
      metrics: [
        {
          peer_id_hex: "a1b2",
          screen_number: 2,
          connected: true,
          rtt_ms: 4,
          display_name: "Home PC",
          motion_coalesced: 0,
          enter_acked: true,
          injection_failures: 0,
          battery_percent: 86,
          charging: false,
          volume_percent: 55,
          muted: false,
        },
        {
          peer_id_hex: "c3d4",
          screen_number: 3,
          connected: true,
          rtt_ms: 6,
          display_name: "Studio Laptop",
          motion_coalesced: 0,
          enter_acked: true,
          injection_failures: 0,
          battery_percent: 55,
          charging: true,
          volume_percent: 30,
          muted: false,
        },
      ],
      localStatus: { battery_percent: 73, charging: true, volume_percent: 40, muted: false },
    });
  }
  return null;
}

export function DriftIsland() {
  const [mock] = useState(devMockState);
  const [pending, setPending] = useState<PendingPairingRequest | null>(null);
  const [transfer, setTransfer] = useState<TransferProgressEvent | null>(null);
  const [metrics, setMetrics] = useState<LivePeerMetric[]>(() =>
    devMockName() ? [
      { peer_id_hex: "a1b2", screen_number: 2, connected: true, rtt_ms: 4, display_name: "Home PC", motion_coalesced: 0, enter_acked: true, injection_failures: 0, battery_percent: 86, charging: false, volume_percent: 55, muted: false },
      { peer_id_hex: "c3d4", screen_number: 3, connected: true, rtt_ms: 6, display_name: "Studio Laptop", motion_coalesced: 0, enter_acked: true, injection_failures: 0, battery_percent: 55, charging: true, volume_percent: 30, muted: false },
    ] : []);
  const [localStatus, setLocalStatus] = useState<SystemStatus | null>(() =>
    devMockName() ? { battery_percent: 82, charging: true, volume_percent: 40, muted: false } : null);
  const [tab, setTab] = useState<"devices" | "batteries" | "music" | "alerts" | "calendar" | "note" | "clipboard">(
    () => (devMockName() === "batteries" ? "batteries" : devMockName() === "today" ? "calendar" : devMockName() === "note" ? "note" : devMockName() === "clipboard" ? "clipboard" : "devices"));
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    const id = window.setInterval(() => setNow(new Date()), 30_000);
    return () => window.clearInterval(id);
  }, []);
  const [expanded, setExpanded] = useState(() => {
    const m = devMockName();
    return m === "open" || m === "notification" || m === "batteries" || m === "today" || m === "note" || m === "clipboard" || m === "approval" || m === "transfer";
  });
  const [revealed, setRevealed] = useState(() => {
    const m = devMockName();
    return m !== null && m !== "hidden";
  });
  const [responding, setResponding] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);

  // The island window must be transparent; only the pill paints.
  useEffect(() => {
    document.documentElement.classList.add("dp-island-window");
    return () => document.documentElement.classList.remove("dp-island-window");
  }, []);

  useEffect(() => {
    if (mock) return;
    let active = true;
    const poll = () => {
      void fetchPendingPairingRequest().then((req) => {
        if (active && req !== undefined) setPending(req);
      });
      void fetchLivePeerMetrics().then((list) => {
        if (active) setMetrics(list);
      });
      void fetchLocalSystemStatus().then((st) => {
        if (active) setLocalStatus(st);
      });
    };
    poll();
    const id = window.setInterval(poll, 1000);
    let unlisten: (() => void) | undefined;
    void subscribeTransferProgress((event) => {
      if (active) setTransfer(event);
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      active = false;
      window.clearInterval(id);
      unlisten?.();
    };
  }, [mock]);

  // Notices come from the central store (App engine writes them);
  // they auto-expire so the island never stays expanded blocking
  // tabs underneath.
  const officeState = useOfficeState();
  const storeNotice = officeState.notice && Date.now() - officeState.notice.at < 8000
    ? (officeState.notice.body ? `${officeState.notice.title}: ${officeState.notice.body}` : officeState.notice.title)
    : null;
  useEffect(() => {
    if (!storeNotice) return;
    const id = window.setTimeout(() => setNowTick((n) => n + 1), 8100);
    return () => window.clearTimeout(id);
  }, [storeNotice]);
  const [, setNowTick] = useState(0);
  useEffect(() => {
    const id = window.setInterval(() => setNowTick((n) => n + 1), 1000);
    return () => window.clearInterval(id);
  }, []);

  const baseState = mock ?? deriveIslandState({ pending, transfer, metrics, localStatus });
  const activeNotice = notice ?? storeNotice;
  const state: IslandState = activeNotice && baseState.kind !== "approval"
    ? { ...baseState, kind: "connected", pose: "idle", title: activeNotice, detail: "DriftPad Work Desk" }
    : baseState;
  // Hidden by default: a thin top-edge strip, hover reveals the
  // pill. Approval/transfer auto-reveal expanded (request shows
  // in the notch even when the app is minimised).
  const urgent = state.kind === "approval" || state.kind === "transfer" || activeNotice !== null || devMockName() === "notification";
  const open = urgent || (revealed && expanded);
  const visible = urgent || revealed;
  const mode = open ? "open" : visible ? "pill" : "hidden";
  useEffect(() => {
    void import("@tauri-apps/api/core")
      .then(({ invoke }) => invoke("island_set_mode", { mode }))
      .catch(() => {});
  }, [mode]);
  const [mockOffice] = useState<OfficeState>(() => {
    const o = loadOffice();
    if (import.meta.env.DEV && (devMockName() === "note" || devMockName() === "clipboard") && o.noteItems.length === 0) {
      return { ...o,
        noteItems: [
          { id: "mn1", title: "Packing list", body: "Packing list\nTent, stove, the good socks", pinned: true, updatedAt: Date.now() },
          { id: "mn2", title: "Ideas for the weekend", body: "Ideas for the weekend\nDriftPad demo, mascot poses", updatedAt: Date.now() },
        ],
        clipboardHistory: ["https://jones-peter.github.io/DriftPad/", "Platform 4, 17:42", "The quick brown fox jumps over the lazy dog"] };
    }
    if (import.meta.env.DEV && devMockName() === "today" && o.tasks.length === 0) {
      const t = new Date(); const iso = (mins: number) => new Date(t.getTime() + mins * 60000).toISOString();
      return { ...o,
        reminders: [
          { id: "mr1", kind: "meeting", title: "Design review", at: iso(12), repeat: "none", enabled: true },
          { id: "mr2", kind: "task", title: "Lunch with team", at: iso(0), repeat: "none", enabled: true },
        ],
        tasks: [
          { id: "mt1", title: "Plan the sprint", done: false, priority: "high" },
          { id: "mt2", title: "Water the plants", done: true, priority: "low" },
        ] };
    }
    return o;
  });
  const [newTask, setNewTask] = useState("");
  const [activeNoteId, setActiveNoteId] = useState<string | null>(null);
  const [clipQuery, setClipQuery] = useState("");
  const [copied, setCopied] = useState<string | null>(null);
  const office = devMockName() ? mockOffice : officeState;
  const setOffice = (next: OfficeState) => { if (!devMockName()) updateOffice(() => next); };
  const media = (action: string) => {
    void import("@tauri-apps/api/core").then(({ invoke }) => invoke("media_control", { action })).catch(() => {});
  };
  const [fileAccess, setFileAccess] = useState<boolean | null>(null);
  const respond = (accept: boolean) => {
    if (!pending || responding) return;
    setResponding(true);
    void respondToPairingRequest(pending.id, accept, fileAccess ?? pending.file_access_default ?? true)
      .finally(() => setResponding(false));
  };

  const openApproval = () => {
    void import("@tauri-apps/api/core")
      .then(({ invoke }) => invoke("island_open_approval"))
      .catch(() => {});
  };
  const openQuickNote = () => {
    void import("@tauri-apps/api/core")
      .then(({ invoke }) => invoke("island_open_quick_note"))
      .catch(() => {});
  };
  const openMain = (tab?: string) => {
    void import("@tauri-apps/api/core")
      .then(({ invoke }) => invoke("island_open_main", { tab: tab ?? null }))
      .catch(() => {});
  };

  if (!visible) {
    return (
      <button type="button" className="dp-island-strip" aria-label="Show Drift Island"
        onMouseEnter={() => setRevealed(true)} onFocus={() => setRevealed(true)}>
        <span />
      </button>
    );
  }

  const connectedPeers = metrics.filter((m) => m.connected);
  const dateLabel = now.toLocaleDateString(undefined, { weekday: "short", month: "short", day: "numeric" });
  const timeLabel = now.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
  const battPill = (pct?: number | null) => pct == null ? null : (
    <span className="dp-isl-battpill"><i style={{ width: `${Math.min(100, pct)}%` }} /></span>
  );
  const deviceRows = [
    { key: "local", name: "This computer", sub: state.kind === "transfer" ? `${state.title} · ${state.progress ?? 0}%` : "DriftPad · this system",
      battery: localStatus?.battery_percent, charging: localStatus?.charging, volume: localStatus?.volume_percent, muted: localStatus?.muted, local: true },
    ...connectedPeers.map((m) => ({
      key: m.peer_id_hex, name: m.display_name?.trim() || "System",
      sub: `Connected${m.rtt_ms != null ? ` · ${m.rtt_ms} ms` : ""}`,
      battery: m.battery_percent, charging: m.charging ?? undefined, volume: m.volume_percent, muted: m.muted, local: false })),
  ];
  const todayTasks = office.tasks.slice(0, 4);
  const upcoming = office.reminders.filter((r) => r.enabled !== false)
    .sort((a, b) => a.at.localeCompare(b.at)).slice(0, 2);
  const doneCount = office.tasks.filter((t) => t.done).length;
  const calYear = now.getFullYear(); const calMonth = now.getMonth();
  const firstDay = new Date(calYear, calMonth, 1).getDay();
  const calCells = Array.from({ length: 42 }, (_, i) => {
    const d = new Date(calYear, calMonth, i - firstDay + 1);
    return { day: d.getDate(), inMonth: d.getMonth() === calMonth, isToday: d.toDateString() === now.toDateString() };
  });
  const tabs = [
    { id: "music", label: "Music", icon: <MusicIcon size={19} />, act: () => setTab("music") },
    { id: "chat", label: "Chat", icon: <ChatIcon size={19} />, act: () => openMain("chat") },
    { id: "clipboard", label: "Clipboard", icon: <ClipboardIcon size={19} />, act: () => setTab("clipboard") },
    { id: "devices", label: "Devices", icon: <ComputerIcon size={19} />, act: () => setTab("devices") },
    { id: "alerts", label: "Alerts", icon: <BellIcon size={19} />, act: () => setTab("alerts") },
    { id: "calendar", label: "Today", icon: <CalendarIcon size={19} />, act: () => setTab("calendar") },
    { id: "spark", label: "Work Desk", icon: <SparklesIcon size={19} />, act: () => openMain("workdesk") },
    { id: "batteries", label: "Batteries", icon: <BatteryIcon size={19} />, act: () => setTab("batteries") },
    { id: "note", label: "Note", icon: <NoteIcon size={19} />, act: () => setTab("note") },
    { id: "timer", label: "Focus", icon: <ClockIcon size={19} />, act: () => openMain("workdesk") },
  ] as const;

  if (!open) {
    return (
      <div className="dp-island-wrap" onMouseLeave={() => { setExpanded(false); if (!urgent) setRevealed(false); }}>
        <div className={`dp-island dp-island--${state.kind}`} role="status" aria-label={`Drift Island: ${state.title}`}>
          <button type="button" className="dp-island-main" aria-expanded={false}
            onClick={() => { setNotice(null); setExpanded(true); }}
            onMouseEnter={() => setExpanded(true)}>
            <span className="dp-island-mascot"><Mascot pose={state.pose} size={30} /></span>
            <span className="dp-island-text"><span className="dp-island-title">{state.title}</span></span>
            {state.progress !== undefined && <span className="dp-island-pct">{state.progress}%</span>}
            {state.kind === "connected" && <span className="dp-island-dot" aria-hidden="true" />}
          </button>
        </div>
      </div>
    );
  }

  return (
    <div className="dp-island-wrap" onMouseLeave={() => { setExpanded(false); if (!urgent) setRevealed(false); }}>
      <div className="dp-isl-panel" role="status" aria-label={`Drift Island: ${state.title}`}>
        <div className="dp-isl-head">
          <span className="dp-isl-bolt"><BoltIcon size={15} /></span>
          <span className="dp-isl-date">{dateLabel}</span>
          <span className="dp-isl-time">{timeLabel}</span>
          <span className="dp-isl-head-mascot"><Mascot pose={state.pose} size={42} /></span>
        </div>

        {state.kind === "approval" && (
          <div className="dp-isl-row dp-isl-row--alert">
            <span className="dp-isl-thumb"><ComputerIcon size={22} /></span>
            <span className="dp-isl-rowtext">
              <strong>{state.title}</strong><small>Accept or reject right here</small>
            </span>
            <label className="dp-isl-fileaccess">
              <input type="checkbox"
                checked={fileAccess ?? pending?.file_access_default ?? true}
                onChange={(e) => setFileAccess(e.target.checked)} />
              Can access my shared files
            </label>
            <button type="button" className="dp-isl-pill ghost" disabled={responding} onClick={() => respond(false)}>Reject</button>
            <button type="button" className="dp-isl-pill" disabled={responding} onClick={() => respond(true)}>Accept</button>
            <button type="button" className="dp-isl-pill ghost" onClick={openApproval}>Details</button>
          </div>
        )}
        {activeNotice && state.kind !== "approval" && (
          <div className="dp-isl-row dp-isl-row--alert">
            <span className="dp-isl-thumb"><BellIcon size={20} /></span>
            <span className="dp-isl-rowtext"><strong>{activeNotice}</strong><small>DriftPad Work Desk</small></span>
            <button type="button" className="dp-isl-pill" onClick={() => { setNotice(null); updateOffice((st) => ({ ...st, notice: null })); openMain("chat"); }}>Open</button>
          </div>
        )}

        {tab === "devices" && (
          <div className="dp-isl-rows">
            {deviceRows.map((d) => (
              <div className="dp-isl-row" key={d.key}>
                <span className={`dp-isl-thumb${d.local ? " blue" : ""}`}><ComputerIcon size={22} /></span>
                <span className="dp-isl-rowtext">
                  <strong>{d.name} {battPill(d.battery)}
                    {d.battery != null && <em>{d.battery}%</em>}</strong>
                  <small>{d.sub}</small>
                </span>
                {d.local && (
                  <>
                    <button type="button" className="dp-isl-iconbtn" aria-label="Play or pause music" onClick={() => media("play_pause")}><PlayPauseIcon size={18} /></button>
                    <button type="button" className="dp-isl-iconbtn" aria-label="Next track" onClick={() => media("next")}><NextIcon size={18} /></button>
                  </>
                )}
                {d.volume != null && (d.local ? (
                  <input type="range" min={0} max={100} step={2} value={d.muted ? 0 : d.volume}
                    className="dp-isl-volslider" aria-label="Volume"
                    title={d.muted ? "Muted" : `Volume ${d.volume}%`}
                    onChange={(e) => {
                      const target = Number(e.target.value);
                      const currentVol = d.muted ? 0 : (d.volume ?? 0);
                      const steps = Math.round((target - currentVol) / 2);
                      for (let i = 0; i < Math.abs(steps); i += 1) {
                        media(steps > 0 ? "volume_up" : "volume_down");
                      }
                    }} />
                ) : (
                  <span className="dp-isl-vol" title={d.muted ? "Muted" : `Volume ${d.volume}%`}>
                    <i style={{ width: `${d.muted ? 0 : d.volume}%` }} />
                  </span>
                ))}
                <button type="button" className="dp-isl-iconbtn" aria-label="Open DriftPad" onClick={() => openMain("home")}><ComputerIcon size={18} /></button>
                <button type="button" className="dp-isl-iconbtn" aria-label="Notifications" onClick={() => setTab("alerts")}><BellIcon size={18} /></button>
              </div>
            ))}
            {connectedPeers.length === 0 && state.kind !== "approval" && (
              <div className="dp-isl-row">
                <span className="dp-isl-thumb"><SparklesIcon size={20} /></span>
                <span className="dp-isl-rowtext"><strong>No systems connected</strong><small>Discover systems on your network</small></span>
                <button type="button" className="dp-isl-pill" onClick={() => openMain("home")}>Connect</button>
              </div>
            )}
          </div>
        )}

        {tab === "batteries" && (
          <div className="dp-isl-rows">
            {deviceRows.map((d) => (
              <div className="dp-isl-row" key={d.key}>
                <span className="dp-isl-thumb"><ComputerIcon size={22} /></span>
                <span className="dp-isl-rowtext">
                  <strong>{d.name}</strong>
                  <small>{d.battery == null ? "Battery not reported" : d.charging ? "Charging" : "On battery"}</small>
                </span>
                {d.battery != null && (
                  <>
                    <span className="dp-isl-bigbar"><i style={{ width: `${Math.min(100, d.battery)}%` }} /></span>
                    {d.charging && <span className="dp-isl-charge"><BoltIcon size={15} /></span>}
                    <span className="dp-isl-pct">{d.battery}%</span>
                  </>
                )}
              </div>
            ))}
          </div>
        )}

        {tab === "music" && (
          <div className="dp-isl-rows">
            <div className="dp-isl-row">
              <span className="dp-isl-thumb blue"><MusicIcon size={22} /></span>
              <span className="dp-isl-rowtext"><strong>This computer</strong><small>Media keys · play, pause, next, volume</small></span>
              <button type="button" className="dp-isl-iconbtn" aria-label="Play or pause" onClick={() => media("play_pause")}><PlayPauseIcon size={20} /></button>
              <button type="button" className="dp-isl-iconbtn" aria-label="Next track" onClick={() => media("next")}><NextIcon size={20} /></button>
              <button type="button" className="dp-isl-iconbtn" aria-label="Volume up" onClick={() => media("volume_up")}><VolumeIcon size={20} /></button>
            </div>
          </div>
        )}

        {tab === "alerts" && (
          <div className="dp-isl-rows">
            <div className="dp-isl-row">
              <span className="dp-isl-thumb"><BellIcon size={20} /></span>
              <span className="dp-isl-rowtext">
                <strong>{notice ?? "No new notifications"}</strong>
                <small>Chat, tasks and health reminders appear here</small>
              </span>
              <button type="button" className="dp-isl-pill" onClick={() => openMain("workdesk")}>Open</button>
            </div>
          </div>
        )}

        {tab === "calendar" && (
          <div className="dp-isl-today">
            <div className="dp-isl-today-list">
              {upcoming.map((r) => {
                const at = new Date(r.at);
                const mins = Math.round((at.getTime() - now.getTime()) / 60000);
                return (
                  <div className="dp-isl-row" key={r.id}>
                    <span className="dp-isl-rowtime">{at.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" })}</span>
                    <span className="dp-isl-rowtext">
                      <strong>{r.title}</strong>
                      <small>{mins <= 0 ? "Now" : `In ${mins} min`}</small>
                    </span>
                    <button type="button" className="dp-isl-pill" onClick={() => openMain("workdesk")}>Open</button>
                  </div>
                );
              })}
              {todayTasks.map((t) => (
                <div className="dp-isl-row" key={t.id}>
                  <button type="button" className={`dp-isl-check${t.done ? " done" : ""}`}
                    aria-label={t.done ? `Reopen ${t.title}` : `Complete ${t.title}`}
                    onClick={() => setOffice({ ...office, tasks: office.tasks.map((x) => x.id === t.id ? { ...x, done: !x.done } : x) })}>
                    {t.done ? "✓" : ""}
                  </button>
                  <span className={`dp-isl-rowtext${t.done ? " struck" : ""}`}><strong>{t.title}</strong></span>
                </div>
              ))}
              {upcoming.length === 0 && todayTasks.length === 0 && (
                <div className="dp-isl-row"><span className="dp-isl-rowtext"><strong>Nothing scheduled</strong><small>Add a task below</small></span></div>
              )}
              <form className="dp-isl-addtask" onSubmit={(e) => {
                e.preventDefault();
                const raw = newTask.trim(); if (!raw) return;
                const match = raw.match(/^(.*?)\s+(\d{1,2}):(\d{2})$/);
                const title = match?.[1]?.trim() || raw;
                const due = match ? (() => {
                  const d = new Date();
                  d.setHours(Number(match[2]), Number(match[3]), 0, 0);
                  if (d.getTime() <= Date.now()) d.setDate(d.getDate() + 1);
                  return d;
                })() : null;
                setOffice({
                  ...office,
                  tasks: [{ id: uid(), title, done: false, due: due?.toISOString().slice(0, 10) }, ...office.tasks],
                  reminders: due ? [...office.reminders, {
                    id: uid(), kind: "task" as const, title, at: due.toISOString(),
                    repeat: "none" as const, enabled: true,
                  }] : office.reminders,
                });
                setNewTask("");
              }}>
                <input value={newTask} onChange={(e) => setNewTask(e.target.value)} placeholder="Add a task, 14:00 if you like" aria-label="Add a task" />
                <span>{doneCount}/{office.tasks.length}</span>
              </form>
            </div>
            <div className="dp-isl-cal">
              <div className="dp-isl-cal-head">
                <strong>{now.toLocaleDateString(undefined, { month: "long", year: "numeric" })}</strong>
              </div>
              <div className="dp-isl-cal-grid dp-isl-cal-dow"><span>S</span><span>M</span><span>T</span><span>W</span><span>T</span><span>F</span><span>S</span></div>
              <div className="dp-isl-cal-grid">
                {calCells.map((c, i) => (
                  <span key={i} className={`${c.inMonth ? "" : "dim"}${c.isToday ? " today" : ""}`}>{c.day}</span>
                ))}
              </div>
            </div>
          </div>
        )}

        {tab === "note" && (() => {
          const notes = office.noteItems;
          const active = notes.find((n) => n.id === activeNoteId) ?? notes[0];
          const saveNote = (body: string) => {
            if (!active) return;
            const title = body.split("\n")[0]?.trim().slice(0, 48) || "Untitled note";
            setOffice({ ...office, noteItems: notes.map((n) => n.id === active.id ? { ...n, body, title, updatedAt: Date.now() } : n) });
          };
          return (
            <div>
              <div className="dp-isl-notechips">
                {notes.slice(0, 4).map((n) => (
                  <button key={n.id} type="button" className={`dp-isl-notechip${active?.id === n.id ? " on" : ""}`}
                    onClick={() => setActiveNoteId(n.id)}>{n.title}</button>
                ))}
                <button type="button" className="dp-isl-notechip add" aria-label="New note" onClick={() => {
                  const n = { id: uid(), title: "Untitled note", body: "", updatedAt: Date.now() };
                  setOffice({ ...office, noteItems: [n, ...notes] }); setActiveNoteId(n.id);
                }}>+</button>
                <span className="dp-isl-spacer" />
                <button type="button" className="dp-isl-iconbtn" aria-label="Open quick note window" onClick={openQuickNote}><NoteIcon size={17} /></button>
                {active && (
                  <button type="button" className="dp-isl-iconbtn" aria-label="Delete note" onClick={() => {
                    setOffice({ ...office, noteItems: notes.filter((n) => n.id !== active.id) }); setActiveNoteId(null);
                  }}><TrashIcon size={17} /></button>
                )}
              </div>
              {active ? (
                <textarea className="dp-isl-noteeditor" value={active.body} aria-label="Note editor"
                  placeholder="Write a note…" onChange={(e) => saveNote(e.target.value)} />
              ) : (
                <div className="dp-isl-row"><span className="dp-isl-rowtext"><strong>No notes yet</strong><small>Tap + to start one</small></span></div>
              )}
            </div>
          );
        })()}

        {tab === "clipboard" && (
          <div className="dp-isl-rows">
            <div className="dp-isl-search">
              <input value={clipQuery} onChange={(e) => setClipQuery(e.target.value)}
                placeholder="Search what you copied" aria-label="Search clipboard history" />
              <button type="button" className="dp-isl-pill ghost" onClick={() => {
                void navigator.clipboard?.readText().then((text) => {
                  if (text) setOffice({ ...office, clipboardHistory: [text, ...office.clipboardHistory.filter((c) => c !== text)].slice(0, 20) });
                }).catch(() => {});
              }}>Capture</button>
            </div>
            {office.clipboardHistory.filter((c) => c.toLowerCase().includes(clipQuery.toLowerCase())).slice(0, 4).map((c) => (
              <button key={c} type="button" className="dp-isl-cliprow" title="Copy again"
                onClick={() => { void navigator.clipboard?.writeText(c).catch(() => {}); setCopied(c); }}>
                <span>{c}</span>{copied === c && <em>Copied</em>}
              </button>
            ))}
            {office.clipboardHistory.length === 0 && (
              <div className="dp-isl-row"><span className="dp-isl-rowtext"><strong>Nothing copied yet</strong><small>Capture adds your current clipboard here</small></span></div>
            )}
          </div>
        )}

        <div className="dp-isl-tabs" role="tablist" aria-label="Drift Island">
          {tabs.map((t) => {
            const active = tab === t.id;
            return (
              <button key={t.id} type="button" role="tab" aria-selected={active}
                className={`dp-isl-tab${active ? " active" : ""}`} title={t.label} aria-label={t.label}
                onClick={t.act}>
                {t.icon}{active && <span>{t.label}</span>}
              </button>
            );
          })}
        </div>
      </div>
    </div>
  );
}
