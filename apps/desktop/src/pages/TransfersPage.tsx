import { useCallback, useEffect, useState } from "react";
import { ActionButton } from "../components/ui/ActionButton";
import { GroupedIconBadge, GroupedRow, GroupedSection } from "../components/ui/GroupedSection";
import { ComputerIcon, FolderIcon, TransferIcon } from "../components/ui/Icons";
import { DeviceIllustration, TransferIllustration } from "../components/ui/Illustrations";
import { StatusBadge } from "../components/ui/StatusBadge";
import type { ToastKind } from "../components/ui/ToastStack";
import {
  downloadSharedItem,
  fetchShareState,
  openDownloadsFolder,
  pickFilesForTransfer,
  pickFolderForShare,
  sharePaths,
  subscribeSharesChanged,
  subscribeWindowFileDrop,
  unshareItem,
  type LivePeerMetric,
  type ShareState,
  type TrustedPeer,
} from "../daemonClient";
import { t } from "../i18n";
import type { SessionRole } from "../sessionRole";

export interface QueuedTransfer {
  id: string;
  name: string;
  sizeBytes: number;
  target: string;
  progress: number;
  status: "queued" | "paused" | "verified" | "failed";
}

interface TransfersPageProps {
  /** Controlling/controlled state, shown in the page header. */
  session: SessionRole;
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

/**
 * Dev-only network-sharing preview (?transfersMock=1) so the grouped
 * share UI can be screenshotted without a second machine.
 */
function devShareMock(): ShareState | null {
  if (!import.meta.env.DEV || typeof window === "undefined") return null;
  if (new URLSearchParams(window.location.search).get("transfersMock") !== "1") return null;
  return {
    local_name: "This computer",
    connected_systems: 1,
    mine: [
      { id: "mock-share-1", name: "release-builds", size_bytes: 184_000_000, is_dir: true, file_count: 12 },
      { id: "mock-share-2", name: "brand-kit.fig", size_bytes: 9_400_000, is_dir: false, file_count: 1 },
    ],
    groups: [
      {
        owner_peer_id_hex: "a1b2c3d4e5f60718293a4b5c6d7e8f90",
        owner_name: "Home PC",
        via_relay: false,
        items: [
          { id: "mock-remote-1", name: "photos-2026", size_bytes: 2_300_000_000, is_dir: true, file_count: 348 },
          { id: "mock-remote-2", name: "notes.md", size_bytes: 18_000, is_dir: false, file_count: 1 },
        ],
      },
    ],
  };
}

export function TransfersPage({
  session,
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
  // Network file sharing: share into the network, download on demand.
  const [shareState, setShareState] = useState<ShareState | null>(() => devShareMock());
  const [sharePathInput, setSharePathInput] = useState("");
  const [sharingBusy, setSharingBusy] = useState(false);
  const [downloadingIds, setDownloadingIds] = useState<ReadonlySet<string>>(new Set());

  const refreshShares = useCallback(async () => {
    if (devShareMock()) return;
    try {
      setShareState(await fetchShareState());
    } catch {
      // Keep the last known share state; the next poll/event retries.
    }
  }, []);

  useEffect(() => {
    void refreshShares();
    const pollId = window.setInterval(() => void refreshShares(), 2000);
    let unlisten: (() => void) | undefined;
    void subscribeSharesChanged(() => void refreshShares()).then((fn) => {
      unlisten = fn;
    });
    return () => {
      window.clearInterval(pollId);
      if (unlisten) unlisten();
    };
  }, [refreshShares]);

  const shareIntoNetwork = useCallback(
    async (paths: string[]) => {
      const cleaned = paths.map((path) => path.trim()).filter(Boolean);
      if (cleaned.length === 0) return;
      setSharingBusy(true);
      try {
        const msg = await sharePaths(cleaned);
        onToast("ok", "Shared into the network", msg);
        await refreshShares();
      } catch (err) {
        onToast(
          "error",
          "Sharing failed",
          err instanceof Error ? err.message : "Could not share that item.",
        );
      } finally {
        setSharingBusy(false);
      }
    },
    [onToast, refreshShares],
  );

  const handleShareFiles = async () => {
    try {
      const selected = await pickFilesForTransfer();
      if (selected.length > 0) await shareIntoNetwork(selected);
    } catch (err) {
      onToast(
        "error",
        "File picker unavailable",
        err instanceof Error ? err.message : "Could not open file picker.",
      );
    }
  };

  const handleShareFolder = async () => {
    try {
      const selected = await pickFolderForShare();
      if (selected) await shareIntoNetwork([selected]);
    } catch (err) {
      onToast(
        "error",
        "Folder picker unavailable",
        err instanceof Error ? err.message : "Could not open folder picker.",
      );
    }
  };

  const handleUnshare = async (itemId: string, name: string) => {
    try {
      await unshareItem(itemId);
      onToast("info", "Unshared", `${name} is no longer shared into the network.`);
      await refreshShares();
    } catch (err) {
      onToast(
        "error",
        "Unshare failed",
        err instanceof Error ? err.message : "Could not unshare that item.",
      );
    }
  };

  const handleDownload = async (ownerPeerIdHex: string, itemId: string, name: string) => {
    const key = `${ownerPeerIdHex}:${itemId}`;
    setDownloadingIds((prev) => new Set(prev).add(key));
    try {
      const msg = await downloadSharedItem(ownerPeerIdHex, itemId);
      onToast("ok", "Download complete", msg);
    } catch (err) {
      onToast(
        "error",
        `Download failed: ${name}`,
        err instanceof Error ? err.message : "Could not download that item.",
      );
    } finally {
      setDownloadingIds((prev) => {
        const next = new Set(prev);
        next.delete(key);
        return next;
      });
      void refreshShares();
    }
  };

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
          <h2 className="dp-page-heading">{t("transfers.title")}</h2>
          <p className="dp-page-subtitle">{t("transfers.subtitle")}</p>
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

      {session.controlledBy.length > 0 ? (
        <section className="dp-session-banner dp-session-banner--controlled" role="status">
          <span className="dp-session-banner-avatar" aria-hidden="true">
            <DeviceIllustration tone={1} size={58} />
            <span className="dp-radar-dot dp-radar-dot--connected" />
          </span>
          <span className="dp-session-banner-text">
            <strong>
              {t("transfers.connectedTo")}{" "}
              {session.controlledBy.map((peer) => peer.name).join(", ")}
            </strong>
            <span>{t("transfers.controlledHint")}</span>
          </span>
        </section>
      ) : session.controlling.length > 0 ? (
        <section className="dp-session-banner dp-session-banner--controlling" role="status">
          <span className="dp-session-banner-avatar" aria-hidden="true">
            <DeviceIllustration tone={0} size={58} />
            <span className="dp-radar-dot dp-radar-dot--connected" />
          </span>
          <span className="dp-session-banner-text">
            <strong>
              {t("home.controlling")} {session.controlling.map((peer) => peer.name).join(", ")}
            </strong>
            <span>{t("transfers.controllingHint")}</span>
          </span>
        </section>
      ) : null}

      <GroupedSection
        title="Shared by me"
        meta={
          shareState
            ? shareState.connected_systems > 0
              ? `Visible to ${shareState.connected_systems} connected system${shareState.connected_systems === 1 ? "" : "s"}`
              : "Connect a system to share with it"
            : undefined
        }
        footer="Shared items appear under this system's name on every connected system. Anyone connected can download them; unshare anytime."
      >
        <div className="dp-row">
          <div className="dp-field-row" style={{ width: "100%" }}>
            <ActionButton
              variant="primary"
              disabled={sharingBusy}
              onClick={() => void handleShareFiles()}
            >
              Share files...
            </ActionButton>
            <ActionButton disabled={sharingBusy} onClick={() => void handleShareFolder()}>
              <FolderIcon size={14} />
              <span>Share folder...</span>
            </ActionButton>
            <input
              type="text"
              className="dp-input dp-mono"
              placeholder="Or paste a file or folder path to share"
              value={sharePathInput}
              onChange={(e) => setSharePathInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && sharePathInput.trim()) {
                  void shareIntoNetwork([sharePathInput]);
                  setSharePathInput("");
                }
              }}
            />
            <ActionButton
              disabled={sharingBusy || !sharePathInput.trim()}
              onClick={() => {
                void shareIntoNetwork([sharePathInput]);
                setSharePathInput("");
              }}
            >
              Share path
            </ActionButton>
          </div>
        </div>
        {!shareState || shareState.mine.length === 0 ? (
          <div className="dp-empty-state">
            Nothing shared yet. Share a file or folder and connected systems can download it
            from here.
          </div>
        ) : (
          shareState.mine.map((item) => (
            <GroupedRow
              key={item.id}
              icon={
                <GroupedIconBadge tone="teal">
                  {item.is_dir ? <FolderIcon size={15} /> : <TransferIcon size={15} />}
                </GroupedIconBadge>
              }
              title={item.name}
              description={
                <span>
                  {item.is_dir
                    ? `Folder · ${item.file_count} file${item.file_count === 1 ? "" : "s"} · `
                    : "File · "}
                  <span className="dp-mono">{formatBytes(item.size_bytes)}</span>
                </span>
              }
              trailing={
                <ActionButton size="sm" onClick={() => void handleUnshare(item.id, item.name)}>
                  Unshare
                </ActionButton>
              }
            />
          ))
        )}
      </GroupedSection>

