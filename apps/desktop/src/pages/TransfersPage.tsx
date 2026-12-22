import { useCallback, useEffect, useState } from "react";
import { ActionButton } from "../components/ui/ActionButton";
import { GroupedIconBadge, GroupedRow, GroupedSection } from "../components/ui/GroupedSection";
import { ComputerIcon, FolderIcon, TransferIcon, UploadIcon } from "../components/ui/Icons";
import { StatusBadge } from "../components/ui/StatusBadge";
import type { ToastKind } from "../components/ui/ToastStack";
import {
  openDownloadsFolder,
  pickFilesForTransfer,
  subscribeWindowFileDrop,
  type LivePeerMetric,
  type TrustedPeer,
} from "../daemonClient";
import { t } from "../i18n";

export interface QueuedTransfer {
  id: string;
  name: string;
  sizeBytes: number;
  target: string;
  progress: number;
  status: "queued" | "paused" | "verified" | "failed";
}

interface TransfersPageProps {
  peers: TrustedPeer[];
  liveMetrics: LivePeerMetric[];
  transfers: QueuedTransfer[];
  transfersPaused: boolean;
  onSendPaths: (peerIdHex: string, paths: string[]) => Promise<string>;
  onTogglePauseAll: () => Promise<void>;
  onToggleTransferPause: (id: string) => void;
  onGoHome: () => void;
  onToast: (kind: ToastKind, title: string, message?: string) => void;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function TransfersPage({
  peers,
  liveMetrics,
  transfers,
  transfersPaused,
  onSendPaths,
  onTogglePauseAll,
  onToggleTransferPause,
  onGoHome,
  onToast,
}: TransfersPageProps) {
  const connectedPeers = peers
    .filter((p) => !p.revoked)
    .map((p) => ({
      peer: p,
      metric: liveMetrics.find((m) => m.peer_id_hex === p.peer_id_hex && m.connected),
    }))
    .filter((entry): entry is { peer: TrustedPeer; metric: LivePeerMetric } =>
      Boolean(entry.metric),
    );

  const [selectedPeerHex, setSelectedPeerHex] = useState<string>("");
  const [sendPathInput, setSendPathInput] = useState("");
  const [isDragOver, setIsDragOver] = useState(false);

  const effectivePeer =
    connectedPeers.find((c) => c.peer.peer_id_hex === selectedPeerHex) ?? connectedPeers[0];
  const effectivePeerHex = effectivePeer?.peer.peer_id_hex;

  const queuePaths = useCallback(
    async (paths: string[]) => {
      const cleaned = paths.map((p) => p.trim()).filter(Boolean);
      if (cleaned.length === 0) return;
      if (!effectivePeerHex) {
        onToast(
          "warn",
          "No connected computer",
          "Connect a computer on the Home tab first before sending files.",
        );
        return;
      }
      try {
        const msg = await onSendPaths(effectivePeerHex, cleaned);
        onToast("ok", "Transfer queued", msg);
      } catch (err) {
        onToast(
          "error",
          "Transfer failed",
          err instanceof Error ? err.message : "Could not queue file transfer.",
        );
      }
    },
    [effectivePeerHex, onSendPaths, onToast],
  );

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void subscribeWindowFileDrop(
      (paths) => {
        void queuePaths(paths);
      },
      (hovering) => setIsDragOver(hovering),
    ).then((fn) => {
      unlisten = fn;
    });
    return () => {
      if (unlisten) unlisten();
    };
  }, [queuePaths]);

  const handleBrowseFiles = async () => {
    try {
      const selected = await pickFilesForTransfer();
      if (selected.length > 0) {
        await queuePaths(selected);
      }
    } catch (err) {
      onToast(
        "error",
        "File picker unavailable",
        err instanceof Error ? err.message : "Could not open file picker.",
      );
    }
  };

  return (
    <main className="dp-page">
      <div className="dp-page-header-row">
        <div>
          <h2 className="dp-page-heading" style={{ marginBottom: "0.15rem" }}>
            {t("transfers.title")}
          </h2>
          <p className="dp-row-desc">
            Direct LAN QUIC file transfer with BLAKE3 integrity verification and automatic resume.
          </p>
        </div>
        <div className="dp-row-right">
          <ActionButton size="sm" onClick={() => void openDownloadsFolder()}>
            <FolderIcon size={14} />
            <span>Open Downloads</span>
          </ActionButton>
          {transfers.length > 0 && (
            <ActionButton size="sm" onClick={() => void onTogglePauseAll()}>
              {transfersPaused ? "Resume all" : "Pause all"}
            </ActionButton>
          )}
        </div>
      </div>

      <GroupedSection title="Destination computer">
        {connectedPeers.length === 0 ? (
          <GroupedRow
            icon={
              <GroupedIconBadge tone="slate">
                <ComputerIcon size={15} />
              </GroupedIconBadge>
            }
            title="No connected computers"
            description="Connect a remote computer on the Home tab to send files over QUIC."
            trailing={
              <ActionButton variant="primary" size="sm" onClick={onGoHome}>
                Go to Home
              </ActionButton>
            }
          />
        ) : (
          <div className="dp-target-grid">
            {connectedPeers.map(({ peer, metric }) => {
              const selected = effectivePeer?.peer.peer_id_hex === peer.peer_id_hex;
              return (
                <button
                  key={peer.peer_id_hex}
                  type="button"
                  className={`dp-target-pill ${selected ? "dp-target-pill--active" : ""}`}
                  onClick={() => setSelectedPeerHex(peer.peer_id_hex)}
                >
                  <span className="dp-screen-num dp-screen-num--active">
                    {metric.screen_number}
                  </span>
                  <div className="dp-row-text">
                    <strong>{peer.display_name}</strong>
                    <span className="dp-row-desc">Connected · {metric.rtt_ms} ms</span>
                  </div>
                </button>
              );
            })}
          </div>
        )}
      </GroupedSection>

      <GroupedSection title="Send files">
        <div className={`dp-dropzone ${isDragOver ? "dp-dropzone--active" : ""}`}>
          <div className="dp-dropzone-icon">
            <UploadIcon size={22} />
          </div>
          <div className="dp-dropzone-copy">
            <strong>
              {isDragOver
                ? "Drop files to start transfer"
                : effectivePeer
                  ? `Drop files here to send to ${effectivePeer.peer.display_name}`
                  : "Drop files here or choose files from your computer"}
            </strong>
            <p className="dp-row-desc">
              Files are streamed over encrypted QUIC and saved safely to the remote Downloads folder.
            </p>
          </div>
          <ActionButton
            variant="primary"
            disabled={!effectivePeer}
            onClick={() => void handleBrowseFiles()}
          >
            Choose files...
          </ActionButton>
        </div>

        <div className="dp-row">
          <div className="dp-field-row" style={{ width: "100%" }}>
            <input
              type="text"
              className="dp-input dp-mono"
              placeholder="Or paste a local file or folder path..."
              value={sendPathInput}
              onChange={(e) => setSendPathInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && sendPathInput.trim()) {
                  void queuePaths([sendPathInput]);
                  setSendPathInput("");
                }
              }}
            />
            <ActionButton
              disabled={!effectivePeer || !sendPathInput.trim()}
              onClick={() => {
                void queuePaths([sendPathInput]);
                setSendPathInput("");
              }}
            >
              Send path
            </ActionButton>
          </div>
        </div>
      </GroupedSection>

      <GroupedSection
        title="Transfer activity"
        meta={`${transfers.length} item${transfers.length === 1 ? "" : "s"}`}
      >
        {transfers.length === 0 ? (
          <div className="dp-empty-state">{t("transfers.empty")}</div>
        ) : (
          transfers.map((tr) => (
            <GroupedRow
              key={tr.id}
              icon={
                <GroupedIconBadge tone={tr.status === "verified" ? "green" : "blue"}>
                  <TransferIcon size={15} />
                </GroupedIconBadge>
              }
              title={tr.name}
              description={
                <span>
                  {tr.target} · <span className="dp-mono">{formatBytes(tr.sizeBytes)}</span>
                </span>
              }
              trailing={
                <>
                  <div className="dp-progress-track" aria-label={`${tr.progress}%`}>
                    <div
                      className="dp-progress-fill"
                      style={{ width: `${Math.min(100, Math.max(0, tr.progress))}%` }}
                    />
                  </div>
                  <StatusBadge
                    tone={
                      tr.status === "verified"
                        ? "ok"
                        : tr.status === "paused" || tr.status === "failed"
                          ? "warn"
                          : "neutral"
                    }
                  >
                    {tr.status === "verified"
                      ? "Verified"
                      : tr.status === "failed"
                        ? "Failed"
                        : `${tr.progress}%`}
                  </StatusBadge>
                  {tr.status !== "verified" && tr.status !== "failed" && (
                    <ActionButton size="sm" onClick={() => onToggleTransferPause(tr.id)}>
                      {tr.status === "paused" ? "Resume" : "Pause"}
                    </ActionButton>
                  )}
                </>
              }
            />
          ))
        )}
      </GroupedSection>
    </main>
  );
}
