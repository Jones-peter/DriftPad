import { useEffect, useState } from "react";
import {
  fetchLocalSystemStatus,
  type LivePeerMetric,
  type SystemStatus,
} from "../daemonClient";

/**
 * Battery + volume card: this computer plus every connected
 * system that reports its status. Values are only ever what the
 * system itself reported — a missing value renders as
 * "Unavailable" (no battery, old peer, unreadable volume),
 * never a guessed number.
 */

export function formatBattery(status: {
  battery_percent?: number | null;
  charging?: boolean | null;
}): string {
  if (status.battery_percent === null || status.battery_percent === undefined) {
    return "Unavailable";
  }
  return `${status.battery_percent}%${status.charging ? " · Charging" : ""}`;
}

export function formatVolume(status: {
  volume_percent?: number | null;
  muted?: boolean | null;
}): string {
  if (status.muted) return "Muted";
  if (status.volume_percent === null || status.volume_percent === undefined) {
    return "Unavailable";
  }
  return `${status.volume_percent}%`;
}

function StatusRow({
  name,
  status,
}: {
  name: string;
  status: SystemStatus | LivePeerMetric;
}) {
  const battery = status.battery_percent ?? null;
  return (
    <li className="dp-status-row">
      <span className="dp-status-name">{name}</span>
      <span className="dp-status-cell">
        <span className="dp-status-label">Battery</span>
        <span className="dp-status-value">{formatBattery(status)}</span>
        {battery !== null && (
          <span className="dp-status-bar" aria-hidden="true">
            <span style={{ width: `${battery}%` }} />
          </span>
        )}
      </span>
      <span className="dp-status-cell">
        <span className="dp-status-label">Volume</span>
        <span className="dp-status-value">{formatVolume(status)}</span>
      </span>
    </li>
  );
}

export function SystemStatusCard({
  localName,
  metrics,
}: {
  localName: string;
  metrics: LivePeerMetric[];
}) {
  const [local, setLocal] = useState<SystemStatus | null>(null);
  useEffect(() => {
    let active = true;
    const poll = () => {
      void fetchLocalSystemStatus().then((status) => {
        if (active) setLocal(status);
      });
    };
    poll();
    const id = window.setInterval(poll, 30_000);
    return () => {
      active = false;
      window.clearInterval(id);
    };
  }, []);

  const connected = metrics.filter((m) => m.connected);
  return (
    <section className="dp-status-card" aria-label="Battery and volume">
      <h3 className="dp-status-title">Battery &amp; volume</h3>
      <ul className="dp-status-list">
        <StatusRow
          name={`${localName} (this computer)`}
          status={
            local ?? {
              battery_percent: null,
              charging: null,
              volume_percent: null,
              muted: null,
            }
          }
        />
        {connected.map((metric) => (
          <StatusRow
            key={metric.peer_id_hex}
            name={metric.display_name?.trim() || "Connected system"}
            status={metric}
          />
        ))}
      </ul>
      {connected.length === 0 && (
        <p className="dp-status-note">
          Connected systems report their battery and volume here.
        </p>
      )}
    </section>
  );
}