      {shareState?.groups.map((group) => (
        <GroupedSection
          key={group.owner_peer_id_hex}
          title={group.owner_name}
          meta={group.via_relay ? "Connected via server" : "Connected"}
        >
          {group.items.length === 0 ? (
            <div className="dp-empty-state">No shared items from {group.owner_name}.</div>
          ) : (
            group.items.map((item) => {
              const downloadKey = `${group.owner_peer_id_hex}:${item.id}`;
              const progress = transfers.find(
                (tr) => tr.id === `share-dl-${group.owner_peer_id_hex}-${item.id}`,
              );
              const downloading = downloadingIds.has(downloadKey);
              return (
                <GroupedRow
                  key={item.id}
                  icon={
                    <GroupedIconBadge tone="blue">
                      {item.is_dir ? <FolderIcon size={15} /> : <TransferIcon size={15} />}
                    </GroupedIconBadge>
                  }
                  title={item.name}
                  description={
                    <span>
                      {item.is_dir
                        ? `Folder · ${item.file_count} file${item.file_count === 1 ? "" : "s"} · `
                        : "File · "}
                      <span className="dp-mono">{formatBytes(item.size_bytes)}</span>
                    </span>
                  }
                  trailing={
                    <>
                      {progress && progress.status !== "verified" && (
                        <>
                          <div className="dp-progress-track" aria-label={`${progress.progress}%`}>
                            <div
                              className="dp-progress-fill"
                              style={{
                                width: `${Math.min(100, Math.max(0, progress.progress))}%`,
                              }}
                            />
                          </div>
                          <StatusBadge tone={progress.status === "failed" ? "warn" : "neutral"}>
                            {progress.status === "failed" ? "Failed" : `${progress.progress}%`}
                          </StatusBadge>
                        </>
                      )}
                      {progress?.status === "verified" && !downloading && (
                        <StatusBadge tone="ok">Downloaded</StatusBadge>
                      )}
                      <ActionButton
                        variant="primary"
                        size="sm"
                        disabled={downloading}
                        onClick={() =>
                          void handleDownload(group.owner_peer_id_hex, item.id, item.name)
                        }
                      >
                        {downloading ? "Downloading..." : "Download"}
                      </ActionButton>
                    </>
                  }
                />
              );
            })
          )}
        </GroupedSection>
      ))}

