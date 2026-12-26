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

  for (const metric of input.metrics) {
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
    if (inbound) controlledBy.push(peer);
    else controlling.push(peer);
  }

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
