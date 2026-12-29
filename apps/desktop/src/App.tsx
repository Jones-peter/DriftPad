import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AppSidebar, type ActiveTab } from "./components/shell/AppSidebar";
import {
  ComputerIcon,
  CopyIcon,
  CursorSwitchIcon,
  DeskIcon,
  HomeIcon,
  MonitorBadgeIcon,
  QrIcon,
  ReturnHomeIcon,
  SearchIcon,
  SettingsIcon,
  TransferIcon,
} from "./components/ui/Icons";
import { CommandPalette, type PaletteAction } from "./components/CommandPalette";
import { CrossingOverlay } from "./components/CrossingOverlay";
import { DriftIsland } from "./components/DriftIsland";
import { QuickNote } from "./components/QuickNote";
import { MascotReminder } from "./components/MascotReminder";
import { QrShareModal } from "./components/QrShareModal";
import { QrApprovalWindow } from "./components/QrApprovalWindow";
import { IdentifyOverlay } from "./components/shell/IdentifyOverlay";
import { SplashScreen } from "./components/shell/SplashScreen";
import { StatusBar } from "./components/shell/StatusBar";
import { ProfileMenu } from "./components/shell/ProfileMenu";
import { NotificationsSidebar } from "./components/shell/NotificationsSidebar";
import { pushAlert } from "./pages/officeStore";
import { ToastStack, type ToastItem, type ToastKind } from "./components/ui/ToastStack";
import { UpdateBanner } from "./components/UpdateBanner";
import { ApprovalWindow } from "./components/ApprovalWindow";
import {
  connectByConnectionNumber,
  connectWorkdeskPeer,
  createFallbackSnapshot,
  deletePeer,
  disconnectPeer,
  fetchDiscoveredLanPeers,
  fetchLivePeerMetrics,
  fetchScreenPreviews,
  fetchPendingPairingRequest,
  estimateSpeedBps,
  fetchUiSnapshot,
  panicRelease,
  peerIdHexToConnectionNumber,
  persistUiConfig,
  polledJsonEqual,
  requestConnectionAttention,
  revokePeer,
  sendPathsToPeer,
  setDiscoverMode as pushDiscoverMode,
  setTransfersPaused,
  subscribeTransferProgress,
  triggerIdentifyBroadcast,
  type DaemonPersistentConfig,
  type DiscoveredLanPeer,
  type LivePeerMetric,
  type PeerPreviews,
  type PendingPairingRequest,
  type TransferProgressEvent,
  type UiSnapshotData,
  type QrRemoteItem,
} from "./daemonClient";
import { DeskPage } from "./pages/DeskPage";
import { HomePage } from "./pages/HomePage";
import { SettingsPage } from "./pages/SettingsPage";
import { WorkDeskPage } from "./pages/WorkDeskPage";
import { ChatPage } from "./pages/ChatPage";
import { PeoplePage } from "./pages/PeoplePage";
import { OfficeEngine } from "./components/OfficeEngine";
import { TransfersPage, type QueuedTransfer } from "./pages/TransfersPage";
import { mergeDeskMonitors } from "./deskLayout";
import { buildRadarPeers } from "./components/home/radarLayout";
import { t } from "./i18n";
import { deriveSessionRole } from "./sessionRole";
import {
  loadDiscoverMode,
  parseDiscoverMode,
  storeDiscoverMode,
  type DiscoverMode,
} from "./discoverMode";

/** Dev-only preview flags (?clientMock=1, ?pairingMock=1); never in production. */
function devPreviewFlag(name: string): boolean {
  return (
    import.meta.env.DEV &&
    typeof window !== "undefined" &&
    new URLSearchParams(window.location.search).get(name) === "1"
  );
}

/**
 * Dev-only "this computer is controlled by Home PC" preview data, so the
 * client-connected state can be screenshotted without a second machine.
 */
function devClientMock() {
  if (!devPreviewFlag("clientMock")) return null;
  const peer = {
    peer_id_hex: "a1b2c3d4e5f60718293a4b5c6d7e8f90",
    display_name: "Home PC",
    paired_at_unix_s: 0,
    revoked: false,
  };
  const snapshot = createFallbackSnapshot();
  snapshot.config.role = "client";
  snapshot.peers = [peer];
  return {
    snapshot,
    metrics: [
      {
        peer_id_hex: peer.peer_id_hex,
        screen_number: 1,
        connected: true,
        rtt_ms: 3,
        motion_coalesced: 0,
        enter_acked: true,
        injection_failures: 0,
        direction: "inbound",
        display_name: "Home PC",
      },
    ] as LivePeerMetric[],
  };
}

/**
 * Dev-only radar preview data (?radarMock=1): trusted + discovered +
 * live peers so the Concept-2 home can be screenshotted without a
 * second machine. Never present in production builds.
 */
function devRadarMock() {
  if (!devPreviewFlag("radarMock")) return null;
  const trusted = [
    { peer_id_hex: "a1b2c3d4e5f60718293a4b5c6d7e8f90", display_name: "Home PC", paired_at_unix_s: 0, revoked: false },
    { peer_id_hex: "11223344556677889900aabbccddeeff", display_name: "Office Desktop", paired_at_unix_s: 0, revoked: false },
    { peer_id_hex: "ffeeddccbbaa00998877665544332211", display_name: "Old ThinkPad", paired_at_unix_s: 0, revoked: false },
  ];
  const discoveredFor = (
    peer: (typeof trusted)[number],
    lanAddress: string,
    discoverMode: string,
  ): DiscoveredLanPeer => {
    const connectionNumber = peerIdHexToConnectionNumber(peer.peer_id_hex);
    return {
      connection_number: connectionNumber,
      connection_digits: connectionNumber.replace(/\D/g, ""),
      display_name: peer.display_name,
      lan_address: lanAddress,
      supports_consent_pairing: true,
      discover_mode: discoverMode,
    };
  };
  const snapshot = createFallbackSnapshot();
  snapshot.peers = trusted;
  return {
    snapshot,
    discovered: [
      // Connected to us: still shown on the radar (disabled tile).
      discoveredFor(trusted[0] as (typeof trusted)[number], "192.168.1.24:24800", "get-connected"),
      discoveredFor(trusted[1] as (typeof trusted)[number], "192.168.1.31:24800", "get-connected"),
      {
        // Online in Connect mode: must show on the radar too.
        connection_number: "731 905 442",
        connection_digits: "731905442",
        display_name: "Studio Laptop",
        lan_address: "192.168.1.42:24800",
        supports_consent_pairing: true,
        discover_mode: "connect",
      },
      {
        // Online but busy in a session elsewhere: visible, not connectable.
        connection_number: "208 664 917",
        connection_digits: "208664917",
        display_name: "Priya's MacBook",
        lan_address: "192.168.1.57:24800",
        supports_consent_pairing: true,
        discover_mode: "get-connected",
        busy: true,
      },
    ] as DiscoveredLanPeer[],
    metrics: [
      {
        peer_id_hex: (trusted[0] as (typeof trusted)[number]).peer_id_hex,
        screen_number: 2,
        connected: true,
        rtt_ms: 4,
        motion_coalesced: 0,
        enter_acked: true,
        injection_failures: 0,
      },
    ] as LivePeerMetric[],
  };
}

