import {
  peerIdHexToConnectionNumber,
  type DiscoveredLanPeer,
  type LivePeerMetric,
  type TrustedPeer,
} from "./daemonClient";

/**
 * Who is controlling whom, derived from the data the UI already polls.
 * `list_live_peer_metrics` carries every live session with a
 * `direction`: outbound clients this machine controls (multi-client:
 * possibly several) and the single inbound controller while this
 * machine is controlled. The persisted config role is only a fallback
 * for metrics without a direction.
 */

export interface SessionPeer {
  peerIdHex: string;
  name: string;
  rttMs: number;
  screenNumber: number;
  /** False while the link is reconnecting. */
  connected: boolean;
}

export interface SessionRole {
  kind: "idle" | "controlling" | "controlled" | "both";
  /** Computers this machine controls (we dialled them; we are the server). */
  controlling: SessionPeer[];
  /** Computers controlling this machine (they dialled us; we are the client). */
  controlledBy: SessionPeer[];
}

const INBOUND_WORDS = new Set(["inbound", "incoming", "client", "controlled", "hosted"]);
const OUTBOUND_WORDS = new Set(["outbound", "outgoing", "server", "controlling", "host"]);

function metricIsInbound(metric: LivePeerMetric, configRole: string): boolean {
  const word = (metric.direction ?? metric.role ?? "").trim().toLowerCase();
  if (INBOUND_WORDS.has(word)) return true;
  if (OUTBOUND_WORDS.has(word)) return false;
  // No direction reported: fall back to the persisted role. Outbound
  // connect promotes us to "server"; a future inbound promotion to
  // "client" therefore means the live peer is our controller.
  return configRole === "client";
}

export function deriveSessionRole(input: {
  configRole: string;
  peers: TrustedPeer[];
  metrics: LivePeerMetric[];
  discovered?: DiscoveredLanPeer[];
}): SessionRole {
  const controlling: SessionPeer[] = [];
  const controlledBy: SessionPeer[] = [];
  // One row per peer per direction: duplicate metrics for the same
  // session (poll overlap, reconnect flap) must not render duplicate
  // connected-list rows or inflate the client count towards the cap.
  const seen = new Map<string, SessionPeer>();

  for (const metric of input.metrics) {
    // Work Desk chat channel is not a control session.
    if ((metric.direction ?? "").trim().toLowerCase() === "office") continue;
    const inbound = metricIsInbound(metric, input.configRole);
    const trusted = input.peers.find((p) => p.peer_id_hex === metric.peer_id_hex);
    const digits = peerIdHexToConnectionNumber(metric.peer_id_hex).replace(/\D/g, "");
    const nearby = digits
      ? input.discovered?.find((d) => d.connection_digits === digits)
      : undefined;
    const name =
      metric.display_name ??
      trusted?.display_name ??
      nearby?.display_name ??
      (inbound ? "Another computer" : `Screen ${metric.screen_number}`);
    const peer: SessionPeer = {
      peerIdHex: metric.peer_id_hex,
      name,
      rttMs: metric.rtt_ms,
      screenNumber: metric.screen_number,
      connected: metric.connected,
    };
    const key = `${inbound ? "in" : "out"}:${peer.peerIdHex}`;
    const existing = seen.get(key);
    if (existing) {
      // A connected report wins over a stale reconnecting duplicate.
      if (peer.connected && !existing.connected) Object.assign(existing, peer);
      continue;
    }
    seen.set(key, peer);
    if (inbound) controlledBy.push(peer);
    else controlling.push(peer);
  }

  // Stable order across polls so connected-list rows do not jump:
  // controlled systems by screen number, then name.
  controlling.sort(
    (a, b) => a.screenNumber - b.screenNumber || a.name.localeCompare(b.name),
  );
  controlledBy.sort((a, b) => a.name.localeCompare(b.name));

  const kind =
    controlling.length > 0 && controlledBy.length > 0
      ? "both"
      : controlledBy.length > 0
        ? "controlled"
        : controlling.length > 0
          ? "controlling"
          : "idle";
  return { kind, controlling, controlledBy };
}
