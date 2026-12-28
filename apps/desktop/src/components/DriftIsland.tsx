import { useEffect, useState } from "react";
import {
  fetchLivePeerMetrics,
  fetchLocalSystemStatus,
  fetchPendingPairingRequest,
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
      detail: "Tap Open to review the request",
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

  const state = mock ?? deriveIslandState({ pending, transfer, metrics, localStatus });
  // Approval and transfer expand on their own; the rest is a pill
  // until clicked.
  const open =
    expanded || state.kind === "approval" || state.kind === "transfer";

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

  return (
    <div className="dp-island-wrap">
      <div
        className={`dp-island dp-island--${state.kind}${open ? " dp-island--open" : ""}`}
        role="status"
        aria-label={`Drift Island: ${state.title}`}
      >
        <button
          type="button"
          className="dp-island-main"
          aria-expanded={open}
          onClick={() => setExpanded((v) => !v)}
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
          <button type="button" className="dp-island-action" onClick={openApproval}>
            Open request
          </button>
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
