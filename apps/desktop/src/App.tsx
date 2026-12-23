import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AppHeader, type ActiveTab } from "./components/shell/AppHeader";
import { IdentifyOverlay } from "./components/shell/IdentifyOverlay";
import { SplashScreen } from "./components/shell/SplashScreen";
import { StatusBar } from "./components/shell/StatusBar";
import { ActionButton } from "./components/ui/ActionButton";
import { PairingIllustration } from "./components/ui/Illustrations";
import { ToastStack, type ToastItem, type ToastKind } from "./components/ui/ToastStack";
import {
  connectByConnectionNumber,
  createFallbackSnapshot,
  deletePeer,
  disconnectPeer,
  fetchDiscoveredLanPeers,
  fetchLivePeerMetrics,
  fetchPendingPairingRequest,
  fetchUiSnapshot,
  panicRelease,
  persistUiConfig,
  respondToPairingRequest,
  revokePeer,
  sendPathsToPeer,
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
import { deriveSessionRole } from "./sessionRole";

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
  const [isLoading, setIsLoading] = useState(true);
  const [snapshot, setSnapshot] = useState<UiSnapshotData>(
    () => clientMock?.snapshot ?? createFallbackSnapshot(),
  );
  const [discoveredPeers, setDiscoveredPeers] = useState<DiscoveredLanPeer[]>([]);
  const [liveMetrics, setLiveMetrics] = useState<LivePeerMetric[]>(clientMock?.metrics ?? []);
  const [transfersPaused, setTransfersPausedState] = useState(false);
  const [activeTab, setActiveTab] = useState<ActiveTab>(() => {
    // Dev preview deep-link (?tab=transfers) for screenshots.
    const tab = import.meta.env.DEV
      ? new URLSearchParams(window.location.search).get("tab")
      : null;
    return tab === "arrange" || tab === "transfers" || tab === "settings" ? tab : "home";
  });
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [transfers, setTransfers] = useState<QueuedTransfer[]>([]);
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
        }
      : null,
  );
  const [pairingResponding, setPairingResponding] = useState(false);
  const [pairingNowS, setPairingNowS] = useState(() => Math.floor(Date.now() / 1000));
  // Config editing/persistence bookkeeping (see updateConfig/mergeSnapshot).
  const configRef = useRef<DaemonPersistentConfig>(snapshot.config);
  const lastConfigEditRef = useRef(0);
  const persistTimerRef = useRef<number | undefined>(undefined);
  const hydratedRef = useRef(false);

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
    const mergedConfig: DaemonPersistentConfig = {
      ...loaded.config,
      machine_name: recentlyEdited ? prev.config.machine_name : loaded.config.machine_name,
      settings: recentlyEdited ? prev.config.settings : loaded.config.settings,
      desk_monitors: mergeDeskMonitors(prev.config.desk_monitors, loaded.config.desk_monitors),
    };
    configRef.current = mergedConfig;
    return { ...loaded, config: mergedConfig };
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
      if (!clientMock) {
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

    const pollId = window.setInterval(() => {
      // Refresh the snapshot too, so inbound pairings/connections show up on
      // the home radar (trusted-peer names, own status) without a manual action.
      if (!clientMock) {
        void fetchUiSnapshot().then((loaded) => {
          if (active) setSnapshot((prev) => mergeSnapshot(prev, loaded));
        });
        void fetchDiscoveredLanPeers().then((nearby) => {
          if (active) setDiscoveredPeers(nearby);
        });
        void fetchLivePeerMetrics().then((metrics) => {
          if (active) setLiveMetrics(metrics);
        });
      }
      void fetchPendingPairingRequest().then((req) => {
        // undefined = transient invoke failure: keep showing the modal.
        if (active && req !== undefined && !devPreviewFlag("pairingMock")) {
          setPendingPairing(req);
        }
      });
    }, 1500);

    let unlistenTransfer: (() => void) | undefined;
    void subscribeTransferProgress((ev: TransferProgressEvent) => {
      if (ev.status === "failed") {
        pushToast("error", "File transfer failed", `${ev.file_name} could not be transferred.`);
      }
      setTransfers((prev) => {
        const pct = ev.total_bytes > 0 ? Math.round((ev.bytes_done * 100) / ev.total_bytes) : 100;
        const status: QueuedTransfer["status"] =
          ev.status === "verified"
            ? "verified"
            : ev.status === "failed"
              ? "failed"
              : ev.status === "paused"
                ? "paused"
                : "queued";
        const idx = prev.findIndex((tItem) => tItem.id === ev.id);
        const updated: QueuedTransfer = {
          id: ev.id,
          name: ev.file_name,
          sizeBytes: ev.total_bytes,
          target: ev.target,
          progress: pct,
          status,
        };
        if (idx >= 0) {
          const copy = [...prev];
          copy[idx] = updated;
          return copy;
        }
        return [updated, ...prev];
      });
    }).then((fn) => {
      unlistenTransfer = fn;
    });

    return () => {
      active = false;
      window.clearInterval(pollId);
      if (unlistenTransfer) unlistenTransfer();
    };
  }, [pushToast, mergeSnapshot, clientMock]);

  const copyText = (key: string, value: string) => {
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      void navigator.clipboard.writeText(value);
    }
    setCopiedKey(key);
    window.setTimeout(() => setCopiedKey((prev) => (prev === key ? null : prev)), 1500);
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
      500,
    );
    return () => window.clearInterval(id);
  }, [pendingPairing]);

  const respondToPendingPairing = async (accept: boolean) => {
    if (!pendingPairing || pairingResponding) return;
    const request = pendingPairing;
    setPairingResponding(true);
    try {
      const resolved = await respondToPairingRequest(request.id, accept);
      setPendingPairing(null);
      if (!resolved) {
        // The 30s window closed (or it was already resolved) before the
        // click landed — never claim a pairing happened when it did not.
        pushToast(
          "warn",
          "Pairing request expired",
          `Ask ${request.peer_name} to connect again.`,
        );
      } else if (accept) {
        pushToast("ok", "Pairing accepted", `${request.peer_name} is now trusted.`);
      } else {
        pushToast("warn", "Pairing rejected");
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
  }, [pendingPairing, pairingResponding]);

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

  if (isLoading) {
    return <SplashScreen />;
  }

  const liveConnectedCount = liveMetrics.filter((m) => m.connected).length;
  const session = deriveSessionRole({
    configRole: snapshot.config.role,
    peers: snapshot.peers,
    metrics: liveMetrics,
    discovered: discoveredPeers,
  });
  const pairingSecondsLeft = pendingPairing
    ? Math.max(0, pendingPairing.expires_at_unix_s - pairingNowS)
    : 0;

  return (
    <div className="dp-shell">
      <AppHeader
        activeTab={activeTab}
        onTabChange={setActiveTab}
        onIdentify={triggerIdentify}
        onPanicRelease={() => {
          void panicRelease();
          pushToast("info", "Control returned locally", "All remote keys and buttons were released.");
        }}
        panicHotkey={snapshot.config.settings.panic_hotkey}
      />

      <ToastStack toasts={toasts} onDismiss={dismissToast} />

      {pendingPairing && (
        <div className="dp-modal-backdrop">
          <div
            className="dp-modal"
            role="alertdialog"
            aria-modal="true"
            aria-label="Pairing request"
          >
            <PairingIllustration size={76} />
            <h2 className="dp-modal-title">{pendingPairing.peer_name} wants to pair</h2>
            <p className="dp-modal-sub">
              It will control this computer's mouse and keyboard.
              {pendingPairing.remote_address && (
                <>
                  {" "}
                  From <span className="dp-mono">{pendingPairing.remote_address}</span>.
                </>
              )}
            </p>
            <div className="dp-modal-code">
              <span className="dp-modal-code-label">Confirmation code</span>
              <span className="dp-mono dp-modal-code-value">
                {pendingPairing.confirmation_code}
              </span>
              <span className="dp-modal-code-hint">
                Accept only if this matches the other computer. Auto-rejects in{" "}
                {pairingSecondsLeft}s.
              </span>
            </div>
            <div className="dp-modal-actions">
              <ActionButton
                disabled={pairingResponding}
                onClick={() => void respondToPendingPairing(false)}
              >
                Reject
              </ActionButton>
              <ActionButton
                variant="primary"
                disabled={pairingResponding}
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
              await disconnectPeer(peerIdHex);
              await refreshSnapshot();
              setLiveMetrics(await fetchLivePeerMetrics());
              pushToast("info", "Disconnected");
            }}
            onRevokePeer={async (peerIdHex) => {
              await revokePeer(peerIdHex);
              await refreshSnapshot();
              setLiveMetrics(await fetchLivePeerMetrics());
              pushToast("warn", "Device revoked");
            }}
            onDeletePeer={async (peerIdHex) => {
              await deletePeer(peerIdHex);
              await refreshSnapshot();
              setLiveMetrics(await fetchLivePeerMetrics());
              pushToast("info", "Device removed");
            }}
            onToast={pushToast}
          />
        )}

        {activeTab === "arrange" && (
          <DeskPage
            monitors={snapshot.config.desk_monitors}
            onMonitorsChange={(next) =>
              updateConfig((cfg) => ({ ...cfg, desk_monitors: next }))
            }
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
              await setTransfersPaused(next);
              pushToast("info", next ? "Transfers paused" : "Transfers resumed");
            }}
            onToggleTransferPause={(id) =>
              setTransfers((prev) =>
                prev.map((item) =>
                  item.id === id
                    ? { ...item, status: item.status === "paused" ? "queued" : "paused" }
                    : item,
                ),
              )
            }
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
          session.controlledBy.length > 0
            ? `Connected to ${session.controlledBy.map((peer) => peer.name).join(", ")} (controlled)`
            : session.controlling.length > 0
              ? `Controlling ${session.controlling.map((peer) => peer.name).join(", ")}`
              : undefined
        }
        panicHotkey={snapshot.config.settings.panic_hotkey}
        version={snapshot.version}
      />
    </div>
  );
}