/**
 * Dev-only "Get connected" waiting preview (?getConnectedMock=1):
 * idle snapshot, no live session, so the waiting view can be shot.
 */
function devGetConnectedMock() {
  if (!devPreviewFlag("getConnectedMock")) return null;
  const snapshot = createFallbackSnapshot();
  snapshot.config.machine_name = "Jones-PC";
  return { snapshot, metrics: [] as LivePeerMetric[] };
}


/** Dev-only Work Desk preview (?officeMock=1): friendly systems online. */
function devOfficeMock() {
  if (!devPreviewFlag("officeMock")) return null;
  const people = ["Priya Nair", "Alex Morgan", "Sarah Chen", "Raj Patel", "Emma Wilson"];
  const peerIds = ["peer-priya", "peer-alex", "peer-sarah", "peer-raj", "peer-emma"];
  const snapshot = createFallbackSnapshot();
  snapshot.config.machine_name = "Jones-PC";
  snapshot.config.settings.profile_name = "Jones Peter";
  snapshot.config.settings.profile_company = "DriftPad";
  snapshot.config.settings.profile_employee_code = "EMP-1001";
  snapshot.config.settings.profile_status_message = "Building DriftPad";
  snapshot.config.settings.presence_status = "online";
  snapshot.local_peer_id_hex = "peer-me";
  snapshot.peers = people.map((display_name, i) => ({
    peer_id_hex: peerIds[i] ?? `peer-${i}`, display_name, paired_at_unix_s: 0, revoked: false,
  }));
  return {
    snapshot,
    metrics: people.map((display_name, i) => ({
      peer_id_hex: peerIds[i] ?? `peer-${i}`, screen_number: i + 2, connected: true,
      rtt_ms: 3 + i, motion_coalesced: 0, enter_acked: true, injection_failures: 0,
      display_name, battery_percent: 82 - i * 9, charging: i === 0, volume_percent: 60 - i * 8, muted: false,
    })) as LivePeerMetric[],
  };
}

/**
 * Dev-only transfers preview session (?transfersMock=1): controlling
 * Home PC, so the network-share page shows a connected system.
 */
function devTransfersSessionMock() {
  if (!devPreviewFlag("transfersMock")) return null;
  const peer = {
    peer_id_hex: "a1b2c3d4e5f60718293a4b5c6d7e8f90",
    display_name: "Home PC",
    paired_at_unix_s: 0,
    revoked: false,
  };
  const snapshot = createFallbackSnapshot();
  snapshot.config.machine_name = "Jones-PC";
  snapshot.peers = [peer];
  return {
    snapshot,
    metrics: [
      {
        peer_id_hex: peer.peer_id_hex,
        screen_number: 2,
        connected: true,
        rtt_ms: 4,
        motion_coalesced: 0,
        enter_acked: true,
        injection_failures: 0,
      },
    ] as LivePeerMetric[],
  };
}

/** Dev-only transfer activity preview (?transfersMock=1). */
function devTransfersMock(): QueuedTransfer[] {
  if (!devPreviewFlag("transfersMock")) return [];
  return [
    { id: "mock-1", name: "design-assets.zip", sizeBytes: 48_200_000, target: "Home PC", progress: 72, status: "queued", bytesDone: 34_704_000, speedBps: 8_400_000 },
    { id: "mock-2", name: "invoice-q4.pdf", sizeBytes: 312_000, target: "Home PC", progress: 100, status: "verified" },
  ];
}

function formatOwnPlatform(os: string): string {
  const known: Record<string, string> = {
    windows: "Windows",
    macos: "macOS",
    darwin: "macOS",
    linux: "Linux",
  };
  return known[os.toLowerCase()] ?? (os ? os[0]?.toUpperCase() + os.slice(1) : "");
}

export function App() {
  // Standalone desktop-wide Identify overlay window mode (?identify=N&name=...)
  const overlayParams =
    typeof window !== "undefined" ? new URLSearchParams(window.location.search) : null;
  // Drift Island mascot pill overlay (?island=1), opened by the
  // backend top-centre, transparent and non-focusable.
  if (overlayParams?.get("island") === "1") {
    return <DriftIsland />;
  }
  if (overlayParams?.get("quicknote") === "1") {
    return <QuickNote />;
  }
  if (overlayParams?.get("mascotReminder")) {
    return <MascotReminder />;
  }
  if (overlayParams?.get("approval") === "1") {
    return <ApprovalWindow />;
  }
  // Standalone QR-share approval window (?qrApproval=1), opened by
  // the backend when a device scans the QR share and waits.
  if (
    overlayParams?.get("qrApproval") === "1" ||
    devPreviewFlag("qrApprovalMock")
  ) {
    return <QrApprovalWindow />;
  }
  // Standalone crossing-animation window (?crossing=1&dir=right&name=Peer)
  if (overlayParams?.get("crossing") === "1") {
    return (
      <CrossingOverlay
        direction={overlayParams.get("dir")}
        peerName={overlayParams.get("name")}
        still={devPreviewFlag("still")}
      />
    );
  }
  const overlayIdentifyNum = overlayParams?.get("identify");
  if (overlayIdentifyNum) {
    const overlayName = overlayParams?.get("name") ?? "Driftpad";
    return (
      <IdentifyOverlay
        screenNumber={overlayIdentifyNum}
        machineName={overlayName}
        standalone
      />
    );
  }

  return <MainApp />;
}

