import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AppSidebar, type ActiveTab } from "./components/shell/AppSidebar";
import { MonitorBadgeIcon, ReturnHomeIcon } from "./components/ui/Icons";
import { IdentifyOverlay } from "./components/shell/IdentifyOverlay";
import { SplashScreen } from "./components/shell/SplashScreen";
import { StatusBar } from "./components/shell/StatusBar";
import { ActionButton } from "./components/ui/ActionButton";
import { Mascot, MASCOT_SIZE } from "./components/ui/Mascot";
import { ToastStack, type ToastItem, type ToastKind } from "./components/ui/ToastStack";
import { UpdateBanner } from "./components/UpdateBanner";
import {
  connectByConnectionNumber,
  createFallbackSnapshot,
  deletePeer,
  disconnectPeer,
  fetchDiscoveredLanPeers,
  fetchLivePeerMetrics,
  fetchPendingPairingRequest,
  estimateSpeedBps,
  fetchUiSnapshot,
  isSessionRequest,
  loadFileAccessByDefault,
  panicRelease,
  peerIdHexToConnectionNumber,
  persistUiConfig,
  polledJsonEqual,
  requestConnectionAttention,
  respondToPairingRequest,
  revokePeer,
  sendPathsToPeer,
  setDiscoverMode as pushDiscoverMode,
  setTransfersPaused,
  subscribeTransferProgress,
  triggerIdentifyBroadcast,
  type DaemonPersistentConfig,
  type DiscoveredLanPeer,
  type LivePeerMetric,
  type PendingPairingRequest,
  type TransferProgressEvent,
  type UiSnapshotData,
} from "./daemonClient";
import { DeskPage } from "./pages/DeskPage";
import { HomePage } from "./pages/HomePage";
import { SettingsPage } from "./pages/SettingsPage";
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
  const devMock = clientMock ?? radarMock ?? getConnectedMock ?? transfersSessionMock;
  const [isLoading, setIsLoading] = useState(true);
  const [snapshot, setSnapshot] = useState<UiSnapshotData>(
    () => devMock?.snapshot ?? createFallbackSnapshot(),
  );
  const [discoveredPeers, setDiscoveredPeers] = useState<DiscoveredLanPeer[]>(radarMock?.discovered ?? []);
  const [liveMetrics, setLiveMetrics] = useState<LivePeerMetric[]>(devMock?.metrics ?? []);
  const [transfersPaused, setTransfersPausedState] = useState(false);
  const [activeTab, setActiveTab] = useState<ActiveTab>(() => {
    // Dev preview deep-link (?tab=transfers) for screenshots.
    const tab = import.meta.env.DEV
      ? new URLSearchParams(window.location.search).get("tab")
      : null;
    return tab === "arrange" || tab === "transfers" || tab === "settings" ? tab : "home";
  });
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [transfers, setTransfers] = useState<QueuedTransfer[]>(() => devTransfersMock());
  const [toasts, setToasts] = useState<ToastItem[]>([]);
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
  const [pairingResponding, setPairingResponding] = useState(false);
  // Approval popup "Can access my shared files" checkbox, keyed by
  // request id so a new request never flashes (or submits) the
  // previous request's choice; unset = the backend's per-request
  // default (Settings default, or the peer's current permission on
  // a session re-approval).
  const [pairingFileAccessChoice, setPairingFileAccessChoice] = useState<{
    requestId: number;
    value: boolean;
  } | null>(null);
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
  const [pairingNowS, setPairingNowS] = useState(() => Math.floor(Date.now() / 1000));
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

  const copyText = (key: string, value: string) => {
    if (typeof navigator === "undefined" || !navigator.clipboard) {
      pushToast("warn", "Copy unavailable", value);
      return;
    }
    void navigator.clipboard
      .writeText(value)
      .then(() => {
        setCopiedKey(key);
        window.setTimeout(() => setCopiedKey((prev) => (prev === key ? null : prev)), 1500);
      })
      .catch(() => pushToast("warn", "Copy failed", value));
  };

  const triggerIdentify = () => {
    void triggerIdentifyBroadcast();
  };

  // Live countdown on the consent modal (request auto-rejects at expiry).
  useEffect(() => {
    if (!pendingPairing) return;
    setPairingNowS(Math.floor(Date.now() / 1000));
    const id = window.setInterval(
      () => setPairingNowS(Math.floor(Date.now() / 1000)),
      1000,
    );
    return () => window.clearInterval(id);
  }, [pendingPairing]);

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

  // The backend's per-request default wins: for a session
  // re-approval it is the peer's current permission, so a peer the
  // user previously unchecked stays unchecked. The Settings toggle
  // is only the fallback for old backends that send no default.
  const pairingFileAccess =
    pendingPairing && pairingFileAccessChoice?.requestId === pendingPairing.id
      ? pairingFileAccessChoice.value
      : (pendingPairing?.file_access_default ??
        loadFileAccessByDefault(snapshot.config.settings.default_file_access));
  const setPairingFileAccess = (value: boolean) => {
    if (pendingPairing) {
      setPairingFileAccessChoice({ requestId: pendingPairing.id, value });
    }
  };
  // Move focus into the approval dialog when it appears so keyboard
  // users land on it instead of the page behind it.
  const pairingDialogRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    if (pendingPairingId !== undefined && !isLoading) {
      pairingDialogRef.current?.focus();
    }
  }, [pendingPairingId, isLoading]);

  const respondToPendingPairing = async (accept: boolean) => {
    if (!pendingPairing || pairingResponding) return;
    const request = pendingPairing;
    setPairingResponding(true);
    try {
      const resolved = await respondToPairingRequest(
        request.id,
        accept,
        accept && pairingFileAccess,
      );
      // Only clear if this is still the request on screen; a newer
      // request that arrived while responding must stay visible.
      setPendingPairing((prev) => (prev?.id === request.id ? null : prev));
      if (!resolved) {
        // The 30s window closed (or it was already resolved) before the
        // click landed — never claim a pairing happened when it did not.
        pushToast(
          "warn",
          "Connection request expired",
          `Ask ${request.peer_name} to connect again.`,
        );
      } else if (accept) {
        pushToast("ok", "Connection accepted", `${request.peer_name} is now connected.`);
      } else {
        pushToast("warn", "Connection rejected");
      }
    } finally {
      setPairingResponding(false);
    }
  };

  // Escape rejects the consent prompt, like dismissing a system dialog.
  useEffect(() => {
    if (!pendingPairing) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") void respondToPendingPairing(false);
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
    // respondToPendingPairing reads current state; rebind per request.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingPairing, pairingResponding, pairingFileAccess]);

  /**
   * Applies a config edit locally and persists it via save_ui_config.
   * Saves are debounced: dragging a monitor on the Desk page fires an
   * edit per pointer-move, and each save rewrites config.json on disk.
   * Desk drag-end / keyboard nudges call flushConfigPersist for an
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
  const pairingSecondsLeft = pendingPairing
    ? Math.max(0, pendingPairing.expires_at_unix_s - pairingNowS)
    : 0;


  return (
    <div className="dp-shell">
      <AppSidebar
        activeTab={activeTab}
        onTabChange={setActiveTab}
        deviceCount={deviceCount}
        quicListening={snapshot.quic_listening}
        lanAddress={snapshot.local_lan_address}
        discoveryEnabled={snapshot.config.settings.lan_discovery_enabled}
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
            onClick={() => {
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
            }}
          >
            <ReturnHomeIcon size={14} />
            <span>{t("action.panicRelease")}</span>
          </button>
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

      {/* Approval modal everywhere: every page, every mode — including
          Get connected, which has no side requests panel/list. */}
      {pendingPairing && (
        <div className="dp-modal-backdrop">
          <div
            className="dp-modal"
            role="alertdialog"
            aria-modal="true"
            aria-label="Connection request"
            aria-describedby="dp-pairing-desc"
            tabIndex={-1}
            ref={pairingDialogRef}
          >
            <Mascot pose="approval" size={MASCOT_SIZE.modal} />
            <h2 className="dp-modal-title">{pendingPairing.peer_name} wants to connect</h2>
            <p className="dp-modal-sub" id="dp-pairing-desc">
              {isSessionRequest(pendingPairing)
                ? "This computer is already paired, but approval is required every time. It will control this computer's mouse and keyboard."
                : "This is a new computer. It will control this computer's mouse and keyboard."}
              {pendingPairing.remote_address && (
                <>
                  {" "}
                  From <span className="dp-mono">{pendingPairing.remote_address}</span>.
                </>
              )}
            </p>
            {session.controlling.length > 0 && (
              <p className="dp-modal-sub">
                Busy: this computer is controlling{" "}
                {session.controlling.map((peer) => peer.name).join(", ")} and cannot be
                controlled at the same time. Disconnect those systems first.
              </p>
            )}
            {isSessionRequest(pendingPairing) ? (
              <p className="dp-modal-sub">
                Accept only if you expect this connection. Auto-rejects in{" "}
                {pairingSecondsLeft}s.
              </p>
            ) : (
              <div className="dp-modal-code">
                <span className="dp-modal-code-label">Confirmation code</span>
                <span className="dp-mono dp-modal-code-value">
                  {pendingPairing.confirmation_code}
                </span>
                <span className="dp-modal-code-hint">
                  Accept only if you expect this computer to connect now.
                  Auto-rejects in {pairingSecondsLeft}s.
                </span>
              </div>
            )}
            <label className="dp-modal-checkbox">
              <input
                type="checkbox"
                checked={pairingFileAccess}
                disabled={pairingResponding || session.controlling.length > 0}
                onChange={(e) => setPairingFileAccess(e.target.checked)}
              />
              <span>
                <strong>{t("approval.fileAccess")}</strong>
                <small>{t("approval.fileAccessHint")}</small>
              </span>
            </label>
            <div className="dp-modal-actions">
              <ActionButton
                disabled={pairingResponding}
                onClick={() => void respondToPendingPairing(false)}
              >
                Reject
              </ActionButton>
              <ActionButton
                variant="primary"
                disabled={pairingResponding || session.controlling.length > 0}
                onClick={() => void respondToPendingPairing(true)}
              >
                Accept
              </ActionButton>
            </div>
          </div>
        </div>
      )}

      <div className="dp-main-scroll">
        {activeTab === "home" && (
          <HomePage
            snapshot={snapshot}
            discoveredPeers={discoveredPeers}
            liveMetrics={liveMetrics}
            copiedKey={copiedKey}
            onCopy={copyText}
            onConnect={async (num, ip) => {
              const msg = await connectByConnectionNumber(num, ip);
              await refreshSnapshot();
              setLiveMetrics(await fetchLivePeerMetrics());
              return msg;
            }}
            onArrange={() => setActiveTab("arrange")}
            onDisconnectPeer={async (peerIdHex) => {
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
            }}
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
            onTogglePauseAll={async () => {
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
            }}
            onGoHome={() => setActiveTab("home")}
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