      <GroupedSection title="Send directly to one computer">
        {connectedPeers.length === 0 ? (
          <GroupedRow
            icon={
              <GroupedIconBadge tone="slate">
                <ComputerIcon size={15} />
              </GroupedIconBadge>
            }
            title="No connected computers"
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
                  <DeviceIllustration tone={metric.screen_number} size={56} />
                  <div className="dp-row-text">
                    <strong>{peer.display_name}</strong>
                    <span className="dp-row-desc">
                      {session.controlledBy.some((c) => c.peerIdHex === peer.peer_id_hex)
                        ? "Controls this computer"
                        : session.controlling.some((c) => c.peerIdHex === peer.peer_id_hex)
                          ? "You control this computer"
                          : "Connected"}{" "}
                      · {metric.rtt_ms} ms
                    </span>
                  </div>
                </button>
              );
            })}
          </div>
        )}
      </GroupedSection>

      <GroupedSection title="Direct send">
        <div className={`dp-dropzone ${isDragOver ? "dp-dropzone--active" : ""}`}>
          <TransferIllustration size={132} />
          <div className="dp-dropzone-copy">
            <strong>
              {isDragOver
                ? "Drop files to start transfer"
                : effectivePeer
                  ? `Drop files here to send to ${effectivePeer.peer.display_name}`
                  : "Drop files here or choose files from your computer"}
            </strong>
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
              placeholder="Paste a file or folder path"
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
