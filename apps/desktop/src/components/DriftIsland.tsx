import { useEffect, useState } from "react";
import {
  fetchLivePeerMetrics,
  fetchLocalSystemStatus,
  fetchPendingPairingRequest,
  fetchUiSnapshot,
  peekOfficeEvents,
  respondToPairingRequest,
  subscribeTransferProgress,
  type LivePeerMetric,
  type SystemStatus,
  type PendingPairingRequest,
  type TransferProgressEvent,
} from "../daemonClient";
import { Mascot, type MascotPose } from "./ui/Mascot";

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
  if (t && t.total_bytes > 0 && t.bytes_done < t.total_bytes) {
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

function devMockState(): IslandState | null {
  if (!import.meta.env.DEV || typeof window === "undefined") return null;
  const mock = new URLSearchParams(window.location.search).get("islandMock");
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
  if (mock === "connected") {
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
  const [metrics, setMetrics] = useState<LivePeerMetric[]>([]);
  const [localStatus, setLocalStatus] = useState<SystemStatus | null>(null);
  const [expanded, setExpanded] = useState(false);
  const [revealed, setRevealed] = useState(false);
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

  // Office chat + health notifications in the notch (DND quiet).
  useEffect(() => {
    if (mock) return;
    let active = true;
    let seen = new Set<string>();
    let first = true;
    let dnd = false;
    let water = 60;
    let stand = 45;
    const loadSettings = () => void fetchUiSnapshot().then((snap) => {
      dnd = snap.config.settings.dnd_enabled ?? false;
      water = snap.config.settings.health_water_minutes ?? 60;
      stand = snap.config.settings.health_stand_minutes ?? 45;
    }).catch(() => {});
    loadSettings();
    const settingsId = window.setInterval(loadSettings, 60_000);
    const poll = async () => {
      const events = await peekOfficeEvents();
      if (!active) return;
      const keys = events.map(([peer, json]) => `${peer}:${json}`);
      if (!first && !dnd) {
        for (const [peer, json] of events) {
          if (seen.has(`${peer}:${json}`)) continue;
          try {
            const ev = JSON.parse(json) as Record<string, unknown>;
            if (ev.type === "chat") setNotice(`${String(ev.fromName ?? "System")}: ${String(ev.text ?? "")}`);
            else if (ev.type === "shared-task") setNotice("Shared task updated");
            else if (ev.type === "poll") setNotice(`Poll: ${String(ev.question ?? "")}`);
            else if (ev.type === "board") setNotice("Team board updated");
          } catch { /* ignore */ }
        }
      }
      seen = new Set(keys);
      first = false;
    };
    const id = window.setInterval(() => void poll(), 2000);
    void poll();
    const healthTimers: number[] = [];
    const arm = (getMinutes: () => number, msg: string) => {
      const tick = () => {
        const m = getMinutes();
        if (m > 0 && !dnd) setNotice(msg);
        healthTimers.push(window.setTimeout(tick, Math.max(1, m) * 60_000));
      };
      healthTimers.push(window.setTimeout(tick, Math.max(1, getMinutes()) * 60_000));
    };
    arm(() => water, "💧 Water time — mascot says drink up");
    arm(() => stand, "🚶 Stand and stretch a little");
    return () => {
      active = false;
      window.clearInterval(id);
      window.clearInterval(settingsId);
      healthTimers.forEach((t) => window.clearTimeout(t));
    };
  }, [mock]);

  const baseState = mock ?? deriveIslandState({ pending, transfer, metrics, localStatus });
  const state: IslandState = notice && baseState.kind !== "approval"
    ? { ...baseState, kind: "connected", pose: "idle", title: notice, detail: "DriftPad Office" }
    : baseState;
  // Hidden by default: a thin top-edge strip, hover reveals the
  // pill. Approval/transfer auto-reveal expanded (request shows
  // in the notch even when the app is minimised).
  const urgent = state.kind === "approval" || state.kind === "transfer" || notice !== null;
  const open = urgent || (revealed && expanded);
  const visible = urgent || revealed;
  const mode = open ? "open" : visible ? "pill" : "hidden";
  useEffect(() => {
    void import("@tauri-apps/api/core")
      .then(({ invoke }) => invoke("island_set_mode", { mode }))
      .catch(() => {});
  }, [mode]);
  const respond = (accept: boolean) => {
    if (!pending || responding) return;
    setResponding(true);
    void respondToPairingRequest(pending.id, accept, pending.file_access_default ?? true)
      .finally(() => setResponding(false));
  };

  const openApproval = () => {
    void import("@tauri-apps/api/core")
      .then(({ invoke }) => invoke("island_open_approval"))
      .catch(() => {});
  };
  const openMain = () => {
    void import("@tauri-apps/api/core")
      .then(({ invoke }) => invoke("island_open_main"))
      .catch(() => {});
  };

  if (!visible) {
    return (
      <button
        type="button"
        className="dp-island-strip"
        aria-label="Show Drift Island"
        onMouseEnter={() => setRevealed(true)}
        onFocus={() => setRevealed(true)}
      >
        <span />
      </button>
    );
  }
  return (
    <div
      className="dp-island-wrap"
      onMouseLeave={() => { setExpanded(false); if (!urgent) setRevealed(false); }}
    >
      <div
        className={`dp-island dp-island--${state.kind}${open ? " dp-island--open" : ""}`}
        role="status"
        aria-label={`Drift Island: ${state.title}`}
      >
        <button
          type="button"
          className="dp-island-main"
          aria-expanded={open}
          onClick={() => { setNotice(null); setExpanded((v) => !v); }}
          onMouseEnter={() => setExpanded(true)}
          onMouseLeave={() => setExpanded(false)}
        >
          <span className="dp-island-mascot"><Mascot pose={state.pose} size={open ? 44 : 30} /></span>
          <span className="dp-island-text">
            <span className="dp-island-title">{state.title}</span>
            {open && <span className="dp-island-detail">{state.detail}</span>}
          </span>
          {state.kind === "transfer" && (
            <span className="dp-island-eq" aria-hidden="true"><i /><i /><i /><i /></span>
          )}
          {state.progress !== undefined && (
            <span className="dp-island-pct">{state.progress}%</span>
          )}
          {!open && state.kind === "connected" && <span className="dp-island-dot" aria-hidden="true" />}
        </button>
        {open && state.progress !== undefined && (
          <div
            className="dp-island-bar"
            role="progressbar"
            aria-valuenow={state.progress}
            aria-valuemin={0}
            aria-valuemax={100}
          >
            <span style={{ width: `${state.progress}%` }} />
          </div>
        )}
        {open && state.chips.length > 0 && (
          <div className="dp-island-chips">
            {state.chips.slice(0, 4).map((c) => <span key={c}>{c}</span>)}
          </div>
        )}
        {open && state.kind === "approval" && (
          <div className="dp-island-actions">
            <button type="button" className="dp-island-action ghost" disabled={responding} onClick={() => respond(false)}>
              Reject
            </button>
            <button type="button" className="dp-island-action" disabled={responding} onClick={() => respond(true)}>
              Accept
            </button>
            <button type="button" className="dp-island-action ghost" onClick={openApproval}>
              Details
            </button>
          </div>
        )}
        {open && state.kind !== "approval" && (
          <button type="button" className="dp-island-action ghost" onClick={openMain}>
            Open DriftPad
          </button>
        )}
      </div>
    </div>
  );
}
