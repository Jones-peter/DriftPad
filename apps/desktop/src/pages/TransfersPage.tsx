import { useCallback, useEffect, useState } from "react";
import { ActionButton } from "../components/ui/ActionButton";
import {
  ChevronRightIcon,
  ComputerIcon,
  FolderIcon,
  TransferIcon,
} from "../components/ui/Icons";
import { Mascot, MASCOT_SIZE } from "../components/ui/Mascot";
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
  type SharedItemInfo,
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
  /** Controlling/controlled state, shown as a slim strip in the header. */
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

function itemMeta(item: SharedItemInfo): string {
  const kind = item.is_dir
    ? `Folder · ${item.file_count} file${item.file_count === 1 ? "" : "s"}`
    : "File";
  return `${kind} · ${formatBytes(item.size_bytes)}`;
}

/**
 * Dev-only network-sharing preview (?transfersMock=1) so the grouped
 * share UI can be screenshotted without a second machine.
 */
function devShareMock(): ShareState | null {
  if (!import.meta.env.DEV || typeof window === "undefined") return null;
  if (new URLSearchParams(window.location.search).get("transfersMock") !== "1") return null;
  return {
    local_name: "Jones-PC",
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
          { id: "mock-remote-3", name: "setup-guide.pdf", size_bytes: 1_240_000, is_dir: false, file_count: 1 },
        ],
      },
    ],
  };
}

