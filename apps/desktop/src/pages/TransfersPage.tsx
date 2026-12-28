import { useCallback, useEffect, useRef, useState } from "react";
import { ActionButton } from "../components/ui/ActionButton";
import {
  ChevronRightIcon,
  ComputerIcon,
  FolderIcon,
  EyeIcon,
  DownloadIcon,
  CloseIcon,
  QrIcon,
  CopyIcon,
  CheckIcon,
  SearchIcon,
  TransferIcon,
} from "../components/ui/Icons";
import { Mascot, MASCOT_SIZE } from "../components/ui/Mascot";
import { ShareChoiceModal } from "../components/ShareChoiceModal";
import { SegmentedControl } from "../components/ui/SegmentedControl";
import { ToggleSwitch } from "../components/ui/ToggleSwitch";
import { StatusBadge } from "../components/ui/StatusBadge";
import type { ToastKind } from "../components/ui/ToastStack";
import {
  PREVIEW_MAX_IMAGE_BYTES,
  PREVIEW_MAX_TEXT_BYTES,
  browseSharedItem,
  downloadSharedItem,
  fetchQrShareStatus,
  fetchShareState,
  isShareAccessAllowed,
  joinRelPath,
  openDownloadsFolder,
  polledJsonEqual,
  pickFilesForTransfer,
  pickFolderForShare,
  previewSharedItem,
  revokeQrSession,
  setShareAccess,
  sharePaths,
  stopQrShare,
  sharedPreviewKind,
  subscribeSharesChanged,
  subscribeWindowFileDrop,
  unshareItem,
  type LivePeerMetric,
  type QrRemoteItem,
  type QrSessionInfo,
  type QrShareInfo,
  type SharedBrowseEntry,
  type SharedBrowseResult,
  type SharedItemInfo,
  type SharedPreview,
  type ShareState,
  type TrustedPeer,
  type WindowDropPosition,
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
  /** Bytes transferred so far, when progress events report it. */
  bytesDone?: number;
  /** Smoothed bytes/sec while active; undefined when unknown. */
  speedBps?: number;
  updatedAtMs?: number;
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
  /**
   * Opens the Share-by-QR modal (owned by App, also in the palette),
   * prefilled with `paths` when chosen via the share-choice popup.
   */
  onShareQr: (paths?: string[], preselectedName?: string) => void;
  /**
   * Opens the QR modal for another connected system's shared item:
   * downloads are prepared by that owner and relayed through this
   * computer; approval happens here.
   */
  onShareQrRemote?: (remote: QrRemoteItem) => void;
  /** False when QR sharing is off in Settings (QR buttons explain). */
  qrShareEnabled?: boolean;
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

type TransfersTab = "systems" | "shares" | "qr" | "downloads";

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

/** "8.4 MB/s · ~12s left" for an active transfer, when known. */
function speedEtaLabel(tr: QueuedTransfer): string | null {
  if (tr.status !== "queued" || !tr.speedBps || tr.speedBps <= 0) return null;
  const speed = `${formatBytes(Math.round(tr.speedBps))}/s`;
  if (tr.bytesDone === undefined || tr.sizeBytes <= tr.bytesDone) return speed;
  const etaS = Math.ceil((tr.sizeBytes - tr.bytesDone) / tr.speedBps);
  const eta =
    etaS < 60 ? `~${etaS}s left` : `~${Math.floor(etaS / 60)}m ${etaS % 60}s left`;
  return `${speed} · ${eta}`;
}

const PAGE_SIZE = 100;

/** Owner hex of the system card under a window file-drag position. */
function systemCardAt(pos: WindowDropPosition): string | null {
  if (typeof document === "undefined") return null;
  const el = document.elementFromPoint(pos.x, pos.y);
  const card = el?.closest<HTMLElement>("[data-drop-system]");
  return card?.dataset.dropSystem ?? null;
}

function itemMeta(item: SharedItemInfo): string {
  if (item.is_dir) {
    // Folders share by path only; size/count are unknown (0) until a
    // download computes them, so show just "Folder" then.
    return item.file_count > 0
      ? `${t("transfers.folder")} · ${item.file_count} file${item.file_count === 1 ? "" : "s"} · ${formatBytes(item.size_bytes)}`
      : t("transfers.folder");
  }
  return `${t("transfers.file")} · ${formatBytes(item.size_bytes)}`;
}

/** Tauri command rejections arrive as plain strings, not Error. */
function errorMessage(err: unknown, fallback: string): string {
  if (err instanceof Error && err.message) return err.message;
  if (typeof err === "string" && err.trim()) return err;
  return fallback;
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
      {
        id: "mock-share-1", name: "release-builds", size_bytes: 184_000_000, is_dir: true, file_count: 12,
        path: "release-builds",
        access_restricted: true,
        access: [
          { peer_id_hex: "a1b2c3d4e5f60718293a4b5c6d7e8f90", peer_name: "Home PC", allowed: true },
          { peer_id_hex: "f0e1d2c3b4a5968778695a4b3c2d1e0f", peer_name: "Studio Laptop", allowed: false },
        ],
      },
      { id: "mock-share-2", name: "brand-kit.fig", size_bytes: 9_400_000, is_dir: false, file_count: 1, path: "brand-kit.fig" },
    ],
    history: [
      { file_name: "invoice-q4.pdf", peer_name: "Home PC", direction: "download", bytes: 312_000, finished_at_unix_s: 1766740000, status: "completed" },
      { file_name: "renders.zip", peer_name: "Studio Laptop", direction: "upload", bytes: 940_000_000, finished_at_unix_s: 1766736400, status: "failed" },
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
  return tab === "shares" || tab === "qr" || tab === "downloads"
    ? tab
    : "systems";
}

/**
 * Dev-only live QR share for the QR shares tab (?qrSharesMock=1,
 * with ?tab=transfers&fmTab=qr). Without it the tab polls the real
 * status, which is empty in browser preview — the empty state.
 */
function devQrShareMock(): QrShareInfo | null {
  if (!devFlag("qrSharesMock")) return null;
  return {
    url: "http://192.168.1.10:24801/s/demo-token",
    pin: "482913",
    expires_at_unix_s: Math.floor(Date.now() / 1000) + 8 * 60 + 5,
    file_count: 1,
    total_bytes: 9_400_000,
    allow_upload: true,
    require_approval: true,
    received_files: ["photo-from-phone.jpg"],
    file_names: ["brand-kit.fig"],
    source_name: "Home PC",
    sessions: [
      {
        id: "mock-session-pixel",
        device: "Pixel 8",
        browser: "Chrome",
        ip: "192.168.1.57",
        approved_at_unix_s: Math.floor(Date.now() / 1000) - 140,
      },
    ],
  };
}

function qrCountdownLabel(remainingS: number): string {
  if (remainingS <= 0) return "Expired";
  const m = Math.floor(remainingS / 60);
  const sec = remainingS % 60;
  return `Expires in ${m}:${String(sec).padStart(2, "0")}`;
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
 * folder as ZIP,  My shares: own shared items with
 * per-system access toggles and a per-item QR button. QR shares:
 * the live QR file share, its approved sessions and revoke/stop.
 * Downloads: transfer activity/history.
 */
export function TransfersPage({
  session,
  peers,
  liveMetrics,
  transfers,
  transfersPaused,
  onTogglePauseAll,
  onShareQr,
  onShareQrRemote,
  qrShareEnabled = true,
  onGoHome,
  onToast,
}: TransfersPageProps) {
  // Deduped by peer: a system in both directions must not appear
  // twice (duplicate select options / access rows). RTT comes from
  // the session peer itself; a live metric may lag a poll behind.
  const connectedPeers = [
    ...new Map(
      [...session.controlling, ...session.controlledBy]
        .filter((peer) => peer.connected)
        .filter(
          (peer) => !peers.some((p) => p.peer_id_hex === peer.peerIdHex && p.revoked),
        )
        .map((peer) => [
          peer.peerIdHex,
          {
            peer: {
              peer_id_hex: peer.peerIdHex,
              display_name:
                peers.find((p) => p.peer_id_hex === peer.peerIdHex)?.display_name ??
                peer.name,
            },
            rttMs:
              liveMetrics.find((m) => m.peer_id_hex === peer.peerIdHex && m.connected)
                ?.rtt_ms ?? peer.rttMs,
          },
        ]),
    ).values(),
  ];

  /** System card currently under a dragged file (drop-to-share). */
  const [dropTargetHex, setDropTargetHex] = useState<string | null>(null);
  const [shareState, setShareState] = useState<ShareState | null>(() => devShareMock());
  const [shareError, setShareError] = useState<string | null>(null);
  const shareStateRef = useRef(shareState);
  shareStateRef.current = shareState;
  const [sharePathInput, setSharePathInput] = useState("");
  const [sharingBusy, setSharingBusy] = useState(false);
  // Share-choice popup (network vs QR) after picking/dropping files.
  // `target` is set for a drop onto one system card, so choosing the
  // network keeps that share restricted to that system. Dev preview:
  // ?shareChoiceMock=1 opens it with sample files for screenshots.
  const [shareChoice, setShareChoice] = useState<{
    paths: string[];
    target?: { hex: string; name: string };
  } | null>(() =>
    import.meta.env.DEV &&
    typeof window !== "undefined" &&
    ["1", "both"].includes(
      new URLSearchParams(window.location.search).get("shareChoiceMock") ?? "",
    )
      ? { paths: ["design-assets.zip", "invoice-q4.pdf", "Photos"] }
      : null,
  );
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
  // QR shares tab: live QR share status, polled while the tab is
  // open; countdown ticks every second.
  const [qrInfo, setQrInfo] = useState<QrShareInfo | null>(() =>
    devQrShareMock(),
  );
  const [qrNowS, setQrNowS] = useState(() => Math.floor(Date.now() / 1000));
  const [qrBusy, setQrBusy] = useState(false);
  const [qrRevokingIds, setQrRevokingIds] = useState<ReadonlySet<string>>(
    new Set(),
  );
  const [qrCopied, setQrCopied] = useState(false);
  // Label of the last remote item opened by QR here, shown as the
  // QR shares tab source when the status carries no source name.
  const [qrSourceLabel, setQrSourceLabel] = useState<string | undefined>(
    undefined,
  );

  useEffect(() => {
    if (tab !== "qr" || devQrShareMock()) return;
    let active = true;
    const poll = () => {
      void fetchQrShareStatus().then((status) => {
        if (active) {
          setQrInfo((prev) =>
            prev && status && polledJsonEqual(prev, status) ? prev : status,
          );
        }
      });
    };
    poll();
    const id = window.setInterval(poll, 1500);
    return () => {
      active = false;
      window.clearInterval(id);
    };
  }, [tab]);

  useEffect(() => {
    if (tab !== "qr" || !qrInfo) return;
    setQrNowS(Math.floor(Date.now() / 1000));
    const id = window.setInterval(
      () => setQrNowS(Math.floor(Date.now() / 1000)),
      1000,
    );
    return () => window.clearInterval(id);
    // Re-arm when a share starts/stops, not on every status poll.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tab, qrInfo?.url]);
  const [filter, setFilter] = useState("");
  const [visibleCount, setVisibleCount] = useState(PAGE_SIZE);
  const [unsharingIds, setUnsharingIds] = useState<ReadonlySet<string>>(new Set());
  const [preview, setPreview] = useState<{
    name: string;
    status: "loading" | "ready" | "error";
    result?: SharedPreview;
    error?: string;
  } | null>(null);
  // One cached level per owner:item:relPath so breadcrumb back-nav is instant.
  const [browseLevels, setBrowseLevels] = useState<Record<string, BrowseLevel>>({});
  const browseLevelsRef = useRef(browseLevels);
  browseLevelsRef.current = browseLevels;
  const browseSeqRef = useRef(new Map<string, number>());
  const [browseEpoch, setBrowseEpoch] = useState(0);

  // Sequence-guarded: a slow poll must never overwrite a newer
  // state (e.g. resurrect an item just unshared). Returns the state
  // it applied, or the last known state on failure/staleness.
  const refreshSeqRef = useRef(0);
  const refreshInFlightRef = useRef(0);
  const refreshShares = useCallback(async (): Promise<ShareState | null> => {
    const mock = devShareMock();
    if (mock) return mock;
    const seq = ++refreshSeqRef.current;
    refreshInFlightRef.current += 1;
    try {
      const next = await fetchShareState();
      if (seq !== refreshSeqRef.current) return shareStateRef.current;
      // Unchanged share state keeps its identity so the 2s poll does
      // not re-render the whole file manager while idle.
      setShareState((prev) => (prev && polledJsonEqual(prev, next) ? prev : next));
      setShareError(null);
      return next;
    } catch (err) {
      if (seq === refreshSeqRef.current) {
        setShareError(
          errorMessage(err, "Could not load shared files."),
        );
      }
      return shareStateRef.current;
    } finally {
      refreshInFlightRef.current -= 1;
    }
  }, []);

  useEffect(() => {
    void refreshShares();
    // Skip ticks while hidden or while a refresh is already running
    // (the shares-changed event still refreshes immediately); the
    // first tick after the window returns catches up within 2s.
    const pollId = window.setInterval(() => {
      if (!document.hidden && refreshInFlightRef.current === 0) {
        void refreshShares();
      }
    }, 2000);
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void subscribeSharesChanged(() => {
      // Share lists changed: cached folder levels may be stale.
      setBrowseLevels({});
      setBrowseEpoch((epoch) => epoch + 1);
      void refreshShares();
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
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
      // Own shares have no "system" level; fall back to the list
      // (My shares tab renders it, Systems tab shows all systems).
      if (
        nav.kind === "system" ||
        (nav.kind === "folder" && !shareState.mine.some((i) => i.id === nav.item.id))
      ) {
        setNav({ kind: "systems" });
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

  // Keep the browsed item/system snapshot fresh: size, file count
  // and names come from the 2s poll, not the click that opened it.
  useEffect(() => {
    if (!shareState || nav.kind === "systems") return;
    if (nav.kind === "system" && nav.ownerHex !== null) {
      const group = shareState.groups.find((g) => g.owner_peer_id_hex === nav.ownerHex);
      if (group && group.owner_name !== nav.name) {
        setNav({ ...nav, name: group.owner_name });
      }
      return;
    }
    if (nav.kind === "folder") {
      const fresh =
        nav.ownerHex === null
          ? shareState.mine.find((i) => i.id === nav.item.id)
          : shareState.groups
              .find((g) => g.owner_peer_id_hex === nav.ownerHex)
              ?.items.find((i) => i.id === nav.item.id);
      const freshName =
        nav.ownerHex === null
          ? shareState.local_name
          : shareState.groups.find((g) => g.owner_peer_id_hex === nav.ownerHex)
              ?.owner_name;
      if (
        fresh &&
        (fresh.name !== nav.item.name ||
          fresh.size_bytes !== nav.item.size_bytes ||
          fresh.file_count !== nav.item.file_count ||
          (freshName && freshName !== nav.systemName))
      ) {
        setNav({ ...nav, item: fresh, systemName: freshName ?? nav.systemName });
      }
    }
  }, [shareState, nav]);

  const goTo = useCallback((next: FmNav) => {
    setNav(next);
    setFilter("");
    setVisibleCount(PAGE_SIZE);
  }, []);

  const switchTab = (next: TransfersTab) => {
    setTab(next);
    setFilter("");
    setVisibleCount(PAGE_SIZE);
    // Keep each tab's navigation its own: remote browsing lives in
    // Systems, own-folder browsing in My shares. Downloads leaves
    // both untouched so returning lands where you left off.
    if (next === "systems" && nav.kind !== "systems" && nav.ownerHex === null) {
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
      // Per-key sequence: a slow earlier fetch (or a retry racing
      // the original) must not overwrite the newest result.
      const seq = (browseSeqRef.current.get(key) ?? 0) + 1;
      browseSeqRef.current.set(key, seq);
      const apply = (level: BrowseLevel) => {
        if (browseSeqRef.current.get(key) !== seq) return;
        setBrowseLevels((prev) => {
          const next = { ...prev, [key]: level };
          // Bound the cache: large folders hold 500 entries a level.
          const keys = Object.keys(next);
          for (const stale of keys.slice(0, Math.max(0, keys.length - 24))) {
            if (stale !== key) delete next[stale];
          }
          return next;
        });
      };
      apply({ status: "loading" });
      try {
        const mocked = devBrowseMock(itemId, relPath);
        const result =
          mocked ??
          (await browseSharedItem(effectiveOwnerHex(ownerHex), itemId, relPath));
        apply({
          status: "ready",
          result: { ...result, entries: sortEntries(result.entries) },
        });
      } catch (err) {
        apply({
          status: "error",
          error: errorMessage(err, t("transfers.folderLoadFailed")),
        });
      }
    },
    [effectiveOwnerHex],
  );

  // Lazy: fetch exactly the folder level being shown; a
  // shares-changed epoch bump refetches after cache invalidation.
  useEffect(() => {
    if (nav.kind === "folder") {
      void loadBrowseLevel(nav.ownerHex, nav.item.id, nav.relPath);
    }
  }, [nav, loadBrowseLevel, browseEpoch]);

  /** Returns true when sharing succeeded (callers clear inputs then). */
  const shareIntoNetwork = useCallback(
    async (paths: string[]): Promise<boolean> => {
      const cleaned = paths.map((path) => path.trim()).filter(Boolean);
      if (cleaned.length === 0) return false;
      setSharingBusy(true);
      try {
        const msg = await sharePaths(cleaned);
        onToast("ok", "Shared into the network", msg);
        await refreshShares();
        return true;
      } catch (err) {
        onToast(
          "error",
          "Sharing failed",
          errorMessage(err, "Could not share that item."),
        );
        return false;
      } finally {
        setSharingBusy(false);
      }
    },
    [onToast, refreshShares],
  );

  const handleShareFiles = async () => {
    try {
      const selected = await pickFilesForTransfer();
      if (selected.length > 0) setShareChoice({ paths: selected });
    } catch (err) {
      onToast(
        "error",
        "File picker unavailable",
        errorMessage(err, "Could not open file picker."),
      );
    }
  };

  const handleShareFolder = async () => {
    try {
      const selected = await pickFolderForShare();
      if (selected) setShareChoice({ paths: [selected] });
    } catch (err) {
      onToast(
        "error",
        "Folder picker unavailable",
        errorMessage(err, "Could not open folder picker."),
      );
    }
  };

  const handleUnshare = async (itemId: string, name: string) => {
    if (unsharingIds.has(itemId)) return;
    setUnsharingIds((prev) => new Set(prev).add(itemId));
    try {
      const removed = await unshareItem(itemId);
      if (removed) {
        onToast("info", "Unshared", `${name} is no longer shared into the network.`);
      } else {
        onToast("warn", "Already unshared", `${name} was no longer shared.`);
      }
      await refreshShares();
    } catch (err) {
      onToast(
        "error",
        "Unshare failed",
        errorMessage(err, "Could not unshare that item."),
      );
    } finally {
      setUnsharingIds((prev) => {
        const next = new Set(prev);
        next.delete(itemId);
        return next;
      });
    }
  };

  const handleDownload = async (
    ownerHex: string,
    itemId: string,
    name: string,
    relPath: string | null,
  ) => {
    const key = `${ownerHex}:${itemId}:${relPath ?? ""}`;
    // One download per shared item at a time: the backend progress
    // id is per item, so parallel entry downloads would collide.
    if ([...downloadingKeys].some((k) => k.startsWith(`${ownerHex}:${itemId}:`))) {
      return;
    }
    setDownloadingKeys((prev) => new Set(prev).add(key));
    try {
      const msg = await downloadSharedItem(ownerHex, itemId, relPath);
      onToast("ok", "Download complete", msg);
    } catch (err) {
      onToast(
        "error",
        `Download failed: ${name}`,
        errorMessage(err, "Could not download that item."),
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

  // Latest drop handler in a ref: the window subscription is set up
  // once, but what a drop means depends on the current tab/nav.
  const dropHandlerRef = useRef<(paths: string[], pos?: WindowDropPosition) => void>(
    () => {},
  );
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void subscribeWindowFileDrop(
      (paths, pos) => dropHandlerRef.current(paths, pos),
      (hovering, pos) => {
        setDropTargetHex(hovering && pos ? systemCardAt(pos) : null);
      },
    ).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
      if (unlisten) unlisten();
    };
  }, []);



  /**
   * Live progress for one shared-item download. The backend
   * progress id is per item, so the expected display name is what
   * distinguishes a whole-item download from a sub-entry one (and
   * same-named entries in different folders share a badge — the
   * download button state is per item regardless).
   */
  const downloadProgress = (ownerHex: string, itemId: string, expectedName: string) => {
    const id = `share-dl-${ownerHex}-${itemId}`;
    return transfers.find(
      (tr) =>
        tr.id === id &&
        (tr.name === expectedName || tr.name === `${expectedName}.zip`),
    );
  };

  /** True while any download of this item is in flight (any entry). */
  const itemDownloading = (ownerHex: string, itemId: string) =>
    [...downloadingKeys].some((k) => k.startsWith(`${ownerHex}:${itemId}:`)) ||
    transfers.some(
      (tr) =>
        tr.id === `share-dl-${ownerHex}-${itemId}` &&
        tr.status !== "verified" &&
        tr.status !== "failed",
    );

  const progressBadge = (progress: QueuedTransfer | undefined, downloading: boolean) => {
    if (!progress) return null;
    if (progress.status === "verified") {
      return downloading ? null : <StatusBadge tone="ok">{t("transfers.downloaded")}</StatusBadge>;
    }
    const pct = Math.min(100, Math.max(0, progress.progress));
    const speedEta = speedEtaLabel(progress);
    return (
      <>
        <span
          className="dp-progress-track"
          role="progressbar"
          aria-valuenow={pct}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuetext={`${pct}%${speedEta ? `, ${speedEta}` : ""}`}
          aria-label={`${progress.name} download`}
        >
          <span className="dp-progress-fill" style={{ width: `${pct}%` }} />
        </span>
        <StatusBadge tone={progress.status === "failed" ? "warn" : "neutral"}>
          {progress.status === "failed"
            ? "Failed"
            : transfersPaused
              ? `Paused · ${pct}%`
              : `${pct}%${speedEta ? ` · ${speedEta}` : ""}`}
        </StatusBadge>
      </>
    );
  };

  const previewSeqRef = useRef(0);
  const openPreview = async (
    ownerHex: string | null,
    itemId: string,
    name: string,
    relPath: string | null,
    sizeBytes: number,
  ) => {
    const kind = sharedPreviewKind(name);
    if (!kind) return;
    const cap = kind === "image" ? PREVIEW_MAX_IMAGE_BYTES : PREVIEW_MAX_TEXT_BYTES;
    if (sizeBytes > cap) {
      setPreview({
        name,
        status: "error",
        error: `This file is ${formatBytes(sizeBytes)} — too large to preview. Download it to view it.`,
      });
      return;
    }
    const seq = ++previewSeqRef.current;
    setPreview({ name, status: "loading" });
    try {
      const result = await previewSharedItem(effectiveOwnerHex(ownerHex), itemId, relPath);
      if (previewSeqRef.current === seq) {
        setPreview({ name, status: "ready", result });
      }
    } catch (err) {
      if (previewSeqRef.current === seq) {
        setPreview({
          name,
          status: "error",
          error: errorMessage(err, "Preview is not available for this file."),
        });
      }
    }
  };

  const previewButton = (
    ownerHex: string | null,
    itemId: string,
    name: string,
    relPath: string | null,
    sizeBytes: number,
  ) =>
    sharedPreviewKind(name) ? (
      <button
        type="button"
        className="dp-icon-btn"
        title={`Preview ${name}`}
        aria-label={`Preview ${name}`}
        onClick={() => void openPreview(ownerHex, itemId, name, relPath, sizeBytes)}
      >
        <EyeIcon size={16} />
      </button>
    ) : null;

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
          if (e.key === "Enter" && sharePathInput.trim() && !sharingBusy) {
            const path = sharePathInput;
            void shareIntoNetwork([path]).then((ok) => {
              if (ok) setSharePathInput((prev) => (prev === path ? "" : prev));
            });
          }
        }}
      />
      <ActionButton
        size="sm"
        disabled={sharingBusy || !sharePathInput.trim()}
        onClick={() => {
          const path = sharePathInput;
          void shareIntoNetwork([path]).then((ok) => {
            if (ok) setSharePathInput((prev) => (prev === path ? "" : prev));
          });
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
      className={`dp-fm-system${dropTargetHex === input.ownerHex && input.ownerHex ? " dp-fm-system--drop" : ""}`}
      key={input.ownerHex ?? "self"}
      data-drop-system={input.ownerHex ?? undefined}
      aria-label={
        input.ownerHex
          ? `${input.name}, ${input.itemCount} shared. Drop files here to share them with ${input.name}.`
          : input.name
      }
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
          {dropTargetHex === input.ownerHex && input.ownerHex
            ? `Drop to share with ${input.name}`
            : `${input.status} · ${input.itemCount} shared`}
        </span>
      </span>
      <span className="dp-fm-row-chevron" aria-hidden="true">
        <ChevronRightIcon size={15} />
      </span>
    </button>
  );

  /** QR button relaying another system's item through this computer. */
  const qrRemoteButton = (remote: QrRemoteItem) => (
    <button
      type="button"
      className="dp-icon-btn"
      disabled={!qrShareEnabled || !onShareQrRemote}
      title={
        qrShareEnabled
          ? `Share ${remote.itemName} from ${remote.ownerName} by QR`
          : "QR sharing is off in Settings"
      }
      aria-label={
        qrShareEnabled
          ? `Share ${remote.itemName} from ${remote.ownerName} by QR`
          : `Share ${remote.itemName} by QR (QR sharing is off in Settings)`
      }
      onClick={() => {
        setQrSourceLabel(`${remote.itemName} · from ${remote.ownerName}`);
        onShareQrRemote?.(remote);
      }}
    >
      <QrIcon size={15} />
    </button>
  );

  /** One shared item row in a system's list (remote or own). */
  const sharedItemRow = (item: SharedItemInfo, ownerHex: string | null, systemName: string) => {
    const downloading = ownerHex !== null && itemDownloading(ownerHex, item.id);
    const progress =
      ownerHex !== null ? downloadProgress(ownerHex, item.id, item.name) : undefined;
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
          {ownerHex !== null &&
            qrRemoteButton({
              ownerPeerIdHex: ownerHex,
              itemId: item.id,
              relPath: item.is_dir ? "" : null,
              itemName: item.name,
              ownerName: systemName,
            })}
          {!item.is_dir &&
            previewButton(ownerHex, item.id, item.name, null, item.size_bytes)}
          {ownerHex === null ? (
            <ActionButton
              size="sm"
              aria-label={`${t("transfers.unshare")} ${item.name}`}
              disabled={unsharingIds.has(item.id)}
              onClick={() => void handleUnshare(item.id, item.name)}
            >
              {t("transfers.unshare")}
            </ActionButton>
          ) : (
            <ActionButton
              variant="primary"
              size="sm"
              className="dp-icon-btn dp-icon-btn--primary"
              title={item.is_dir ? t("transfers.downloadZip") : t("transfers.download")}
              aria-label={`${item.is_dir ? t("transfers.downloadZip") : t("transfers.download")} ${item.name}`}
              disabled={downloading}
              onClick={() => void handleDownload(ownerHex, item.id, item.name, item.is_dir ? "" : null)}
            >
              <DownloadIcon size={16} />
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
      ownerHex !== null && itemDownloading(ownerHex, folderNav.item.id);
    const progress =
      ownerHex !== null
        ? downloadProgress(ownerHex, folderNav.item.id, entry.name)
        : undefined;
    const openFolder = () => goTo({ ...folderNav, relPath: childRelPath });
    return (
      <div className="dp-net-item" key={`${entry.name}:${entry.is_dir ? "d" : "f"}`}>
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
          {ownerHex !== null &&
            qrRemoteButton({
              ownerPeerIdHex: ownerHex,
              itemId: folderNav.item.id,
              relPath: childRelPath,
              itemName: entry.name,
              ownerName: folderNav.systemName,
            })}
          {!entry.is_dir &&
            previewButton(ownerHex, folderNav.item.id, entry.name, childRelPath, entry.size_bytes)}
          {ownerHex !== null && (
            <ActionButton
              variant="primary"
              size="sm"
              className="dp-icon-btn dp-icon-btn--primary"
              title={entry.is_dir ? t("transfers.downloadZip") : t("transfers.download")}
              aria-label={`${entry.is_dir ? t("transfers.downloadZip") : t("transfers.download")} ${entry.name}`}
              disabled={downloading}
              onClick={() =>
                void handleDownload(ownerHex, folderNav.item.id, entry.name, childRelPath)
              }
            >
              <DownloadIcon size={16} />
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
                title={crumb.label}
                onClick={() => crumb.target && goTo(crumb.target)}
              >
                {crumb.label}
              </button>
            ) : (
              <span className="dp-fm-crumb-current" aria-current="page" title={crumb.label}>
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
        onChange={(e) => {
          setFilter(e.target.value);
          setVisibleCount(PAGE_SIZE);
        }}
      />
    </label>
  );

  const mascotEmpty = (pose: "empty" | "error" | "searching", message: string) => (
    <div className="dp-fm-empty">
      <Mascot pose={pose} size={MASCOT_SIZE.empty} />
      <p>{message}</p>
    </div>
  );

  /** Loading / load-failed block while share state is unknown. */
  const shareStateBlock = () =>
    shareError && !shareState ? (
      <div className="dp-fm-empty" role="alert">
        <Mascot pose="error" size={MASCOT_SIZE.empty} />
        <p>Could not load shared files. {shareError}</p>
        <ActionButton size="sm" onClick={() => void refreshShares()}>
          {t("transfers.retry")}
        </ActionButton>
      </div>
    ) : (
      <div className="dp-fm-list" role="status" aria-label="Loading shared files">
        {[0, 1, 2].map((i) => (
          <div className="dp-fm-skeleton" key={i} aria-hidden="true" />
        ))}
        <p className="dp-net-empty">Loading shared files…</p>
      </div>
    );

  const showMoreButton = (total: number) =>
    total > visibleCount ? (
      <div className="dp-fm-more">
        <ActionButton size="sm" onClick={() => setVisibleCount((c) => c + PAGE_SIZE)}>
          Show more ({visibleCount} of {total})
        </ActionButton>
      </div>
    ) : null;

  const renderSystems = () => {
    if (!shareState) return shareStateBlock();
    const systems = (shareState?.groups ?? [])
      .map((group) => ({
        ownerHex: group.owner_peer_id_hex as string | null,
        name: group.owner_name,
        status: group.via_relay ? "Connected via server" : "Connected",
        itemCount: group.items.length,
        isSelf: false,
      }))
      .filter((sys) => matchesFilter(sys.name));
    if (shareState.groups.length === 0) {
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
          <>
            <div className="dp-fm-systems">
              {systems.slice(0, visibleCount).map(systemCard)}
            </div>
            {showMoreButton(systems.length)}
          </>
        )}
      </>
    );
  };

  const renderSystem = (systemNav: Extract<FmNav, { kind: "system" }>) => {
    if (!shareState) return shareStateBlock();
    const group = shareState.groups.find(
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
          <>
            <div className="dp-fm-list">
              {items
                .slice(0, visibleCount)
                .map((item) => sharedItemRow(item, systemNav.ownerHex, systemNav.name))}
            </div>
            {showMoreButton(items.length)}
          </>
        )}
      </>
    );
  };

  interface AccessSystem {
    peerIdHex: string;
    name: string;
    status: string;
    /** Global approval-checkbox denial: per-share toggle cannot grant. */
    fileAccessDenied: boolean;
  }

  /** Connected systems that access toggles apply to (deduped by hex). */
  const accessSystems: AccessSystem[] = (() => {
    const byHex = new Map<string, AccessSystem>();
    const denied = (hex: string) =>
      peers.some((peer) => peer.peer_id_hex === hex && peer.file_access === false);
    for (const group of shareState?.groups ?? []) {
      byHex.set(group.owner_peer_id_hex, {
        peerIdHex: group.owner_peer_id_hex,
        name: group.owner_name,
        status: group.via_relay ? "Connected via server" : "Connected",
        fileAccessDenied: denied(group.owner_peer_id_hex),
      });
    }
    for (const { peer } of connectedPeers) {
      if (!byHex.has(peer.peer_id_hex)) {
        byHex.set(peer.peer_id_hex, {
          peerIdHex: peer.peer_id_hex,
          name: peer.display_name,
          status: "Connected",
          fileAccessDenied: denied(peer.peer_id_hex),
        });
      }
    }
    return [...byHex.values()];
  })();

  /**
   * Toggle roster for one item: connected systems plus anyone in
   * the item's explicit access set (even while offline, so access
   * can be revoked before they reconnect).
   */
  const accessRoster = (item: SharedItemInfo): AccessSystem[] => {
    const byHex = new Map(accessSystems.map((sys) => [sys.peerIdHex, sys]));
    for (const entry of item.access ?? []) {
      const hex = entry.peer_id_hex ?? entry.peerIdHex;
      if (hex && !byHex.has(hex)) {
        byHex.set(hex, {
          peerIdHex: hex,
          name:
            entry.peer_name ??
            entry.peerName ??
            peers.find((peer) => peer.peer_id_hex === hex)?.display_name ??
            "Connected system",
          status: "Not connected",
          fileAccessDenied: peers.some(
            (peer) => peer.peer_id_hex === hex && peer.file_access === false,
          ),
        });
      }
    }
    return [...byHex.values()];
  };

  const accessAllowed = (item: SharedItemInfo, peerIdHex: string) =>
    accessOverrides[`${item.id}:${peerIdHex}`] ?? isShareAccessAllowed(item, peerIdHex);

  const handleAccessToggle = async (
    item: SharedItemInfo,
    peerIdHex: string,
    allowed: boolean,
  ) => {
    const key = `${item.id}:${peerIdHex}`;
    setAccessOverrides((prev) => ({ ...prev, [key]: allowed }));
    setAccessBusyKeys((prev) => new Set(prev).add(key));
    const clearOverride = () =>
      setAccessOverrides((prev) => {
        const next = { ...prev };
        delete next[key];
        return next;
      });
    try {
      await setShareAccess(item.id, peerIdHex, allowed);
      // Drop the optimistic override once refreshed state lands, so
      // the toggle always shows backend truth (e.g. a globally
      // denied system stays off even after toggling it on here).
      await refreshShares();
      clearOverride();
    } catch (err) {
      clearOverride();
      onToast(
        "error",
        t("transfers.accessUpdateFailed"),
        errorMessage(err, "Could not update access for that system."),
      );
    } finally {
      setAccessBusyKeys((prev) => {
        const next = new Set(prev);
        next.delete(key);
        return next;
      });
    }
  };

  const qrHint = qrShareEnabled
    ? "The QR button on any item shares just that item by QR."
    : "QR sharing is off in Settings — QR buttons are disabled.";

  const handleRevokeQrSession = async (session: QrSessionInfo) => {
    const key = String(session.id);
    setQrRevokingIds((prev) => new Set(prev).add(key));
    try {
      const done = devQrShareMock() ? true : await revokeQrSession(session.id);
      if (done) {
        setQrInfo((prev) =>
          prev
            ? {
                ...prev,
                sessions: prev.sessions.filter(
                  (entry) => String(entry.id) !== key,
                ),
              }
            : prev,
        );
        onToast(
          "info",
          "Session revoked",
          `${session.device || "The device"} can no longer use this QR share.`,
        );
      } else {
        setQrInfo(await fetchQrShareStatus());
        onToast("warn", "Session already ended", "That device is no longer connected.");
      }
    } finally {
      setQrRevokingIds((prev) => {
        const next = new Set(prev);
        next.delete(key);
        return next;
      });
    }
  };

  const handleStopQrShare = async () => {
    if (qrBusy) return;
    setQrBusy(true);
    try {
      if (!devQrShareMock()) await stopQrShare();
      setQrInfo(null);
      onToast("info", "QR share stopped", "The download link no longer works.");
    } catch (err) {
      onToast(
        "error",
        "Could not stop QR sharing",
        errorMessage(err, "The QR share is still live."),
      );
    } finally {
      setQrBusy(false);
    }
  };

  const copyQrLink = () => {
    if (!qrInfo) return;
    if (typeof navigator === "undefined" || !navigator.clipboard) {
      onToast("warn", "Copy unavailable", qrInfo.url);
      return;
    }
    void navigator.clipboard
      .writeText(qrInfo.url)
      .then(() => {
        setQrCopied(true);
        window.setTimeout(() => setQrCopied(false), 1500);
      })
      .catch(() => onToast("warn", "Copy failed", qrInfo.url));
  };

  /**
   * Drop files onto a system card: share them into the network
   * restricted to that system (per-share access for every other
   * connected system is turned off for the new items).
   */
  const shareWithSystem = async (ownerHex: string, name: string, paths: string[]) => {
    const beforeIds = new Set((shareStateRef.current?.mine ?? []).map((i) => i.id));
    if (!(await shareIntoNetwork(paths))) return;
    const after = await refreshShares();
    const newItems = (after?.mine ?? []).filter((i) => !beforeIds.has(i.id));
    if (newItems.length === 0) {
      onToast(
        "info",
        "Already shared",
        `That item was already shared; its access was left unchanged.`,
      );
      return;
    }
    if (peers.some((peer) => peer.peer_id_hex === ownerHex && peer.file_access === false)) {
      onToast(
        "warn",
        `${name} cannot access shared files`,
        "File access was left off when its connection was approved; it will not see this item until that changes.",
      );
    }
    const others = accessSystems.filter((sys) => sys.peerIdHex !== ownerHex);
    if (others.length === 0) return;
    let restricted = true;
    for (const item of newItems) {
      try {
        // Target first: materializes the explicit set including it.
        await setShareAccess(item.id, ownerHex, true);
        for (const other of others) {
          await setShareAccess(item.id, other.peerIdHex, false);
        }
      } catch {
        restricted = false;
      }
    }
    await refreshShares();
    onToast(
      restricted ? "ok" : "warn",
      restricted ? `Shared with ${name} only` : "Shared, but access could not be restricted",
      restricted
        ? "Other connected systems cannot see or download it."
        : "Check the Access toggles under My shares.",
    );
  };

  // A window file drop opens the share-choice popup (network vs
  // QR). Dropping on a system card keeps that system as the network
  // target, so the network option stays restricted to it.
  dropHandlerRef.current = (paths, pos) => {
    setDropTargetHex(null);
    const targetHex = pos ? systemCardAt(pos) : null;
    if (targetHex) {
      const group = shareStateRef.current?.groups.find(
        (g) => g.owner_peer_id_hex === targetHex,
      );
      setShareChoice({
        paths,
        target: { hex: targetHex, name: group?.owner_name ?? "that system" },
      });
    } else if (tab === "shares" || tab === "systems") {
      setShareChoice({ paths });
    } else {
      onToast(
        "info",
        "Drop files on Systems or My shares",
        "Files dropped here are not sent anywhere.",
      );
    }
  };

  const renderMyShares = () => {
    if (!shareState) {
      return (
        <>
          {shareBar}
          {shareStateBlock()}
        </>
      );
    }
    const allItems = shareState.mine;
    const items = allItems.filter((item) => matchesFilter(item.name));
    const localName = shareState?.local_name ?? t("home.thisComputer");
    return (
      <>
        {shareBar}
        <div className="dp-fm-toolbar">
          {filterInput(t("transfers.searchShared"))}
          <span className="dp-fm-toolbar-hint">{qrHint}</span>
        </div>
        {allItems.length === 0 ? (
          mascotEmpty(
            "empty",
            "Nothing shared yet. Share a file or folder and connected systems can download it from under this system's name.",
          )
        ) : items.length === 0 ? (
          mascotEmpty("searching", t("transfers.noMatches"))
        ) : (
          <>
          <div className="dp-fm-list">
            {items.slice(0, visibleCount).map((item) => {
              const expanded = accessExpandedId === item.id;
              const roster = accessRoster(item);
              const allowedCount = roster.filter(
                (sys) => !sys.fileAccessDenied && accessAllowed(item, sys.peerIdHex),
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
                                                    {roster.length > 0 &&
                            ` · ${allowedCount}/${roster.length} systems can access`}
                        </span>
                      </button>
                    ) : (
                      <span className="dp-net-item-text">
                        <strong>{item.name}</strong>
                        <span>
                          {itemMeta(item)}
                                                    {roster.length > 0 &&
                            ` · ${allowedCount}/${roster.length} systems can access`}
                        </span>
                      </span>
                    )}
                    <span className="dp-net-item-actions">
                      <button
                        type="button"
                        className="dp-icon-btn"
                        disabled={!qrShareEnabled}
                        title={
                          qrShareEnabled
                            ? `Share ${item.name} by QR`
                            : "QR sharing is off in Settings"
                        }
                        aria-label={
                          qrShareEnabled
                            ? `Share ${item.name} by QR`
                            : `Share ${item.name} by QR (QR sharing is off in Settings)`
                        }
                        onClick={() =>
                          item.path
                            ? onShareQr([item.path])
                            : onShareQr(undefined, item.name)
                        }
                      >
                        <QrIcon size={15} />
                      </button>
                      {!item.is_dir &&
                        previewButton(null, item.id, item.name, null, item.size_bytes)}
                      <ActionButton
                        size="sm"
                        aria-expanded={expanded}
                        aria-controls={`dp-share-access-${item.id}`}
                        aria-label={`${t("transfers.access")} for ${item.name}`}
                        onClick={() => setAccessExpandedId(expanded ? null : item.id)}
                      >
                        {t("transfers.access")}
                      </ActionButton>
                      <ActionButton
                        size="sm"
                        aria-label={`${t("transfers.unshare")} ${item.name}`}
                        disabled={unsharingIds.has(item.id)}
                        onClick={() => void handleUnshare(item.id, item.name)}
                      >
                        {t("transfers.unshare")}
                      </ActionButton>
                    </span>
                  </div>
                  {expanded && (
                    <div className="dp-share-access" id={`dp-share-access-${item.id}`}>
                      <p className="dp-share-access-hint">{t("transfers.accessHint")}</p>
                      {roster.length === 0 ? (
                        <p className="dp-net-empty">{t("transfers.noConnectedForAccess")}</p>
                      ) : (
                        roster.map((sys) => {
                          const allowed =
                            !sys.fileAccessDenied && accessAllowed(item, sys.peerIdHex);
                          return (
                            <div className="dp-share-access-row" key={sys.peerIdHex}>
                              <span className="dp-net-system-icon" aria-hidden="true">
                                <ComputerIcon size={14} />
                              </span>
                              <span className="dp-net-item-text">
                                <strong>{sys.name}</strong>
                                <span>
                                  {sys.status} ·{" "}
                                  {sys.fileAccessDenied
                                    ? "File access off — enable it when approving the connection"
                                    : allowed
                                      ? t("transfers.canAccess")
                                      : t("transfers.noAccess")}
                                </span>
                              </span>
                              <ToggleSwitch
                                label={`${sys.name}: ${t("transfers.canAccess")} ${item.name}`}
                                disabled={
                                  sys.fileAccessDenied ||
                                  accessBusyKeys.has(`${item.id}:${sys.peerIdHex}`)
                                }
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
          {showMoreButton(items.length)}
          </>
        )}
      </>
    );
  };

  const renderFolder = (folderNav: Extract<FmNav, { kind: "folder" }>) => {
    const key = `${folderNav.ownerHex ?? "self"}:${folderNav.item.id}:${folderNav.relPath}`;
    const level = browseLevels[key];
    const folderName = folderNav.relPath
      ? (folderNav.relPath.split("/").pop() ?? folderNav.item.name)
      : folderNav.item.name;
    const wholeProgress =
      folderNav.ownerHex !== null
        ? downloadProgress(folderNav.ownerHex, folderNav.item.id, folderName)
        : undefined;
    const downloading =
      folderNav.ownerHex !== null && itemDownloading(folderNav.ownerHex, folderNav.item.id);
    const entries = (level?.result?.entries ?? []).filter((e) => matchesFilter(e.name));
    return (
      <>
        <div className="dp-fm-toolbar">
          {filterInput(t("transfers.searchThisFolder"))}
          <span className="dp-net-item-actions">
            {progressBadge(wholeProgress, downloading)}
            <ActionButton
              size="sm"
              aria-label={`Refresh ${folderName}`}
              disabled={level?.status === "loading"}
              onClick={() =>
                void loadBrowseLevel(folderNav.ownerHex, folderNav.item.id, folderNav.relPath, true)
              }
            >
              Refresh
            </ActionButton>
            {folderNav.ownerHex !== null && (
              <ActionButton
                variant="primary"
                size="sm"
                aria-label={`${t("transfers.downloadZip")} ${folderName}`}
                disabled={downloading}
                onClick={() =>
                  void handleDownload(
                    folderNav.ownerHex as string,
                    folderNav.item.id,
                    folderName,
                    folderNav.relPath,
                  )
                }
              >
                {downloading
                  ? t("transfers.downloading")
                  : wholeProgress?.status === "failed"
                    ? t("transfers.retry")
                    : t("transfers.downloadZip")}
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
              mascotEmpty(
                "searching",
                level.result?.truncated
                  ? "No matches in the entries shown. This folder is large — download it as ZIP to get everything."
                  : t("transfers.noMatches"),
              )
            ) : (
              <>
                <div className="dp-fm-list">
                  {entries
                    .slice(0, visibleCount)
                    .map((entry) => browseEntryRow(entry, folderNav))}
                </div>
                {showMoreButton(entries.length)}
              </>
            )}
          </>
        )}
      </>
    );
  };

  const renderQrShares = () => {
    if (!qrInfo) {
      return (
        <div className="dp-fm-empty">
          <Mascot pose="transfer" size={MASCOT_SIZE.empty} />
          <p>
            No QR share is live. Use the QR button on any item in My
            shares to share just that item, or Share by QR above to pick
            files.
          </p>
          <ActionButton
            size="sm"
            disabled={!qrShareEnabled}
            title={qrShareEnabled ? undefined : "QR sharing is off in Settings"}
            onClick={() => switchTab("shares")}
          >
            <QrIcon size={13} />
            <span>Go to My shares</span>
          </ActionButton>
        </div>
      );
    }
    const remainingS = qrInfo.expires_at_unix_s - qrNowS;
    const expired = remainingS <= 0;
    const names = qrInfo.file_names ?? [];
    const sourceLabel = qrInfo.source_name
      ? `From ${qrInfo.source_name} · relayed through this computer`
      : (qrSourceLabel ?? "From this computer");
    return (
      <div className="dp-qr-tab">
        <div className="dp-qr-tab-card">
          <div className="dp-qr-tab-main">
            <span className="dp-qr-tab-icon" aria-hidden="true">
              <QrIcon size={17} />
            </span>
            <span className="dp-qr-tab-text">
              <span className="dp-qr-tab-title">
                <strong
                  title={
                    names.length > 0
                      ? names.join(", ")
                      : `${qrInfo.file_count} file${qrInfo.file_count === 1 ? "" : "s"}`
                  }
                >
                  {names.length > 0
                    ? names.join(", ")
                    : `${qrInfo.file_count} file${qrInfo.file_count === 1 ? "" : "s"}`}
                </strong>
                <StatusBadge tone={expired ? "warn" : "ok"}>
                  <span
                    className={`dp-qr-live-dot${expired ? " dp-qr-live-dot--expired" : ""}`}
                    aria-hidden="true"
                  />
                  {expired ? "Expired" : "Live"}
                </StatusBadge>
              </span>
              <span className="dp-qr-tab-source">{sourceLabel}</span>
              <span className="dp-qr-tab-chips">
                <span className="dp-qr-chip">
                  {qrInfo.file_count} file{qrInfo.file_count === 1 ? "" : "s"} ·{" "}
                  {formatBytes(qrInfo.total_bytes)}
                </span>
                <span
                  className={`dp-qr-chip${expired ? " dp-qr-chip--expired" : ""}`}
                >
                  {qrCountdownLabel(remainingS)}
                </span>
                <span className="dp-qr-chip dp-mono">
                  {qrInfo.pin ? `PIN ${qrInfo.pin}` : "No PIN"}
                </span>
                {qrInfo.require_approval && (
                  <span className="dp-qr-chip">Approval required</span>
                )}
                {qrInfo.allow_upload && (
                  <span className="dp-qr-chip">Uploads allowed</span>
                )}
              </span>
            </span>
            <span className="dp-net-item-actions">
              <ActionButton size="sm" variant="danger" disabled={qrBusy} onClick={() => void handleStopQrShare()}>
                {qrBusy ? "Stopping…" : "Stop share"}
              </ActionButton>
            </span>
          </div>
          <div className="dp-qr-link dp-qr-tab-link">
            <span className="dp-mono" title={qrInfo.url}>
              {qrInfo.url}
            </span>
            <ActionButton size="sm" onClick={copyQrLink} disabled={expired}>
              {qrCopied ? <CheckIcon size={13} /> : <CopyIcon size={13} />}
              <span>{qrCopied ? "Copied" : "Copy link"}</span>
            </ActionButton>
          </div>
        </div>
        {qrInfo.sessions.length > 0 ? (
          <section className="dp-qr-tab-section" aria-label="Approved devices">
            <div className="dp-qr-tab-section-head">
              <p className="dp-qr-section-label">Approved devices</p>
              <span>{qrInfo.sessions.length}</span>
            </div>
            <div className="dp-qr-tab-list">
              {qrInfo.sessions.map((session) => {
                const detail = [
                  session.browser,
                  session.ip,
                  session.approved_at_unix_s
                    ? `Approved ${new Date(session.approved_at_unix_s * 1000).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}`
                    : "",
                ]
                  .filter(Boolean)
                  .join(" · ");
                const revoking = qrRevokingIds.has(String(session.id));
                return (
                  <div className="dp-net-item dp-qr-tab-row" key={String(session.id)}>
                    <span className="dp-net-item-icon" aria-hidden="true">
                      <ComputerIcon size={15} />
                    </span>
                    <span className="dp-net-item-text">
                      <strong>{session.device || "Unknown device"}</strong>
                      {detail && <span className="dp-mono">{detail}</span>}
                    </span>
                    <span className="dp-net-item-actions">
                      <ActionButton
                        size="sm"
                        variant="danger"
                        disabled={revoking}
                        aria-label={`Revoke ${session.device || "device"} session`}
                        onClick={() => void handleRevokeQrSession(session)}
                      >
                        {revoking ? "Revoking…" : "Revoke"}
                      </ActionButton>
                    </span>
                  </div>
                );
              })}
            </div>
          </section>
        ) : (
          <section className="dp-qr-tab-section" aria-label="Approved devices">
            <div className="dp-qr-tab-section-head">
              <p className="dp-qr-section-label">Approved devices</p>
              <span>0</span>
            </div>
            <p className="dp-qr-tab-empty">
              {qrInfo.require_approval
                ? "No devices approved yet — new devices will ask for your approval before downloading."
                : "No devices have opened this share yet."}
            </p>
          </section>
        )}
        {qrInfo.received_files.length > 0 && (
          <section
            className="dp-qr-tab-section"
            aria-label="Received from devices"
          >
            <div className="dp-qr-tab-section-head">
              <p className="dp-qr-section-label">Received from devices</p>
              <span>{qrInfo.received_files.length}</span>
            </div>
            <ul className="dp-qr-files dp-qr-received-list dp-qr-tab-list">
              {qrInfo.received_files.map((name, i) => (
                <li className="dp-qr-tab-row" key={`${name}-${i}`}>
                  <span className="dp-qr-received-icon" aria-hidden="true">
                    <CheckIcon size={13} />
                  </span>
                  <span title={name}>{name}</span>
                </li>
              ))}
            </ul>
          </section>
        )}
      </div>
    );
  };

  // Backend history, minus entries already shown as this session's
  // finished transfers (same name/size/outcome, consumed one each).
  const historyEntries = (() => {
    const shown = transfers
      .filter((tr) => tr.status === "verified" || tr.status === "failed")
      .map((tr) => `${tr.name}:${tr.sizeBytes}:${tr.status === "verified" ? "completed" : "failed"}`);
    return (shareState?.history ?? []).filter((entry) => {
      const key = `${entry.file_name}:${entry.bytes}:${entry.status}`;
      const idx = shown.indexOf(key);
      if (idx < 0) return true;
      shown.splice(idx, 1);
      return false;
    });
  })();

  return (
    <main className="dp-page dp-page--full">
      <div className="dp-page-header-row">
        <div>
          <h2 className="dp-page-heading">{t("transfers.title")}</h2>
        </div>
        <div className="dp-row-right">
          <ActionButton
            size="sm"
            disabled={!qrShareEnabled}
            title={qrShareEnabled ? undefined : "QR sharing is off in Settings"}
            onClick={() => onShareQr()}
          >
            <QrIcon size={13} />
            <span>Share by QR</span>
          </ActionButton>
          <ActionButton
            size="sm"
            onClick={() =>
              void openDownloadsFolder().catch((err: unknown) =>
                onToast(
                  "error",
                  "Could not open Downloads",
                  errorMessage(err, "The folder could not be opened."),
                ),
              )
            }
          >
            <FolderIcon size={13} />
            <span>Open Downloads</span>
          </ActionButton>
          {transfers.some((tr) => tr.status !== "verified" && tr.status !== "failed") && (
            <ActionButton size="sm" onClick={() => void onTogglePauseAll()}>
              {transfersPaused ? "Resume all" : "Pause all"}
            </ActionButton>
          )}
        </div>
      </div>
      <div className="dp-fm-tabs">
        <SegmentedControl<TransfersTab>
          ariaLabel={t("transfers.title")}
          idPrefix="dp-fm"
          value={tab}
          onChange={switchTab}
          options={[
            { value: "systems", label: t("transfers.tabSystems") },
            { value: "shares", label: t("transfers.tabMyShares") },
            { value: "qr", label: "QR shares" },
            { value: "downloads", label: t("transfers.tabDownloads") },
          ]}
        />
      </div>

      {/* ---- Tab 1: connected systems -> shared items -> folders ---- */}
      {tab === "systems" && (
        <div role="tabpanel" id="dp-fm-panel-systems" aria-labelledby="dp-fm-tab-systems">
        <section className="dp-net" aria-label={t("transfers.tabSystems")}>
          <div className="dp-net-head">
            <h3>{t("transfers.network")}</h3>
            <span>
              {shareState
                ? shareState.connected_systems > 0
                  ? `${shareState.connected_systems} connected system${shareState.connected_systems === 1 ? "" : "s"}`
                  : "No systems connected"
                : shareError
                  ? "Could not load"
                  : "Loading…"}
            </span>
          </div>
          {breadcrumbs()}
          {nav.kind === "systems" && renderSystems()}
          {nav.kind === "system" && nav.ownerHex !== null && renderSystem(nav)}
          {nav.kind === "folder" && nav.ownerHex !== null && renderFolder(nav)}
        </section>
        </div>
      )}

      {/* ---- Tab 2: my shares + per-system access ---- */}
      {tab === "shares" && (
        <section
          className="dp-net"
          role="tabpanel"
          id="dp-fm-panel-shares"
          aria-labelledby="dp-fm-tab-shares"
          aria-label={t("transfers.tabMyShares")}
        >
          <div className="dp-net-head">
            <h3>{t("transfers.tabMyShares")}</h3>
            <span>
              {shareState
                ? `${shareState.mine.length} shared · ${t("transfers.sharedByMe")}`
                : shareError
                  ? "Could not load"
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

      {/* ---- Tab 3: QR shares (live QR file share) ---- */}
      {tab === "qr" && (
        <section
          className="dp-net"
          role="tabpanel"
          id="dp-fm-panel-qr"
          aria-labelledby="dp-fm-tab-qr"
          aria-label="QR shares"
        >
          <div className="dp-net-head">
            <h3>Shared via QR</h3>
            <span>
              {qrInfo
                ? `${qrInfo.sessions.length} approved session${qrInfo.sessions.length === 1 ? "" : "s"}`
                : "No live share"}
            </span>
          </div>
          {renderQrShares()}
        </section>
      )}

      {/* ---- Tab 4: downloads / transfer history ---- */}
      {tab === "downloads" && (
      <section
        className="dp-net"
        role="tabpanel"
        id="dp-fm-panel-downloads"
        aria-labelledby="dp-fm-tab-downloads"
        aria-label={t("transfers.tabDownloads")}
      >
        <div className="dp-net-head">
          <h3>{t("transfers.tabDownloads")}</h3>
          <span className="dp-net-item-actions">
            <span>
              {transfers.length + historyEntries.length} item
              {transfers.length + historyEntries.length === 1 ? "" : "s"}
            </span>
            {transfers.some(
              (tr) => tr.status !== "verified" && tr.status !== "failed",
            ) && (
              <ActionButton size="sm" onClick={() => void onTogglePauseAll()}>
                {transfersPaused ? "Resume all" : "Pause all"}
              </ActionButton>
            )}
          </span>
        </div>
        {transfers.length === 0 && historyEntries.length === 0 ? (
          <div className="dp-fm-empty">
            <Mascot pose="transfer" size={MASCOT_SIZE.empty} />
            <p>{t("transfers.empty")}</p>
          </div>
        ) : (
          <>
            {transfers.map((tr) => {
              const pct = Math.min(100, Math.max(0, tr.progress));
              const speedEta = speedEtaLabel(tr);
              const active = tr.status !== "verified" && tr.status !== "failed";
              return (
                <div className="dp-net-item" key={tr.id}>
                  <span className="dp-net-item-icon" aria-hidden="true">
                    <TransferIcon size={15} />
                  </span>
                  <span className="dp-net-item-text">
                    <strong title={tr.name}>{tr.name}</strong>
                    <span>
                      {tr.target} · {formatBytes(tr.sizeBytes)}
                      {active && speedEta ? ` · ${speedEta}` : ""}
                      {active && transfersPaused ? " · Paused" : ""}
                    </span>
                  </span>
                  <span className="dp-net-item-actions">
                    {active && (
                      <span
                        className="dp-progress-track"
                        role="progressbar"
                        aria-valuenow={pct}
                        aria-valuemin={0}
                        aria-valuemax={100}
                        aria-valuetext={`${pct}%${speedEta ? `, ${speedEta}` : ""}`}
                        aria-label={`${tr.name} progress`}
                      >
                        <span
                          className="dp-progress-fill"
                          style={{ width: `${pct}%` }}
                        />
                      </span>
                    )}
                    <StatusBadge
                      tone={
                        tr.status === "verified"
                          ? "ok"
                          : tr.status === "failed" || (active && transfersPaused)
                            ? "warn"
                            : "neutral"
                      }
                    >
                      {tr.status === "verified"
                        ? "Verified"
                        : tr.status === "failed"
                          ? "Failed"
                          : active && transfersPaused
                            ? `Paused · ${pct}%`
                            : `${pct}%`}
                    </StatusBadge>
                  </span>
                </div>
              );
            })}
            {historyEntries.map((entry, i) => (
              <div
                className="dp-net-item"
                key={`${entry.finished_at_unix_s}-${entry.file_name}-${i}`}
              >
                <span className="dp-net-item-icon" aria-hidden="true">
                  <TransferIcon size={15} />
                </span>
                <span className="dp-net-item-text">
                  <strong title={entry.file_name}>{entry.file_name}</strong>
                  <span>
                    {entry.direction === "upload" ? "To" : "From"} {entry.peer_name} ·{" "}
                    {formatBytes(entry.bytes)} ·{" "}
                    {new Date(entry.finished_at_unix_s * 1000).toLocaleString()}
                  </span>
                </span>
                <span className="dp-net-item-actions">
                  <StatusBadge tone={entry.status === "completed" ? "ok" : "warn"}>
                    {entry.status === "completed" ? "Completed" : "Failed"}
                  </StatusBadge>
                </span>
              </div>
            ))}
          </>
        )}
      </section>
      )}

      {/* ---- Share choice: network vs QR ---- */}
      {shareChoice && (
        <ShareChoiceModal
          paths={shareChoice.paths}
          qrShareEnabled={qrShareEnabled}
          initialQr={import.meta.env.DEV && new URLSearchParams(window.location.search).get("shareChoiceMock") === "both"}
          networkLabel={
            shareChoice.target
              ? `Share with ${shareChoice.target.name}`
              : undefined
          }
          networkHint={
            shareChoice.target
              ? `Only ${shareChoice.target.name} can see and download it from My shares.`
              : undefined
          }
          onShare={({ network, qr }) => {
            const choice = shareChoice;
            setShareChoice(null);
            if (network) {
              if (choice.target) {
                void shareWithSystem(choice.target.hex, choice.target.name, choice.paths);
              } else {
                void shareIntoNetwork(choice.paths);
              }
            }
            if (qr) onShareQr(choice.paths);
          }}
          onCancel={() => setShareChoice(null)}
        />
      )}

      {/* ---- Image/text preview ---- */}
      {preview && (
        <div
          className="dp-modal-backdrop"
          onClick={() => setPreview(null)}
          onKeyDown={(e) => {
            if (e.key === "Escape") setPreview(null);
          }}
        >
          <div
            className="dp-modal dp-preview-modal"
            role="dialog"
            aria-modal="true"
            aria-label={`Preview of ${preview.name}`}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="dp-preview-head">
              <strong title={preview.name}>{preview.name}</strong>
              <button
                type="button"
                className="dp-icon-btn dp-preview-close"
                autoFocus
                title="Close"
                aria-label="Close preview"
                onClick={() => setPreview(null)}
              >
                <CloseIcon size={16} />
              </button>
            </div>
            {preview.status === "loading" ? (
              <p role="status">Loading preview…</p>
            ) : preview.status === "error" ? (
              <div className="dp-fm-empty" role="alert">
                <Mascot pose="error" size={MASCOT_SIZE.empty} />
                <p>{preview.error}</p>
              </div>
            ) : preview.result?.kind === "image" && preview.result.dataUrl ? (
              <img
                className="dp-preview-image"
                src={preview.result.dataUrl}
                alt={preview.name}
              />
            ) : (
              <pre className="dp-preview-text">{preview.result?.text ?? ""}</pre>
            )}
            {preview.result?.truncated && (
              <p className="dp-fm-truncated" role="status">
                Preview truncated — download the file to see all of it.
              </p>
            )}
          </div>
        </div>
      )}
    </main>
  );
}
