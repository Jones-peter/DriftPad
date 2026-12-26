import { useCallback, useEffect, useRef, useState } from "react";
import { ActionButton } from "../components/ui/ActionButton";
import {
  ChevronRightIcon,
  ComputerIcon,
  FolderIcon,
  SearchIcon,
  TransferIcon,
} from "../components/ui/Icons";
import { Mascot, MASCOT_SIZE } from "../components/ui/Mascot";
import { SegmentedControl } from "../components/ui/SegmentedControl";
import { ToggleSwitch } from "../components/ui/ToggleSwitch";
import { StatusBadge } from "../components/ui/StatusBadge";
import type { ToastKind } from "../components/ui/ToastStack";
import {
  browseSharedItem,
  downloadSharedItem,
  fetchShareState,
  isShareAccessAllowed,
  joinRelPath,
  openDownloadsFolder,
  pickFilesForTransfer,
  pickFolderForShare,
  setShareAccess,
  sharePaths,
  subscribeSharesChanged,
  subscribeWindowFileDrop,
  unshareItem,
  type LivePeerMetric,
  type SharedBrowseEntry,
  type SharedBrowseResult,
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

/**
 * File-manager navigation: systems -> one system's shared items ->
 * inside a shared folder, one lazy level at a time. `ownerHex: null`
 * is this system (own shares).
 */
type FmNav =
  | { kind: "systems" }
  | { kind: "system"; ownerHex: string | null; name: string }
  | {
      kind: "folder";
      ownerHex: string | null;
      systemName: string;
      item: SharedItemInfo;
      /** "" = shared-item root, "a/b" = nested folder. */
      relPath: string;
    };

type TransfersTab = "systems" | "shares" | "downloads";

interface BrowseLevel {
  status: "loading" | "ready" | "error";
  result?: SharedBrowseResult;
  error?: string;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function itemMeta(item: SharedItemInfo): string {
  const kind = item.is_dir
    ? `${t("transfers.folder")} · ${item.file_count} file${item.file_count === 1 ? "" : "s"}`
    : t("transfers.file");
  return `${kind} · ${formatBytes(item.size_bytes)}`;
}

function entryMeta(entry: SharedBrowseEntry): string {
  return entry.is_dir
    ? t("transfers.folder")
    : `${t("transfers.file")} · ${formatBytes(entry.size_bytes)}`;
}

/** Folders first, then name — the order people scan a folder in. */
function sortEntries(entries: SharedBrowseEntry[]): SharedBrowseEntry[] {
  return [...entries].sort(
    (a, b) =>
      Number(b.is_dir) - Number(a.is_dir) ||
      a.name.localeCompare(b.name, undefined, { sensitivity: "base" }),
  );
}

function devFlag(name: string): boolean {
  if (!import.meta.env.DEV || typeof window === "undefined") return false;
  return new URLSearchParams(window.location.search).get(name) === "1";
}

/**
 * Dev-only network-sharing preview (?transfersMock=1) so the file
 * manager can be screenshotted without a second machine.
 * ?fmMock=1 additionally opens straight inside Home PC's photos-2026.
 */
function devShareMock(): ShareState | null {
  if (!devFlag("transfersMock")) return null;
  return {
    local_name: "Jones-PC",
    connected_systems: 2,
    mine: [
      { id: "mock-share-1", name: "release-builds", size_bytes: 184_000_000, is_dir: true, file_count: 12, denied_peer_ids: ["f0e1d2c3b4a5968778695a4b3c2d1e0f"] },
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
      {
        owner_peer_id_hex: "f0e1d2c3b4a5968778695a4b3c2d1e0f",
        owner_name: "Studio Laptop",
        via_relay: true,
        items: [
          { id: "mock-remote-4", name: "renders", size_bytes: 940_000_000, is_dir: true, file_count: 57 },
        ],
      },
    ],
  };
}

/** Dev-only folder contents for the mock above; null = not mocked. */
function devBrowseMock(itemId: string, relPath: string): SharedBrowseResult | null {
  if (!devFlag("transfersMock")) return null;
  if (itemId === "mock-remote-1" && relPath === "") {
    return {
      truncated: false,
      entries: [
        { name: "2026-12", is_dir: true, size_bytes: 0 },
        { name: "trips", is_dir: true, size_bytes: 0 },
        { name: "cover.jpg", is_dir: false, size_bytes: 4_200_000 },
        { name: "family-dinner.mp4", is_dir: false, size_bytes: 812_000_000 },
        { name: "readme.txt", is_dir: false, size_bytes: 2_048 },
      ],
    };
  }
  if (itemId === "mock-remote-1" && relPath === "2026-12") {
    return {
      truncated: false,
      entries: [
        { name: "raw", is_dir: true, size_bytes: 0 },
        { name: "IMG_2041.jpg", is_dir: false, size_bytes: 6_800_000 },
        { name: "IMG_2042.jpg", is_dir: false, size_bytes: 6_100_000 },
      ],
    };
  }
  if (itemId === "mock-remote-1" && relPath === "trips") {
    return {
      truncated: true,
      entries: [
        { name: "goa", is_dir: true, size_bytes: 0 },
        { name: "kerala", is_dir: true, size_bytes: 0 },
        { name: "boarding-pass.pdf", is_dir: false, size_bytes: 180_000 },
      ],
    };
  }
  if (itemId === "mock-share-1" && relPath === "") {
    return {
      truncated: false,
      entries: [
        { name: "windows", is_dir: true, size_bytes: 0 },
        { name: "DriftPad-Setup.exe", is_dir: false, size_bytes: 24_000_000 },
        { name: "SHA256SUMS.txt", is_dir: false, size_bytes: 512 },
      ],
    };
  }
  return { entries: [], truncated: false };
}

function initialTab(): TransfersTab {
  if (!import.meta.env.DEV || typeof window === "undefined") return "systems";
  const tab = new URLSearchParams(window.location.search).get("fmTab");
  return tab === "shares" || tab === "downloads" ? tab : "systems";
}

function initialNav(): FmNav {
  const mock = devShareMock();
  const group = mock?.groups[0];
  const item = group?.items[0];
  if (devFlag("fmMock") && group && item) {
    return {
      kind: "folder",
      ownerHex: group.owner_peer_id_hex,
      systemName: group.owner_name,
      item,
      relPath: "",
    };
  }
  return { kind: "systems" };
}

/**
 * Tabbed network file manager. Systems: connected systems as cards,
 * click a system to see its shared files/folders, click a folder to
 * browse inside it level by level (lazy), download any file or any
 * folder as ZIP, plus direct send. My shares: own shared items with
 * per-system access toggles. Downloads: transfer activity/history.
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
  const [downloadingKeys, setDownloadingKeys] = useState<ReadonlySet<string>>(new Set());
  const [tab, setTab] = useState<TransfersTab>(() => initialTab());
  const [nav, setNav] = useState<FmNav>(() => initialNav());
  // My shares: which item's per-system access panel is open, plus
  // optimistic toggle overrides until the next share-state refresh.
  const [accessExpandedId, setAccessExpandedId] = useState<string | null>(() =>
    initialTab() === "shares" ? (devShareMock()?.mine[0]?.id ?? null) : null,
  );
  const [accessOverrides, setAccessOverrides] = useState<Record<string, boolean>>({});
  const [accessBusyKeys, setAccessBusyKeys] = useState<ReadonlySet<string>>(new Set());
  const [filter, setFilter] = useState("");
  // One cached level per owner:item:relPath so breadcrumb back-nav is instant.
  const [browseLevels, setBrowseLevels] = useState<Record<string, BrowseLevel>>({});
  const browseLevelsRef = useRef(browseLevels);
  browseLevelsRef.current = browseLevels;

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

  // A system that disconnects (or an item that gets unshared) while
  // being browsed drops back to the systems list instead of stranding
  // the user on a dead level.
  useEffect(() => {
    if (!shareState || nav.kind === "systems") return;
    if (nav.ownerHex === null) {
      if (nav.kind === "folder" && !shareState.mine.some((i) => i.id === nav.item.id)) {
        setNav({ kind: "system", ownerHex: null, name: shareState.local_name });
      }
      return;
    }
    const group = shareState.groups.find((g) => g.owner_peer_id_hex === nav.ownerHex);
    if (!group) {
      setNav({ kind: "systems" });
    } else if (nav.kind === "folder" && !group.items.some((i) => i.id === nav.item.id)) {
      setNav({ kind: "system", ownerHex: nav.ownerHex, name: group.owner_name });
    }
  }, [shareState, nav]);

  const goTo = useCallback((next: FmNav) => {
    setNav(next);
    setFilter("");
  }, []);

  const switchTab = (next: TransfersTab) => {
    setTab(next);
    setFilter("");
    // Keep each tab's navigation its own: remote browsing lives in
    // Systems, own-folder browsing in My shares. Downloads leaves
    // both untouched so returning lands where you left off.
    if (next === "systems" && nav.kind === "folder" && nav.ownerHex === null) {
      setNav({ kind: "systems" });
    }
    if (next === "shares" && nav.kind !== "systems" && nav.ownerHex !== null) {
      setNav({ kind: "systems" });
    }
  };

  /** Owner hex to send the backend; own shares use our hex when known. */
  const effectiveOwnerHex = useCallback(
    (ownerHex: string | null) => ownerHex ?? shareState?.local_peer_id_hex ?? "",
    [shareState],
  );

  const loadBrowseLevel = useCallback(
    async (ownerHex: string | null, itemId: string, relPath: string, force = false) => {
      const key = `${ownerHex ?? "self"}:${itemId}:${relPath}`;
      const existing = browseLevelsRef.current[key];
      if (!force && existing && existing.status !== "error") return;
      setBrowseLevels((prev) => ({ ...prev, [key]: { status: "loading" } }));
      try {
        const mocked = devBrowseMock(itemId, relPath);
        const result =
          mocked ??
          (await browseSharedItem(effectiveOwnerHex(ownerHex), itemId, relPath));
        setBrowseLevels((prev) => ({
          ...prev,
          [key]: { status: "ready", result: { ...result, entries: sortEntries(result.entries) } },
        }));
      } catch (err) {
        setBrowseLevels((prev) => ({
          ...prev,
          [key]: {
            status: "error",
            error: err instanceof Error ? err.message : t("transfers.folderLoadFailed"),
          },
        }));
      }
    },
    [effectiveOwnerHex],
  );

  // Lazy: fetch exactly the folder level being shown.
  useEffect(() => {
    if (nav.kind === "folder") {
      void loadBrowseLevel(nav.ownerHex, nav.item.id, nav.relPath);
    }
  }, [nav, loadBrowseLevel]);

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

  const handleDownload = async (
    ownerHex: string,
    itemId: string,
    name: string,
    relPath: string | null,
  ) => {
    const key = `${ownerHex}:${itemId}:${relPath ?? ""}`;
    setDownloadingKeys((prev) => new Set(prev).add(key));
    try {
      const msg = await downloadSharedItem(ownerHex, itemId, relPath);
      onToast("ok", "Download complete", msg);
    } catch (err) {
      onToast(
        "error",
        `Download failed: ${name}`,
        err instanceof Error ? err.message : "Could not download that item.",
      );
    } finally {
      setDownloadingKeys((prev) => {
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

  /** Live progress for a shared-item download (whole item or a part of it). */
  const downloadProgress = (ownerHex: string, itemId: string, entryName?: string) => {
    const prefix = `share-dl-${ownerHex}-${itemId}`;
    const matches = transfers.filter(
      (tr) =>
        tr.id.startsWith(prefix) &&
        (!entryName || tr.name === entryName || tr.name === `${entryName}.zip`),
    );
    return matches.find((tr) => tr.status !== "verified") ?? matches[0];
  };

  const progressBadge = (progress: QueuedTransfer | undefined, downloading: boolean) => {
    if (!progress) return null;
    if (progress.status === "verified") {
      return downloading ? null : <StatusBadge tone="ok">{t("transfers.downloaded")}</StatusBadge>;
    }
    return (
      <>
        <span
          className="dp-progress-track"
          role="progressbar"
          aria-valuenow={progress.progress}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-label={`${progress.name} download`}
        >
          <span
            className="dp-progress-fill"
            style={{ width: `${Math.min(100, Math.max(0, progress.progress))}%` }}
          />
        </span>
        <StatusBadge tone={progress.status === "failed" ? "warn" : "neutral"}>
          {progress.status === "failed" ? "Failed" : `${progress.progress}%`}
        </StatusBadge>
      </>
    );
  };

  const matchesFilter = (name: string) =>
    !filter.trim() || name.toLowerCase().includes(filter.trim().toLowerCase());

  const shareBar = (
    <div className="dp-share-bar dp-fm-sharebar">
      <ActionButton
        variant="primary"
        size="sm"
        disabled={sharingBusy}
        onClick={() => void handleShareFiles()}
      >
        {t("transfers.shareFiles")}
      </ActionButton>
      <ActionButton size="sm" disabled={sharingBusy} onClick={() => void handleShareFolder()}>
        <FolderIcon size={13} />
        <span>{t("transfers.shareFolder")}</span>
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
  );

  const systemCard = (input: {
    ownerHex: string | null;
    name: string;
    status: string;
    itemCount: number;
    isSelf?: boolean;
  }) => (
    <button
      type="button"
      className="dp-fm-system"
      key={input.ownerHex ?? "self"}
      onClick={() => goTo({ kind: "system", ownerHex: input.ownerHex, name: input.name })}
    >
      <span className="dp-net-system-icon" aria-hidden="true">
        <ComputerIcon size={16} />
      </span>
      <span className="dp-fm-system-text">
        <strong>
          {input.name}
          {input.isSelf && <span className="dp-net-self-tag">{t("home.thisComputer")}</span>}
        </strong>
        <span>
          <span className="dp-status-dot dp-status-dot--on" aria-hidden="true" />
          {input.status} · {input.itemCount} shared
        </span>
      </span>
      <span className="dp-fm-row-chevron" aria-hidden="true">
        <ChevronRightIcon size={15} />
      </span>
    </button>
  );

  /** One shared item row in a system's list (remote or own). */
  const sharedItemRow = (item: SharedItemInfo, ownerHex: string | null, systemName: string) => {
    const downloading =
      ownerHex !== null && downloadingKeys.has(`${ownerHex}:${item.id}:`);
    const progress = ownerHex !== null ? downloadProgress(ownerHex, item.id) : undefined;
    const openFolder = () =>
      goTo({ kind: "folder", ownerHex, systemName, item, relPath: "" });
    return (
      <div className="dp-net-item" key={item.id}>
        <span
          className={`dp-net-item-icon${item.is_dir ? " dp-net-item-icon--folder" : ""}`}
          aria-hidden="true"
        >
          {item.is_dir ? <FolderIcon size={15} /> : <TransferIcon size={15} />}
        </span>
        {item.is_dir ? (
          <button type="button" className="dp-fm-item-main" onClick={openFolder}>
            <strong>{item.name}</strong>
            <span>{itemMeta(item)}</span>
          </button>
        ) : (
          <span className="dp-net-item-text">
            <strong>{item.name}</strong>
            <span>{itemMeta(item)}</span>
          </span>
        )}
        <span className="dp-net-item-actions">
          {progressBadge(progress, downloading)}
          {item.is_dir && (
            <ActionButton size="sm" onClick={openFolder}>
              {t("transfers.browse")}
            </ActionButton>
          )}
          {ownerHex === null ? (
            <ActionButton size="sm" onClick={() => void handleUnshare(item.id, item.name)}>
              {t("transfers.unshare")}
            </ActionButton>
          ) : (
            <ActionButton
              variant="primary"
              size="sm"
              disabled={downloading}
              onClick={() => void handleDownload(ownerHex, item.id, item.name, item.is_dir ? "" : null)}
            >
              {downloading
                ? t("transfers.downloading")
                : item.is_dir
                  ? t("transfers.downloadZip")
                  : t("transfers.download")}
            </ActionButton>
          )}
        </span>
      </div>
    );
  };

  /** One entry row inside a browsed folder level. */
  const browseEntryRow = (
    entry: SharedBrowseEntry,
    folderNav: Extract<FmNav, { kind: "folder" }>,
  ) => {
    const childRelPath = joinRelPath(folderNav.relPath, entry.name);
    const ownerHex = folderNav.ownerHex;
    const downloading =
      ownerHex !== null &&
      downloadingKeys.has(`${ownerHex}:${folderNav.item.id}:${childRelPath}`);
    const progress =
      ownerHex !== null
        ? downloadProgress(ownerHex, folderNav.item.id, entry.name)
        : undefined;
    const openFolder = () => goTo({ ...folderNav, relPath: childRelPath });
    return (
      <div className="dp-net-item" key={entry.name}>
        <span
          className={`dp-net-item-icon${entry.is_dir ? " dp-net-item-icon--folder" : ""}`}
          aria-hidden="true"
        >
          {entry.is_dir ? <FolderIcon size={15} /> : <TransferIcon size={15} />}
        </span>
        {entry.is_dir ? (
          <button type="button" className="dp-fm-item-main" onClick={openFolder}>
            <strong>{entry.name}</strong>
            <span>{entryMeta(entry)}</span>
          </button>
        ) : (
          <span className="dp-net-item-text">
            <strong>{entry.name}</strong>
            <span>{entryMeta(entry)}</span>
          </span>
        )}
        <span className="dp-net-item-actions">
          {progressBadge(progress, downloading)}
          {entry.is_dir && (
            <ActionButton size="sm" onClick={openFolder}>
              {t("transfers.browse")}
            </ActionButton>
          )}
          {ownerHex !== null && (
            <ActionButton
              variant="primary"
              size="sm"
              disabled={downloading}
              onClick={() =>
                void handleDownload(ownerHex, folderNav.item.id, entry.name, childRelPath)
              }
            >
              {downloading
                ? t("transfers.downloading")
                : entry.is_dir
                  ? t("transfers.downloadZip")
                  : t("transfers.download")}
            </ActionButton>
          )}
        </span>
      </div>
    );
  };

  const breadcrumbs = () => {
    if (nav.kind === "systems") return null;
    const isOwn = nav.ownerHex === null;
    const crumbs: Array<{ label: string; target: FmNav | null }> = [
      {
        label: isOwn ? t("transfers.tabMyShares") : t("transfers.allSystems"),
        target: { kind: "systems" },
      },
    ];
    if (nav.kind === "system") {
      crumbs.push({ label: nav.name, target: null });
    } else {
      if (!isOwn) {
        crumbs.push({
          label: nav.systemName,
          target: { kind: "system", ownerHex: nav.ownerHex, name: nav.systemName },
        });
      }
      crumbs.push({
        label: nav.item.name,
        target: nav.relPath ? { ...nav, relPath: "" } : null,
      });
      const segments = nav.relPath ? nav.relPath.split("/") : [];
      segments.forEach((segment, i) => {
        const relPath = segments.slice(0, i + 1).join("/");
        crumbs.push({
          label: segment,
          target: i === segments.length - 1 ? null : { ...nav, relPath },
        });
      });
    }
    return (
      <nav className="dp-fm-crumbs" aria-label="Breadcrumb">
        {crumbs.map((crumb, i) => (
          <span className="dp-fm-crumb" key={`${i}-${crumb.label}`}>
            {i > 0 && (
              <span className="dp-fm-crumb-sep" aria-hidden="true">
                <ChevronRightIcon size={12} />
              </span>
            )}
            {crumb.target ? (
              <button
                type="button"
                className="dp-fm-crumb-btn"
                onClick={() => crumb.target && goTo(crumb.target)}
              >
                {crumb.label}
              </button>
            ) : (
              <span className="dp-fm-crumb-current" aria-current="page">
                {crumb.label}
              </span>
            )}
          </span>
        ))}
      </nav>
    );
  };

  const filterInput = (placeholder: string) => (
    <label className="dp-fm-filter">
      <SearchIcon size={13} />
      <input
        type="search"
        value={filter}
        placeholder={placeholder}
        aria-label={placeholder}
        onChange={(e) => setFilter(e.target.value)}
      />
    </label>
  );

  const mascotEmpty = (pose: "empty" | "error" | "searching", message: string) => (
    <div className="dp-fm-empty">
      <Mascot pose={pose} size={MASCOT_SIZE.empty} />
      <p>{message}</p>
    </div>
  );

  const renderSystems = () => {
    const systems = (shareState?.groups ?? [])
      .map((group) => ({
        ownerHex: group.owner_peer_id_hex as string | null,
        name: group.owner_name,
        status: group.via_relay ? "Connected via server" : "Connected",
        itemCount: group.items.length,
        isSelf: false,
      }))
      .filter((sys) => matchesFilter(sys.name));
    if (shareState && shareState.groups.length === 0) {
      return (
        <div className="dp-fm-empty">
          <Mascot pose="searching" size={MASCOT_SIZE.empty} />
          <p>{t("transfers.noSystems")}</p>
          <ActionButton variant="primary" size="sm" onClick={onGoHome}>
            Go to Discover
          </ActionButton>
        </div>
      );
    }
    return (
      <>
        <div className="dp-fm-toolbar">{filterInput(t("transfers.searchSystems"))}</div>
        {systems.length === 0 ? (
          mascotEmpty("searching", t("transfers.noMatches"))
        ) : (
          <div className="dp-fm-systems">{systems.map(systemCard)}</div>
        )}
      </>
    );
  };

  const renderSystem = (systemNav: Extract<FmNav, { kind: "system" }>) => {
    const group = shareState?.groups.find(
      (g) => g.owner_peer_id_hex === systemNav.ownerHex,
    );
    const allItems = group?.items ?? [];
    const items = allItems.filter((item) => matchesFilter(item.name));
    return (
      <>
        <div className="dp-fm-toolbar">{filterInput(t("transfers.searchShared"))}</div>
        {allItems.length === 0 ? (
          mascotEmpty("empty", `No shared items from ${systemNav.name}.`)
        ) : items.length === 0 ? (
          mascotEmpty("searching", t("transfers.noMatches"))
        ) : (
          <div className="dp-fm-list">
            {items.map((item) => sharedItemRow(item, systemNav.ownerHex, systemNav.name))}
          </div>
        )}
      </>
    );
  };

  /** Connected systems that access toggles apply to (deduped by hex). */
  const accessSystems = (() => {
    const byHex = new Map<string, { peerIdHex: string; name: string; status: string }>();
    for (const group of shareState?.groups ?? []) {
      byHex.set(group.owner_peer_id_hex, {
        peerIdHex: group.owner_peer_id_hex,
        name: group.owner_name,
        status: group.via_relay ? "Connected via server" : "Connected",
      });
    }
    for (const { peer } of connectedPeers) {
      if (!byHex.has(peer.peer_id_hex)) {
        byHex.set(peer.peer_id_hex, {
          peerIdHex: peer.peer_id_hex,
          name: peer.display_name,
          status: "Connected",
        });
      }
    }
    return [...byHex.values()];
  })();

  const accessAllowed = (item: SharedItemInfo, peerIdHex: string) =>
    accessOverrides[`${item.id}:${peerIdHex}`] ?? isShareAccessAllowed(item, peerIdHex);

  const handleAccessToggle = async (
    item: SharedItemInfo,
    peerIdHex: string,
    allowed: boolean,
  ) => {
    const key = `${item.id}:${peerIdHex}`;
    const previous = accessAllowed(item, peerIdHex);
    setAccessOverrides((prev) => ({ ...prev, [key]: allowed }));
    setAccessBusyKeys((prev) => new Set(prev).add(key));
    try {
      await setShareAccess(item.id, peerIdHex, allowed);
      void refreshShares();
    } catch (err) {
      setAccessOverrides((prev) => ({ ...prev, [key]: previous }));
      onToast(
        "error",
        t("transfers.accessUpdateFailed"),
        err instanceof Error ? err.message : "Could not update access for that system.",
      );
    } finally {
      setAccessBusyKeys((prev) => {
        const next = new Set(prev);
        next.delete(key);
        return next;
      });
    }
  };

  const renderMyShares = () => {
    const allItems = shareState?.mine ?? [];
    const items = allItems.filter((item) => matchesFilter(item.name));
    const localName = shareState?.local_name ?? t("home.thisComputer");
    return (
      <>
        {shareBar}
        <div className="dp-fm-toolbar">{filterInput(t("transfers.searchShared"))}</div>
        {allItems.length === 0 ? (
          mascotEmpty(
            "empty",
            "Nothing shared yet. Share a file or folder and connected systems can download it from under this system's name.",
          )
        ) : items.length === 0 ? (
          mascotEmpty("searching", t("transfers.noMatches"))
        ) : (
          <div className="dp-fm-list">
            {items.map((item) => {
              const expanded = accessExpandedId === item.id;
              const allowedCount = accessSystems.filter((sys) =>
                accessAllowed(item, sys.peerIdHex),
              ).length;
              const openFolder = () =>
                goTo({ kind: "folder", ownerHex: null, systemName: localName, item, relPath: "" });
              return (
                <div className="dp-share-item" key={item.id}>
                  <div className="dp-net-item">
                    <span
                      className={`dp-net-item-icon${item.is_dir ? " dp-net-item-icon--folder" : ""}`}
                      aria-hidden="true"
                    >
                      {item.is_dir ? <FolderIcon size={15} /> : <TransferIcon size={15} />}
                    </span>
                    {item.is_dir ? (
                      <button type="button" className="dp-fm-item-main" onClick={openFolder}>
                        <strong>{item.name}</strong>
                        <span>
                          {itemMeta(item)}
                          {accessSystems.length > 0 &&
                            ` · ${allowedCount}/${accessSystems.length} systems can access`}
                        </span>
                      </button>
                    ) : (
                      <span className="dp-net-item-text">
                        <strong>{item.name}</strong>
                        <span>
                          {itemMeta(item)}
                          {accessSystems.length > 0 &&
                            ` · ${allowedCount}/${accessSystems.length} systems can access`}
                        </span>
                      </span>
                    )}
                    <span className="dp-net-item-actions">
                      <ActionButton
                        size="sm"
                        aria-expanded={expanded}
                        onClick={() => setAccessExpandedId(expanded ? null : item.id)}
                      >
                        {t("transfers.access")}
                      </ActionButton>
                      {item.is_dir && (
                        <ActionButton size="sm" onClick={openFolder}>
                          {t("transfers.browse")}
                        </ActionButton>
                      )}
                      <ActionButton
                        size="sm"
                        onClick={() => void handleUnshare(item.id, item.name)}
                      >
                        {t("transfers.unshare")}
                      </ActionButton>
                    </span>
                  </div>
                  {expanded && (
                    <div className="dp-share-access">
                      <p className="dp-share-access-hint">{t("transfers.accessHint")}</p>
                      {accessSystems.length === 0 ? (
                        <p className="dp-net-empty">{t("transfers.noConnectedForAccess")}</p>
                      ) : (
                        accessSystems.map((sys) => {
                          const allowed = accessAllowed(item, sys.peerIdHex);
                          return (
                            <div className="dp-share-access-row" key={sys.peerIdHex}>
                              <span className="dp-net-system-icon" aria-hidden="true">
                                <ComputerIcon size={14} />
                              </span>
                              <span className="dp-net-item-text">
                                <strong>{sys.name}</strong>
                                <span>
                                  {sys.status} ·{" "}
                                  {allowed ? t("transfers.canAccess") : t("transfers.noAccess")}
                                </span>
                              </span>
                              <ToggleSwitch
                                label={`${sys.name}: ${t("transfers.canAccess")} ${item.name}`}
                                disabled={accessBusyKeys.has(`${item.id}:${sys.peerIdHex}`)}
                                checked={allowed}
                                onChange={(next) =>
                                  void handleAccessToggle(item, sys.peerIdHex, next)
                                }
                              />
                            </div>
                          );
                        })
                      )}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </>
    );
  };

  const renderFolder = (folderNav: Extract<FmNav, { kind: "folder" }>) => {
    const key = `${folderNav.ownerHex ?? "self"}:${folderNav.item.id}:${folderNav.relPath}`;
    const level = browseLevels[key];
    const wholeProgress =
      folderNav.ownerHex !== null
        ? downloadProgress(folderNav.ownerHex, folderNav.item.id)
        : undefined;
    const entries = (level?.result?.entries ?? []).filter((e) => matchesFilter(e.name));
    return (
      <>
        <div className="dp-fm-toolbar">
          {filterInput(t("transfers.searchThisFolder"))}
          <span className="dp-net-item-actions">
            {progressBadge(wholeProgress, false)}
            {folderNav.ownerHex !== null && (
              <ActionButton
                variant="primary"
                size="sm"
                disabled={downloadingKeys.has(
                  `${folderNav.ownerHex}:${folderNav.item.id}:${folderNav.relPath || ""}`,
                )}
                onClick={() =>
                  void handleDownload(
                    folderNav.ownerHex as string,
                    folderNav.item.id,
                    folderNav.relPath
                      ? (folderNav.relPath.split("/").pop() ?? folderNav.item.name)
                      : folderNav.item.name,
                    folderNav.relPath,
                  )
                }
              >
                {t("transfers.downloadZip")}
              </ActionButton>
            )}
          </span>
        </div>
        {!level || level.status === "loading" ? (
          <div className="dp-fm-list" role="status" aria-label={t("transfers.loadingFolder")}>
            {[0, 1, 2].map((i) => (
              <div className="dp-fm-skeleton" key={i} aria-hidden="true" />
            ))}
            <p className="dp-net-empty">{t("transfers.loadingFolder")}</p>
          </div>
        ) : level.status === "error" ? (
          <div className="dp-fm-empty">
            <Mascot pose="error" size={MASCOT_SIZE.empty} />
            <p>
              {folderNav.ownerHex === null
                ? t("transfers.ownBrowseUnavailable")
                : (level.error ?? t("transfers.folderLoadFailed"))}
            </p>
            <ActionButton
              size="sm"
              onClick={() =>
                void loadBrowseLevel(folderNav.ownerHex, folderNav.item.id, folderNav.relPath, true)
              }
            >
              {t("transfers.retry")}
            </ActionButton>
          </div>
        ) : (
          <>
            {level.result?.truncated && (
              <p className="dp-fm-truncated" role="status">
                {t("transfers.truncated")}
              </p>
            )}
            {level.result && level.result.entries.length === 0 ? (
              mascotEmpty("empty", t("transfers.folderEmpty"))
            ) : entries.length === 0 ? (
              mascotEmpty("searching", t("transfers.noMatches"))
            ) : (
              <div className="dp-fm-list">
                {entries.map((entry) => browseEntryRow(entry, folderNav))}
              </div>
            )}
          </>
        )}
      </>
    );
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

      <div className="dp-fm-tabs">
        <SegmentedControl<TransfersTab>
          ariaLabel={t("transfers.title")}
          value={tab}
          onChange={switchTab}
          options={[
            { value: "systems", label: t("transfers.tabSystems") },
            { value: "shares", label: t("transfers.tabMyShares") },
            { value: "downloads", label: t("transfers.tabDownloads") },
          ]}
        />
      </div>

      {/* ---- Tab 1: connected systems -> shared items -> folders ---- */}
      {tab === "systems" && (
        <section className="dp-net" aria-label={t("transfers.tabSystems")}>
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
          {breadcrumbs()}
          {nav.kind === "systems" && renderSystems()}
          {nav.kind === "system" && renderSystem(nav)}
          {nav.kind === "folder" && nav.ownerHex !== null && renderFolder(nav)}
        </section>
      )}

      {/* ---- Tab 2: my shares + per-system access ---- */}
      {tab === "shares" && (
        <section className="dp-net" aria-label={t("transfers.tabMyShares")}>
          <div className="dp-net-head">
            <h3>{t("transfers.tabMyShares")}</h3>
            <span>
              {shareState
                ? `${shareState.mine.length} shared · ${t("transfers.sharedByMe")}`
                : "Loading…"}
            </span>
          </div>
          {nav.kind === "folder" && nav.ownerHex === null ? (
            <>
              {breadcrumbs()}
              {renderFolder(nav)}
            </>
          ) : (
            renderMyShares()
          )}
        </section>
      )}

      {/* ---- Direct send to one connected system (Systems tab) ---- */}
      {tab === "systems" && (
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

      )}

      {/* ---- Tab 3: downloads / transfer history ---- */}
      {tab === "downloads" && (
      <section className="dp-net" aria-label={t("transfers.tabDownloads")}>
        <div className="dp-net-head">
          <h3>{t("transfers.tabDownloads")}</h3>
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
      )}
    </main>
  );
}