/**
 * Network-folder style sharing (like a Windows network share): systems
 * in a list, each expanding to its shared folders/files with a download
 * action. Own shares live under this system, with a clean share
 * selector. Direct send + activity stay as compact sections below.
 */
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
  const connectedPeers = [...session.controlling, ...session.controlledBy]
    .filter((peer) => peer.connected)
    .filter(
      (peer) => !peers.some((p) => p.peer_id_hex === peer.peerIdHex && p.revoked),
    )
    .map((peer) => ({
      peer: {
        peer_id_hex: peer.peerIdHex,
        display_name:
          peers.find((p) => p.peer_id_hex === peer.peerIdHex)?.display_name ?? peer.name,
      },
      metric: liveMetrics.find(
        (m) => m.peer_id_hex === peer.peerIdHex && m.connected,
      ) as LivePeerMetric,
    }));

  const [selectedPeerHex, setSelectedPeerHex] = useState<string>("");
  const [sendPathInput, setSendPathInput] = useState("");
  const [isDragOver, setIsDragOver] = useState(false);
  const [shareState, setShareState] = useState<ShareState | null>(() => devShareMock());
  const [sharePathInput, setSharePathInput] = useState("");
  const [sharingBusy, setSharingBusy] = useState(false);
  const [downloadingIds, setDownloadingIds] = useState<ReadonlySet<string>>(new Set());
  // Systems start expanded (network-folder style); track collapsed ones.
  const [collapsedSystems, setCollapsedSystems] = useState<ReadonlySet<string>>(new Set());
  const toggleSystem = (key: string) =>
    setCollapsedSystems((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });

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
          "Connect a computer on the Discover tab first before sending files.",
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

  const names = (list: typeof session.controlling) =>
    list
      .map((peer) => (peer.connected ? peer.name : `${peer.name} (reconnecting)`))
      .join(", ");
  const sessionLine =
    [
      ...(session.controlledBy.length > 0
        ? [
            `${t("transfers.connectedTo")} ${names(session.controlledBy)} · ${t("transfers.controlledHint")}`,
          ]
        : []),
      ...(session.controlling.length > 0
        ? [
            `${t("home.controlling")} ${names(session.controlling)} · ${t("transfers.controllingHint")}`,
          ]
        : []),
    ].join(" ") || null;

  const systemRow = (input: {
    systemKey: string;
    name: string;
    status: string;
    itemCount: number;
    isSelf?: boolean;
    children: React.ReactNode;
  }) => {
    const expanded = !collapsedSystems.has(input.systemKey);
    return (
      <div className="dp-net-system" key={input.systemKey}>
        <button
          type="button"
          className="dp-net-system-head"
          aria-expanded={expanded}
          onClick={() => toggleSystem(input.systemKey)}
        >
          <span className={`dp-net-chevron${expanded ? " dp-net-chevron--open" : ""}`}>
            <ChevronRightIcon size={14} />
          </span>
          <span className="dp-net-system-icon" aria-hidden="true">
            <ComputerIcon size={16} />
          </span>
          <span className="dp-net-system-name">
            {input.name}
            {input.isSelf && <span className="dp-net-self-tag">{t("home.thisComputer")}</span>}
          </span>
          <span className="dp-net-system-meta">
            <span className="dp-status-dot dp-status-dot--on" aria-hidden="true" />
            {input.status} · {input.itemCount} shared
          </span>
        </button>
        {expanded && <div className="dp-net-system-body">{input.children}</div>}
      </div>
    );
  };

  const shareItemRow = (item: SharedItemInfo, trailing: React.ReactNode) => (
    <div className="dp-net-item" key={item.id}>
      <span className={`dp-net-item-icon${item.is_dir ? " dp-net-item-icon--folder" : ""}`} aria-hidden="true">
        {item.is_dir ? <FolderIcon size={15} /> : <TransferIcon size={15} />}
      </span>
      <span className="dp-net-item-text">
        <strong>{item.name}</strong>
        <span>{itemMeta(item)}</span>
      </span>
      <span className="dp-net-item-actions">{trailing}</span>
    </div>
  );

  return (
    <main className="dp-page">
      <div className="dp-page-header-row">
        <div>
          <h2 className="dp-page-heading">{t("transfers.title")}</h2>
          <p className="dp-page-subtitle">{t("transfers.subtitle")}</p>
        </div>
        <div className="dp-row-right">
          <ActionButton size="sm" onClick={() => void openDownloadsFolder()}>
            <FolderIcon size={13} />
            <span>Open Downloads</span>
          </ActionButton>
          {transfers.length > 0 && (
            <ActionButton size="sm" onClick={() => void onTogglePauseAll()}>
              {transfersPaused ? "Resume all" : "Pause all"}
            </ActionButton>
          )}
        </div>
      </div>

      {sessionLine && (
        <p className="dp-session-strip" role="status">
          <span className="dp-status-dot dp-status-dot--on" aria-hidden="true" />
          {sessionLine}
        </p>
      )}

      {/* ---- Network: systems -> shared folders/files -> download ---- */}
      <section className="dp-net" aria-label={t("transfers.network")}>
        <div className="dp-net-head">
          <h3>{t("transfers.network")}</h3>
          <span>
            {shareState
              ? shareState.connected_systems > 0
                ? `${shareState.connected_systems} connected system${shareState.connected_systems === 1 ? "" : "s"}`
                : "No systems connected"
              : "Loading…"}
          </span>
        </div>

        {systemRow({
          systemKey: "self",
          name: shareState?.local_name ?? t("home.thisComputer"),
          status: t("transfers.sharedByMe"),
          itemCount: shareState?.mine.length ?? 0,
          isSelf: true,
          children: (
            <>
              <div className="dp-share-bar">
                <ActionButton
                  variant="primary"
                  size="sm"
                  disabled={sharingBusy}
                  onClick={() => void handleShareFiles()}
                >
                  Share files…
                </ActionButton>
                <ActionButton
                  size="sm"
                  disabled={sharingBusy}
                  onClick={() => void handleShareFolder()}
                >
                  <FolderIcon size={13} />
                  <span>Share folder…</span>
                </ActionButton>
                <input
                  type="text"
                  className="dp-input dp-mono dp-share-path"
                  placeholder="Or paste a file or folder path"
                  aria-label="Path to share"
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
                  size="sm"
                  disabled={sharingBusy || !sharePathInput.trim()}
                  onClick={() => {
                    void shareIntoNetwork([sharePathInput]);
                    setSharePathInput("");
                  }}
                >
                  Share
                </ActionButton>
              </div>
              {!shareState || shareState.mine.length === 0 ? (
                <p className="dp-net-empty">
                  Nothing shared yet. Share a file or folder and connected systems can
                  download it from under this system's name.
                </p>
              ) : (
                shareState.mine.map((item) =>
                  shareItemRow(
                    item,
                    <ActionButton
                      size="sm"
                      onClick={() => void handleUnshare(item.id, item.name)}
                    >
                      Unshare
                    </ActionButton>,
                  ),
                )
              )}
            </>
          ),
        })}

        {shareState?.groups.map((group) =>
          systemRow({
            systemKey: group.owner_peer_id_hex,
            name: group.owner_name,
            status: group.via_relay ? "Connected via server" : "Connected",
            itemCount: group.items.length,
            children:
              group.items.length === 0 ? (
                <p className="dp-net-empty">No shared items from {group.owner_name}.</p>
              ) : (
                group.items.map((item) => {
                  const downloadKey = `${group.owner_peer_id_hex}:${item.id}`;
                  const progress = transfers.find(
                    (tr) => tr.id === `share-dl-${group.owner_peer_id_hex}-${item.id}`,
                  );
                  const downloading = downloadingIds.has(downloadKey);
                  return shareItemRow(
                    item,
                    <>
                      {progress && progress.status !== "verified" && (
                        <>
                          <span
                            className="dp-progress-track"
                            role="progressbar"
                            aria-valuenow={progress.progress}
                            aria-valuemin={0}
                            aria-valuemax={100}
                            aria-label={`${item.name} download`}
                          >
                            <span
                              className="dp-progress-fill"
                              style={{
                                width: `${Math.min(100, Math.max(0, progress.progress))}%`,
                              }}
                            />
                          </span>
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
                        {downloading ? "Downloading…" : "Download"}
                      </ActionButton>
                    </>,
                  );
                })
              ),
          }),
        )}

        {shareState && shareState.groups.length === 0 && (
          <div className="dp-net-nosystems">
            <span className="dp-notice-with-mascot">
              <Mascot pose="searching" size={MASCOT_SIZE.inline} />
              <span>{t("transfers.noSystems")}</span>
            </span>
            <ActionButton variant="primary" size="sm" onClick={onGoHome}>
              Go to Discover
            </ActionButton>
          </div>
        )}
      </section>

      {/* ---- Direct send to one connected system (picker when several) ---- */}
      <section className="dp-net" aria-label="Direct send">
        <div className="dp-net-head">
          <h3>Direct send</h3>
          <span>
            {effectivePeer
              ? `To ${effectivePeer.peer.display_name} · ${effectivePeer.metric.rtt_ms} ms`
              : "No connected computer"}
          </span>
        </div>
        <div
          className={`dp-dropzone${isDragOver ? " dp-dropzone--active" : ""}`}
          aria-label="Drop files to send"
        >
          <TransferIcon size={16} />
          <span className="dp-dropzone-copy">
            <strong>
              {isDragOver
                ? "Drop files to start transfer"
                : effectivePeer
                  ? `Drop files here to send to ${effectivePeer.peer.display_name}`
                  : "Connect a computer on Discover to send files directly"}
            </strong>
          </span>
          {connectedPeers.length > 1 && (
            <select
              className="dp-select dp-select--compact"
              aria-label="Destination computer"
              value={effectivePeerHex ?? ""}
              onChange={(e) => setSelectedPeerHex(e.target.value)}
            >
              {connectedPeers.map(({ peer }) => (
                <option key={peer.peer_id_hex} value={peer.peer_id_hex}>
                  {peer.display_name}
                </option>
              ))}
            </select>
          )}
          <ActionButton
            variant="primary"
            size="sm"
            disabled={!effectivePeer}
            onClick={() => void handleBrowseFiles()}
          >
            Choose files…
          </ActionButton>
        </div>
        <div className="dp-share-bar dp-share-bar--plain">
          <input
            type="text"
            className="dp-input dp-mono dp-share-path"
            placeholder="Paste a file or folder path to send"
            aria-label="Path to send"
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
            size="sm"
            disabled={!effectivePeer || !sendPathInput.trim()}
            onClick={() => {
              void queuePaths([sendPathInput]);
              setSendPathInput("");
            }}
          >
            Send path
          </ActionButton>
        </div>
      </section>

      {/* ---- Activity ---- */}
      <section className="dp-net" aria-label="Transfer activity">
        <div className="dp-net-head">
          <h3>Transfer activity</h3>
          <span>
            {transfers.length} item{transfers.length === 1 ? "" : "s"}
          </span>
        </div>
        {transfers.length === 0 ? (
          <div
            className="dp-net-empty dp-net-empty--block"
            style={{
              display: "flex",
              flexDirection: "column",
              alignItems: "center",
              gap: "0.35rem",
            }}
          >
            <Mascot pose="transfer" size={MASCOT_SIZE.empty} />
            <p style={{ margin: 0 }}>{t("transfers.empty")}</p>
          </div>
        ) : (
          transfers.map((tr) => (
            <div className="dp-net-item" key={tr.id}>
              <span className="dp-net-item-icon" aria-hidden="true">
                <TransferIcon size={15} />
              </span>
              <span className="dp-net-item-text">
                <strong>{tr.name}</strong>
                <span>
                  {tr.target} · {formatBytes(tr.sizeBytes)}
                </span>
              </span>
              <span className="dp-net-item-actions">
                <span
                  className="dp-progress-track"
                  role="progressbar"
                  aria-valuenow={tr.progress}
                  aria-valuemin={0}
                  aria-valuemax={100}
                  aria-label={`${tr.name} progress`}
                >
                  <span
                    className="dp-progress-fill"
                    style={{ width: `${Math.min(100, Math.max(0, tr.progress))}%` }}
                  />
                </span>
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
              </span>
            </div>
          ))
        )}
      </section>
    </main>
  );
}