function MainApp() {
  const clientMock = useMemo(devClientMock, []);
  const radarMock = useMemo(devRadarMock, []);
  const getConnectedMock = useMemo(devGetConnectedMock, []);
  const transfersSessionMock = useMemo(devTransfersSessionMock, []);
  const officeMock = useMemo(devOfficeMock, []);
  const devMock = clientMock ?? radarMock ?? getConnectedMock ?? transfersSessionMock ?? officeMock;
  const [isLoading, setIsLoading] = useState(true);
  const [snapshot, setSnapshot] = useState<UiSnapshotData>(
    () => devMock?.snapshot ?? createFallbackSnapshot(),
  );
  const [discoveredPeers, setDiscoveredPeers] = useState<DiscoveredLanPeer[]>(radarMock?.discovered ?? []);
  const [liveMetrics, setLiveMetrics] = useState<LivePeerMetric[]>(devMock?.metrics ?? []);
  const [screenPreviews, setScreenPreviews] = useState<PeerPreviews[]>([]);
  const [transfersPaused, setTransfersPausedState] = useState(false);
  const [activeTab, setActiveTab] = useState<ActiveTab>(() => {
    // Dev preview deep-link (?tab=transfers) for screenshots.
    const tab = import.meta.env.DEV
      ? new URLSearchParams(window.location.search).get("tab")
      : null;
    if (tab === "office") return "workdesk"; // pre-rename deep-link alias
    return tab === "arrange" || tab === "transfers" || tab === "settings" || tab === "workdesk" || tab === "chat" || tab === "people" ? tab : "home";
  });
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  // Channel Chat should open (set from People / island), consumed once.
  const [chatChannel, setChatChannel] = useState<string | null>(null);
  const openChat = useCallback((channel?: string) => {
    if (channel) setChatChannel(channel);
    setActiveTab("chat");
  }, []);
  // Island tabs navigate the main window to the named page.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void import("@tauri-apps/api/event")
      .then(({ listen }) => listen<string>("driftpad://open-tab", (e) => {
        const tab = e.payload;
        if (tab === "home" || tab === "chat" || tab === "people" || tab === "workdesk" || tab === "transfers" || tab === "settings") {
          setActiveTab(tab);
        }
      }))
      .then((fn) => { unlisten = fn; })
      .catch(() => {});
    return () => unlisten?.();
  }, []);
  const [transfers, setTransfers] = useState<QueuedTransfer[]>(() => devTransfersMock());
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  // Command palette (Ctrl+K / Cmd+K); ?palette=1 auto-opens it in dev
  // so it can be screenshotted with the radar mock.
  const [paletteOpen, setPaletteOpen] = useState(() => devPreviewFlag("palette"));
  const [qrShareOpen, setQrShareOpen] = useState(
    () => devPreviewFlag("qrMock") || devPreviewFlag("qrSetupMock"),
  );
  // Files chosen in Transfers' share-choice popup, prefilled into
  // the QR modal; empty when opened from the palette / header.
  const [qrSharePaths, setQrSharePaths] = useState<string[]>([]);
  // A My-shares item preselected by its QR button when its local
  // path is not available to the UI (name only; pick it in setup).
  const [qrPreselectedName, setQrPreselectedName] = useState<
    string | undefined
  >(undefined);
  const [qrRemoteItem, setQrRemoteItem] = useState<QrRemoteItem | undefined>(
    undefined,
  );
  const openQrShare = useCallback(
    (paths?: string[], preselectedName?: string) => {
      setQrSharePaths(paths ?? []);
      setQrPreselectedName(preselectedName);
      setQrRemoteItem(undefined);
      setQrShareOpen(true);
    },
    [],
  );
  const openQrShareRemote = useCallback((remote: QrRemoteItem) => {
    setQrSharePaths([]);
    setQrPreselectedName(undefined);
    setQrRemoteItem(remote);
    setQrShareOpen(true);
  }, []);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "k") {
        e.preventDefault();
        if (!e.repeat) setPaletteOpen((prev) => !prev);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  const [pendingPairing, setPendingPairing] = useState<PendingPairingRequest | null>(() =>
    devPreviewFlag("pairingMock")
      ? {
          id: 0,
          peer_name: "Studio Laptop",
          fingerprint_hex: "",
          remote_address: "192.168.1.42:24800",
          confirmation_code: "418 207",
          expires_at_unix_s: Math.floor(Date.now() / 1000) + 30,
          kind: "pairing",
        }
      : null,
  );
  // Discover mode (Connect / Get connected), persisted locally; a live
  // session overrides it in HomePage. Dev ?mode= forces it for previews.
  const [discoverMode, setDiscoverMode] = useState<DiscoverMode>(() => {
    const devMode = import.meta.env.DEV
      ? new URLSearchParams(window.location.search).get("mode")
      : null;
    return devMode ? parseDiscoverMode(devMode) : loadDiscoverMode();
  });
  const changeDiscoverMode = useCallback((next: DiscoverMode) => {
    setDiscoverMode(next);
    storeDiscoverMode(next);
    // Best-effort: backend stores/advertises it; old backends ignore.
    void pushDiscoverMode(next);
  }, []);
  // Push the stored mode once on startup so the backend snapshot and
  // discovery beacon match the UI even before the user toggles.
  useEffect(() => {
    void pushDiscoverMode(loadDiscoverMode());
  }, []);
  // Config editing/persistence bookkeeping (see updateConfig/mergeSnapshot).
  const configRef = useRef<DaemonPersistentConfig>(snapshot.config);
  const lastConfigEditRef = useRef(0);
  // Last local desk drag/nudge, separately from settings edits: a
  // layout synced from the peer must not fight an in-progress drag,
  // but a settings edit must not block it either.
  const lastDeskEditRef = useRef(0);
  const persistTimerRef = useRef<number | undefined>(undefined);
  const hydratedRef = useRef(false);
  // Transfer-progress coalescing: the backend emits per chunk, but
  // the UI shows an integer percent, so non-terminal updates are
  // applied at most ~5x/s per transfer (terminal states always).
  const transferProgressAtRef = useRef(new Map<string, number>());
  const transferFailedToastedRef = useRef(new Set<string>());

  const dismissToast = useCallback((id: string) => {
    setToasts((prev) => prev.filter((item) => item.id !== id));
  }, []);

  const pushToast = useCallback((kind: ToastKind, title: string, message?: string) => {
    const id = `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
    setToasts((prev) => [{ id, kind, title, message }, ...prev].slice(0, 4));
    window.setTimeout(() => {
      setToasts((prev) => prev.filter((item) => item.id !== id));
    }, 5000);
  }, []);

  /**
   * Merges a polled snapshot with local state. Backend-owned fields
   * (peers, role, listener status, which monitors exist) always refresh
   * — the old poll discarded the whole polled config, so a peer that
   * connected to us, a role change, or newly registered peer monitors
   * never appeared. Locally arranged desk positions and just-edited
   * settings win over the poll so an in-flight save is not reverted.
   */
  const mergeSnapshot = useCallback((prev: UiSnapshotData, loaded: UiSnapshotData) => {
    if (!hydratedRef.current) {
      configRef.current = loaded.config;
      return loaded;
    }
    const recentlyEdited = Date.now() - lastConfigEditRef.current < 4000;
    // Desk live sync: a changed layout stamp means the backend layout
    // is newer than the one on screen (synced from the connected
    // computer, or our own saved edit) and its positions win — unless
    // the user is dragging right now, in which case keep the local
    // positions and the old stamp so a later poll retries adoption
    // (the drag's own save bumps the stamp past the peer's anyway).
    const prevStamp = prev.config.desk_layout_stamp;
    const loadedStamp = loaded.config.desk_layout_stamp;
    const stampChanged =
      (prevStamp?.updated_at_unix_ms ?? 0) !== (loadedStamp?.updated_at_unix_ms ?? 0) ||
      (prevStamp?.origin_peer_id_hex ?? "") !== (loadedStamp?.origin_peer_id_hex ?? "") ||
      (prevStamp?.seq ?? 0) !== (loadedStamp?.seq ?? 0);
    const deskRecentlyEdited = Date.now() - lastDeskEditRef.current < 1500;
    const backendPositionsWin = stampChanged && !deskRecentlyEdited;
    const mergedConfig: DaemonPersistentConfig = {
      ...loaded.config,
      machine_name: recentlyEdited ? prev.config.machine_name : loaded.config.machine_name,
      settings: recentlyEdited ? prev.config.settings : loaded.config.settings,
      desk_monitors: mergeDeskMonitors(
        prev.config.desk_monitors,
        loaded.config.desk_monitors,
        backendPositionsWin,
      ),
      desk_layout_stamp:
        stampChanged && deskRecentlyEdited ? prevStamp : loadedStamp,
    };
    configRef.current = mergedConfig;
    const merged = { ...loaded, config: mergedConfig };
    // Health uptime/input counters tick on every poll; they are only
    // shown as a doctor line in Settings, so they must not force a
    // whole-app re-render every 1.5s while idle. Everything else
    // (incl. health.paired_peers/quic_listening) still refreshes.
    const stripVolatileHealth = (snap: UiSnapshotData) => ({
      ...snap,
      health: {
        ...snap.health,
        uptime_secs: 0,
        input_motion_datagrams: 0,
        input_key_events: 0,
        input_button_events: 0,
        input_control_messages: 0,
      },
    });
    return polledJsonEqual(stripVolatileHealth(prev), stripVolatileHealth(merged))
      ? prev
      : merged;
  }, []);

  // Preview thumbnails change at most every 15s by design; poll
  // them on their own slow cadence instead of the 1.5s snapshot
  // loop (history payloads are comparatively large).
  useEffect(() => {
    let active = true;
    const load = () => {
      if (document.hidden) return;
      void fetchScreenPreviews().then((previews) => {
        if (active) {
          setScreenPreviews((prev) =>
            polledJsonEqual(prev, previews) ? prev : previews,
          );
        }
      });
    };
    load();
    const id = window.setInterval(load, 10_000);
    return () => {
      active = false;
      window.clearInterval(id);
    };
  }, []);

  const refreshSnapshot = useCallback(async () => {
    const loaded = await fetchUiSnapshot();
    setSnapshot((prev) => mergeSnapshot(prev, loaded));
  }, [mergeSnapshot]);

  useEffect(() => {
    let active = true;
    const minDelay = new Promise((resolve) => window.setTimeout(resolve, 350));
    void Promise.all([
      fetchUiSnapshot(),
      fetchDiscoveredLanPeers(),
      fetchLivePeerMetrics(),
      fetchPendingPairingRequest(),
      minDelay,
    ]).then(([loaded, nearby, metrics, pending]) => {
      if (!active) return;
      if (!devMock) {
        setSnapshot(loaded);
        configRef.current = loaded.config;
        setDiscoveredPeers(nearby);
        setLiveMetrics(metrics);
      }
      hydratedRef.current = true;
      if (pending !== undefined && !devPreviewFlag("pairingMock")) {
        setPendingPairing(pending);
      }
      setIsLoading(false);
      if (loaded.quic_error) {
        pushToast("error", "QUIC listener error", loaded.quic_error);
        pushAlert("Connection error", loaded.quic_error, { kind: "system", refId: `quic:${loaded.quic_error}` });
      }
    });

    // One tick at a time: a slow invoke must not stack overlapping
    // polls whose replies can land out of order and resurrect stale
    // state. While the window is hidden only the pairing poll runs
    // (an approval request still has to flash the taskbar within its
    // 30s window); radar/snapshot/metrics are invisible then and
    // refresh on the first tick after the window returns.
    let pollInFlight = false;
    const pollId = window.setInterval(() => {
      if (pollInFlight) return;
      pollInFlight = true;
      const jobs: Promise<unknown>[] = [
        fetchPendingPairingRequest().then((req) => {
          // undefined = transient invoke failure: keep showing the modal.
          if (active && req !== undefined && !devPreviewFlag("pairingMock")) {
            setPendingPairing((prev) => (polledJsonEqual(prev, req) ? prev : req));
          }
        }),
      ];
      // Refresh the snapshot too, so inbound pairings/connections show up on
      // the home radar (trusted-peer names, own status) without a manual action.
      if (!devMock && !document.hidden) {
        jobs.push(
          fetchUiSnapshot().then((loaded) => {
            if (active) setSnapshot((prev) => mergeSnapshot(prev, loaded));
          }),
          fetchDiscoveredLanPeers().then((nearby) => {
            if (active) {
              setDiscoveredPeers((prev) => (polledJsonEqual(prev, nearby) ? prev : nearby));
            }
          }),
          fetchLivePeerMetrics().then((metrics) => {
            if (!active) return;
            // Diagnostic counters (motion coalescing, key capture,
            // injection failures) change constantly during a session
            // and are not displayed; only identity/connected/rtt and
            // direction drive the UI, so they alone decide freshness.
            const stripDiagnostics = (list: LivePeerMetric[]) =>
              list.map((m) => ({
                ...m,
                motion_coalesced: 0,
                enter_acked: true,
                injection_failures: 0,
                keys_captured_raw: 0,
                keys_deduped: 0,
                suppression_active: false,
                cursor_clipped: false,
                foreground_is_own_process: false,
              }));
            setLiveMetrics((prev) =>
              polledJsonEqual(stripDiagnostics(prev), stripDiagnostics(metrics))
                ? prev
                : metrics,
            );
          }),
        );
      }
      void Promise.allSettled(jobs).finally(() => {
        pollInFlight = false;
      });
    }, 1500);

    let unlistenTransfer: (() => void) | undefined;
    void subscribeTransferProgress((ev: TransferProgressEvent) => {
      const terminal =
        ev.status === "verified" || ev.status === "failed" || ev.status === "paused";
      const appliedAt = Date.now();
      if (!terminal && appliedAt - (transferProgressAtRef.current.get(ev.id) ?? 0) < 200) {
        return;
      }
      transferProgressAtRef.current.set(ev.id, appliedAt);
      if (transferProgressAtRef.current.size > 256) {
        // Bound the bookkeeping on very long sessions.
        for (const stale of [...transferProgressAtRef.current.keys()].slice(0, 128)) {
          transferProgressAtRef.current.delete(stale);
        }
      }
      if (ev.status === "failed") {
        if (!transferFailedToastedRef.current.has(ev.id)) {
          transferFailedToastedRef.current.add(ev.id);
          pushToast("error", "File transfer failed", `${ev.file_name} could not be transferred.`);
          pushAlert("File transfer failed", `${ev.file_name} could not be transferred.`, { kind: "system" });
        }
      } else {
        transferFailedToastedRef.current.delete(ev.id);
      }
      setTransfers((prev) => {
        const status: QueuedTransfer["status"] =
          ev.status === "verified"
            ? "verified"
            : ev.status === "failed"
              ? "failed"
              : ev.status === "paused"
                ? "paused"
                : "queued";
        // Unknown total (0) while transferring is 0%, not 100%; clamp
        // overshoot so progressbar aria values stay in range.
        const pct =
          status === "verified"
            ? 100
            : ev.total_bytes > 0
              ? Math.min(100, Math.max(0, Math.round((ev.bytes_done * 100) / ev.total_bytes)))
              : 0;
        const idx = prev.findIndex((tItem) => tItem.id === ev.id);
        const before = idx >= 0 ? prev[idx] : undefined;
        if (
          before &&
          before.progress === pct &&
          before.status === status &&
          before.bytesDone === ev.bytes_done &&
          before.name === ev.file_name &&
          before.target === ev.target &&
          before.sizeBytes === ev.total_bytes
        ) {
          return prev;
        }
        const nowMs = Date.now();
        const updated: QueuedTransfer = {
          id: ev.id,
          name: ev.file_name,
          sizeBytes: ev.total_bytes,
          target: ev.target,
          progress: pct,
          status,
          bytesDone: ev.bytes_done,
          speedBps:
            status === "queued"
              ? estimateSpeedBps(
                  before?.bytesDone !== undefined && before.updatedAtMs !== undefined
                    ? {
                        bytesDone: before.bytesDone,
                        atMs: before.updatedAtMs,
                        speedBps: before.speedBps,
                      }
                    : undefined,
                  ev.bytes_done,
                  nowMs,
                )
              : undefined,
          updatedAtMs: nowMs,
        };
        if (idx >= 0) {
          const copy = [...prev];
          copy[idx] = updated;
          return copy;
        }
        // Bound session history; backend history covers the rest.
        return [updated, ...prev].slice(0, 50);
      });
    }).then((fn) => {
      // Unmounted (or StrictMode-remounted) before listen() resolved:
      // remove the listener immediately instead of leaking it.
      if (!active) fn();
      else unlistenTransfer = fn;
    });

    return () => {
      active = false;
      window.clearInterval(pollId);
      if (unlistenTransfer) unlistenTransfer();
    };
  }, [pushToast, mergeSnapshot, devMock]);

  const copyText = async (key: string, value: string): Promise<boolean> => {
    if (typeof navigator === "undefined" || !navigator.clipboard) {
      pushToast("warn", "Copy unavailable", value);
      return false;
    }
    try {
      await navigator.clipboard.writeText(value);
      setCopiedKey(key);
      window.setTimeout(() => setCopiedKey((prev) => (prev === key ? null : prev)), 1500);
      return true;
    } catch {
      pushToast("warn", "Copy failed", value);
      return false;
    }
  };

  const triggerIdentify = () => {
    void triggerIdentifyBroadcast();
  };

  // Flash taskbar / bounce dock for an approval request (30s to
  // answer) unless the user turned connection notifications off.
  const notificationsEnabled =
    snapshot.config.settings.connection_request_notifications ?? true;
  const pendingPairingId = pendingPairing?.id;
  useEffect(() => {
    if (pendingPairingId !== undefined && notificationsEnabled) {
      void requestConnectionAttention();
    }
  }, [pendingPairingId, notificationsEnabled]);

  /**
   * Applies a config edit locally and persists it via save_ui_config.
   * Saves are debounced: dragging a monitor on the Arrange Desk page fires an
   * edit per pointer-move, and each save rewrites config.json on disk.
   * Arrange Desk drag-end / keyboard nudges call flushConfigPersist for an
   * immediate, exact save of the final arrangement.
   */
  const persistConfigSoon = useCallback(
    (config: DaemonPersistentConfig) => {
      window.clearTimeout(persistTimerRef.current);
      persistTimerRef.current = window.setTimeout(() => {
        void persistUiConfig(config).catch((err: unknown) => {
          pushToast(
            "error",
            "Could not save settings",
            err instanceof Error ? err.message : "The configuration was not persisted.",
          );
        });
      }, 400);
    },
    [pushToast],
  );

  const flushConfigPersist = useCallback(() => {
    window.clearTimeout(persistTimerRef.current);
    void persistUiConfig(configRef.current).catch((err: unknown) => {
      pushToast(
        "error",
        "Could not save arrangement",
        err instanceof Error ? err.message : "The configuration was not persisted.",
      );
    });
  }, [pushToast]);

  const updateConfig = (updater: (prev: DaemonPersistentConfig) => DaemonPersistentConfig) => {
    const nextConfig = updater(configRef.current);
    configRef.current = nextConfig;
    lastConfigEditRef.current = Date.now();
    setSnapshot((prev) => ({ ...prev, config: nextConfig }));
    persistConfigSoon(nextConfig);
  };

  const session = useMemo(
    () =>
      deriveSessionRole({
        configRole: snapshot.config.role,
        peers: snapshot.peers,
        metrics: liveMetrics,
        discovered: discoveredPeers,
      }),
    [snapshot.config.role, snapshot.peers, liveMetrics, discoveredPeers],
  );
  const deviceCount = useMemo(
    () =>
      buildRadarPeers({
        discovered: discoveredPeers,
        trusted: snapshot.peers,
        metrics: liveMetrics,
      }).length,
    [discoveredPeers, snapshot.peers, liveMetrics],
  );

  // Shared by the pages and the command palette so both paths
  // behave (and toast) identically.
  const handleConnect = async (num: string, ip?: string) => {
    const msg = await connectByConnectionNumber(num, ip);
    await refreshSnapshot();
    setLiveMetrics(await fetchLivePeerMetrics());
    return msg;
  };
  const handleDisconnectPeer = async (peerIdHex: string) => {
    try {
      await disconnectPeer(peerIdHex);
      await refreshSnapshot();
      setLiveMetrics(await fetchLivePeerMetrics());
      pushToast("info", "Disconnected");
    } catch (err) {
      pushToast(
        "error",
        "Disconnect failed",
        err instanceof Error ? err.message : "The action did not complete.",
      );
      throw err;
    }
  };
  const handleReturnLocal = () => {
    void panicRelease()
      .then(() =>
        pushToast(
          "info",
          "Control returned locally",
          "All remote keys and buttons were released.",
        ),
      )
      .catch((err: unknown) =>
        pushToast(
          "error",
          "Return local failed",
          err instanceof Error ? err.message : "Could not release remote control.",
        ),
      );
  };
  const handleToggleTransfersPause = async () => {
    const next = !transfersPaused;
    setTransfersPausedState(next);
    try {
      await setTransfersPaused(next);
      pushToast("info", next ? "Transfers paused" : "Transfers resumed");
    } catch (err) {
      setTransfersPausedState(!next);
      pushToast(
        "error",
        next ? "Could not pause transfers" : "Could not resume transfers",
        err instanceof Error ? err.message : "The action did not complete.",
      );
    }
  };

  if (isLoading) {
    return <SplashScreen />;
  }

  const liveConnectedCount = liveMetrics.filter((m) => m.connected).length;
  const peerNames = (peers: typeof session.controlling) =>
    peers
      .map((peer) => (peer.connected ? peer.name : `${peer.name} (reconnecting)`))
      .join(", ");
  const sessionParts = [
    ...(session.controlledBy.length > 0
      ? [`${t("home.connectedTo")} ${peerNames(session.controlledBy)}`]
      : []),
    ...(session.controlling.length > 0
      ? [`${t("home.controlling")} ${peerNames(session.controlling)}`]
      : []),
  ];

  const crossingAnimationEnabled =
    snapshot.config.settings.crossing_animation_enabled ?? true;
  const connectedDigits = new Set(
    liveMetrics
      .filter((m) => m.connected)
      .map((m) => peerIdHexToConnectionNumber(m.peer_id_hex).replace(/\D/g, ""))
      .filter(Boolean),
  );
  const connectedSessionPeers = [
    ...new Map(
      [
        ...session.controlling.map((peer) => ({ peer, hint: "Controlling" })),
        ...session.controlledBy.map((peer) => ({ peer, hint: "Controlled by" })),
      ]
        .filter(({ peer }) => peer.connected)
        .map((entry) => [entry.peer.peerIdHex, entry] as const),
    ).values(),
  ];
  const paletteActions: PaletteAction[] = [
    {
      id: "go-home",
      title: "Go to Home",
      keywords: "radar devices connect",
      icon: <HomeIcon size={15} />,
      run: () => setActiveTab("home"),
    },
    {
      id: "go-arrange",
      title: "Go to Arrange Desk",
      keywords: "monitors layout screens position",
      icon: <DeskIcon size={15} />,
      run: () => setActiveTab("arrange"),
    },
    {
      id: "go-transfers",
      title: "Go to Transfers",
      keywords: "files shares downloads",
      icon: <TransferIcon size={15} />,
      run: () => setActiveTab("transfers"),
    },
    {
      id: "go-settings",
      title: "Go to Settings",
      keywords: "preferences options",
      icon: <SettingsIcon size={15} />,
      run: () => setActiveTab("settings"),
    },
    {
      id: "identify",
      title: "Identify screens",
      hint: "Show screen numbers",
      keywords: "flash numbers displays",
      icon: <MonitorBadgeIcon size={15} />,
      run: triggerIdentify,
    },
    {
      id: "return-local",
      title: "Return control to this computer",
      hint: snapshot.config.settings.panic_hotkey,
      keywords: "panic release local cursor keyboard",
      icon: <ReturnHomeIcon size={15} />,
      run: handleReturnLocal,
    },
    {
      id: "toggle-transfers-pause",
      title: transfersPaused ? "Resume transfers" : "Pause transfers",
      keywords: "files download upload hold",
      icon: <TransferIcon size={15} />,
      run: () => void handleToggleTransfersPause(),
    },
    {
      id: "share-qr",
      title: "Share files by QR",
      keywords: "phone wifi link download send",
      icon: <QrIcon size={15} />,
      run: () => openQrShare(),
    },
    ...discoveredPeers.map((peer): PaletteAction => {
      const alreadyConnected = connectedDigits.has(peer.connection_digits);
      return {
        id: `connect-${peer.connection_digits}`,
        title: `Connect to ${peer.display_name}`,
        hint: alreadyConnected
          ? "Connected"
          : peer.busy
            ? "Busy"
            : peer.connection_number,
        keywords: `device ${peer.lan_address}`,
        icon: <ComputerIcon size={15} />,
        disabled: alreadyConnected || Boolean(peer.busy),
        run: () => {
          void handleConnect(peer.connection_number, peer.lan_address)
            .then((msg) => pushToast("ok", "Connected", msg))
            .catch((err: unknown) =>
              pushToast(
                "error",
                "Connection failed",
                err instanceof Error ? err.message : "Could not reach remote computer.",
              ),
            );
        },
      };
    }),
    ...connectedSessionPeers.map(({ peer, hint }): PaletteAction => ({
      id: `disconnect-${peer.peerIdHex}`,
      title: `Disconnect ${peer.name}`,
      hint,
      keywords: "device session end",
      icon: <ComputerIcon size={15} />,
      // handleDisconnectPeer already toasts on failure.
      run: () => void handleDisconnectPeer(peer.peerIdHex).catch(() => {}),
    })),
    {
      id: "toggle-crossing-animation",
      title: crossingAnimationEnabled
        ? "Turn off crossing animation"
        : "Turn on crossing animation",
      hint: crossingAnimationEnabled ? "On" : "Off",
      keywords: "mascot slide drift screen edge",
      icon: <CursorSwitchIcon size={15} />,
      run: () =>
        updateConfig((cfg) => ({
          ...cfg,
          settings: {
            ...cfg.settings,
            crossing_animation_enabled: !crossingAnimationEnabled,
          },
        })),
    },
    {
      id: "copy-connection-number",
      title: "Copy connection number",
      hint: snapshot.connection_number,
      keywords: "my number share pair",
      icon: <CopyIcon size={15} />,
      run: () => {
        void copyText("conn", snapshot.connection_number).then((ok) => {
          if (ok) pushToast("info", "Connection number copied", snapshot.connection_number);
        });
      },
    },
  ];
  const paletteShortcutHint =
    typeof navigator !== "undefined" && /mac/i.test(navigator.platform) ? "⌘K" : "Ctrl K";

  return (
    <div className="dp-shell">
      <AppSidebar
        activeTab={activeTab}
        onTabChange={setActiveTab}
        deviceCount={deviceCount}
        quicListening={snapshot.quic_listening}
        lanAddress={snapshot.local_lan_address}
        ownName={snapshot.config.machine_name}
        ownPlatform={formatOwnPlatform(snapshot.platform_report.os)}
        connectionNumber={snapshot.connection_number}
        ownNumberCopied={copiedKey === "conn"}
        onCopyOwnNumber={() => copyText("conn", snapshot.connection_number)}
        version={snapshot.version}
      />

      <div className="dp-shell-main">
      <div className="dp-topbar">
        <span className="dp-topbar-status">
          <span
            className={`dp-status-dot ${snapshot.quic_listening ? "dp-status-dot--on" : "dp-status-dot--off"}`}
            aria-hidden="true"
          />
          {sessionParts.length > 0
            ? sessionParts.join(" · ")
            : snapshot.quic_listening
              ? t("home.ready")
              : t("status.offline")}
        </span>
        <div className="dp-topbar-actions">
          <button
            type="button"
            className="dp-palette-trigger"
            title={`Search actions (${paletteShortcutHint})`}
            aria-label={`Search actions (${paletteShortcutHint})`}
            onClick={() => setPaletteOpen(true)}
          >
            <SearchIcon size={13} />
            <span>Search actions</span>
            <kbd className="dp-kbd">{paletteShortcutHint}</kbd>
          </button>
          <button
            type="button"
            className="dp-toolbar-btn"
            title="Show screen numbers on every connected display"
            onClick={triggerIdentify}
          >
            <MonitorBadgeIcon size={14} />
            <span>{t("action.identify")}</span>
          </button>
          <button
            type="button"
            className="dp-toolbar-btn"
            title={`Return cursor and keyboard to this computer (${snapshot.config.settings.panic_hotkey})`}
            onClick={handleReturnLocal}
          >
            <ReturnHomeIcon size={14} />
            <span>{t("action.panicRelease")}</span>
          </button>
          <NotificationsSidebar onOpenTab={setActiveTab} onOpenChat={openChat} pendingRequests={pendingPairing ? 1 : 0} />
          <ProfileMenu snapshot={snapshot} onUpdateConfig={updateConfig} />
        </div>
      </div>

      {/* Startup update check: silent when up to date/offline,
          dismissible, and only rendered after the snapshot loaded
          (isLoading gate above) so it checks exactly once with the
          real version/channel. Settings keeps the manual check. */}
      <UpdateBanner
        currentVersion={snapshot.version}
        updateChannel={snapshot.config.settings.update_channel}
      />

      <ToastStack toasts={toasts} onDismiss={dismissToast} />

      <CommandPalette
        open={paletteOpen}
        actions={paletteActions}
        onClose={() => setPaletteOpen(false)}
      />
      {qrShareOpen && (
        <QrShareModal
          onClose={() => setQrShareOpen(false)}
          onToast={pushToast}
          initialPaths={qrSharePaths}
          preselectedName={qrPreselectedName}
          remoteItem={qrRemoteItem}
          settings={{
            pinRequired:
              snapshot.config.settings.qr_share_pin_required ?? false,
            uploadEnabled:
              snapshot.config.settings.qr_share_upload_enabled ?? true,
            expiryMinutes:
              snapshot.config.settings.qr_share_expiry_minutes ?? 10,
            approvalRequired:
              snapshot.config.settings.qr_share_approval_required ?? true,
          }}
        />
      )}

      {/* Approval requests open in their own always-on-top window
          (backend-managed), so they show even when this window is
          minimised or hidden to the tray. */}

      <div className="dp-main-scroll">
        {activeTab === "home" && (
          <HomePage
            snapshot={snapshot}
            discoveredPeers={discoveredPeers}
            liveMetrics={liveMetrics}
            screenPreviews={screenPreviews}
            copiedKey={copiedKey}
            onCopy={copyText}
            onConnect={handleConnect}
            onArrange={() => setActiveTab("arrange")}
            onDisconnectPeer={handleDisconnectPeer}
            onRevokePeer={async (peerIdHex) => {
              try {
                await revokePeer(peerIdHex);
                await refreshSnapshot();
                setLiveMetrics(await fetchLivePeerMetrics());
                pushToast("warn", "Device revoked");
              } catch (err) {
                pushToast(
                  "error",
                  "Revoke failed",
                  err instanceof Error ? err.message : "The action did not complete.",
                );
                throw err;
              }
            }}
            onDeletePeer={async (peerIdHex) => {
              try {
                await deletePeer(peerIdHex);
                await refreshSnapshot();
                setLiveMetrics(await fetchLivePeerMetrics());
                pushToast("info", "Device removed");
              } catch (err) {
                pushToast(
                  "error",
                  "Remove failed",
                  err instanceof Error ? err.message : "The action did not complete.",
                );
                throw err;
              }
            }}
            onToast={pushToast}
            mode={discoverMode}
            onModeChange={changeDiscoverMode}
          />
        )}

        {activeTab === "arrange" && (
          <DeskPage
            monitors={snapshot.config.desk_monitors}
            screenPreviews={screenPreviews}
            connectedPeerIds={liveMetrics
              .filter((m) => m.connected)
              .map((m) => m.peer_id_hex)}
            onGoHome={() => setActiveTab("home")}
            onMonitorsChange={(next) => {
              lastDeskEditRef.current = Date.now();
              updateConfig((cfg) => ({ ...cfg, desk_monitors: next }));
            }}
            onMonitorsCommit={flushConfigPersist}
            onIdentify={triggerIdentify}
          />
        )}

        {activeTab === "transfers" && (
          <TransfersPage
            session={session}
            peers={snapshot.peers}
            liveMetrics={liveMetrics}
            transfers={transfers}
            transfersPaused={transfersPaused}
            onSendPaths={(peerIdHex, paths) => sendPathsToPeer(peerIdHex, paths)}
            onTogglePauseAll={handleToggleTransfersPause}
            onShareQr={openQrShare}
            onShareQrRemote={openQrShareRemote}
            qrShareEnabled={snapshot.config.settings.qr_share_enabled ?? true}
            onGoHome={() => setActiveTab("home")}
            onToast={pushToast}
          />
        )}

        {activeTab === "chat" && (
          <ChatPage snapshot={snapshot} liveMetrics={liveMetrics} onToast={pushToast}
            initialChannel={chatChannel} onChannelConsumed={() => setChatChannel(null)} />
        )}
        {activeTab === "people" && (
          <PeoplePage snapshot={snapshot} liveMetrics={liveMetrics} onUpdateConfig={updateConfig} onToast={pushToast}
            onOpenChat={openChat} onAddFriend={() => setActiveTab("home")}
            pendingPairing={pendingPairing}
            onConnectPeer={(peerIdHex) => {
              // Chat channel only — never a control approval prompt.
              void connectWorkdeskPeer(peerIdHex)
                .then((msg) => pushToast("info", "Work Desk", msg))
                .catch((err) => pushToast("warn", "Connect for chat", String(err)));
            }} />
        )}
        {activeTab === "workdesk" && (
          <WorkDeskPage
            snapshot={snapshot}
            liveMetrics={liveMetrics}
            onUpdateConfig={updateConfig}
            onToast={pushToast}
          />
        )}

        {activeTab === "settings" && (
          <SettingsPage
            snapshot={snapshot}
            copiedKey={copiedKey}
            onCopy={copyText}
            onUpdateConfig={updateConfig}
          />
        )}
      </div>

      <OfficeEngine snapshot={snapshot} liveMetrics={liveMetrics} activeTab={activeTab} onToast={pushToast} />
      <StatusBar
        quicListening={snapshot.quic_listening}
        lanAddress={snapshot.local_lan_address}
        connectionNumber={snapshot.connection_number}
        activePeerCount={liveConnectedCount}
        sessionLabel={
          sessionParts.length > 0
            ? sessionParts.join(" · ") +
              (session.controlledBy.length > 0 && session.controlling.length === 0
                ? " (controlled)"
                : "")
            : undefined
        }
        panicHotkey={snapshot.config.settings.panic_hotkey}
        version={snapshot.version}
      />
      </div>
    </div>
  );
}
