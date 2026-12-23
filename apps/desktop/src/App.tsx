import { useCallback, useEffect, useState } from "react";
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
  const [isLoading, setIsLoading] = useState(true);
  const [snapshot, setSnapshot] = useState<UiSnapshotData>(() => createFallbackSnapshot());
  const [discoveredPeers, setDiscoveredPeers] = useState<DiscoveredLanPeer[]>([]);
  const [liveMetrics, setLiveMetrics] = useState<LivePeerMetric[]>([]);
  const [transfersPaused, setTransfersPausedState] = useState(false);
  const [activeTab, setActiveTab] = useState<ActiveTab>("home");
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [transfers, setTransfers] = useState<QueuedTransfer[]>([]);
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const [pendingPairing, setPendingPairing] = useState<PendingPairingRequest | null>(() =>
    // Dev-only consent-dialog preview (?pairingMock=1); never in production.
    import.meta.env.DEV &&
    typeof window !== "undefined" &&
    new URLSearchParams(window.location.search).get("pairingMock") === "1"
      ? {
          id: 0,
          peer_name: "Studio Laptop",
          fingerprint_hex: "",
          remote_address: "192.168.1.42",
          confirmation_code: "418 207",
          expires_at_unix_s: 0,
        }
      : null,
  );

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

  useEffect(() => {
    let active = true;
    const minDelay = new Promise((resolve) => window.setTimeout(resolve, 350));
    void Promise.all([
      fetchUiSnapshot(),
      fetchDiscoveredLanPeers(),
      fetchLivePeerMetrics(),
      minDelay,
    ]).then(([loaded, nearby, metrics]) => {
      if (!active) return;
      setSnapshot(loaded);
      setDiscoveredPeers(nearby);
      setLiveMetrics(metrics);
      setIsLoading(false);
      if (loaded.quic_error) {
        pushToast("error", "QUIC listener error", loaded.quic_error);
      }
    });

    const pollId = window.setInterval(() => {
      // Refresh the snapshot too, so inbound pairings/connections show up on
      // the home radar (trusted-peer names, own status) without a manual action.
      void fetchUiSnapshot().then((loaded) => {
        // Keep the local config: it is edited optimistically in Settings/Desk
        // and persisted async, so a poll must not revert an in-flight edit.
        if (active) setSnapshot((prev) => ({ ...loaded, config: prev.config }));
      });
      void fetchDiscoveredLanPeers().then((nearby) => {
        if (active) setDiscoveredPeers(nearby);
      });
      void fetchLivePeerMetrics().then((metrics) => {
        if (active) setLiveMetrics(metrics);
      });
      void fetchPendingPairingRequest().then((req) => {
        // Keep the dev-only preview (?pairingMock=1) from being polled away.
        const devPreview =
          import.meta.env.DEV &&
          new URLSearchParams(window.location.search).get("pairingMock") === "1";
        if (active && !devPreview) setPendingPairing(req);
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
  }, [pushToast]);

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

  const updateConfig = (updater: (prev: DaemonPersistentConfig) => DaemonPersistentConfig) => {
    setSnapshot((prev) => {
      const nextConfig = updater(prev.config);
      void persistUiConfig(nextConfig);
      return { ...prev, config: nextConfig };
    });
  };

  if (isLoading) {
    return <SplashScreen />;
  }

  const liveConnectedCount = liveMetrics.filter((m) => m.connected).length;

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
            </p>
            <div className="dp-modal-code">
              <span className="dp-modal-code-label">Confirmation code</span>
              <span className="dp-mono dp-modal-code-value">
                {pendingPairing.confirmation_code}
              </span>
              <span className="dp-modal-code-hint">
                Accept only if this matches the other computer. Auto-rejects in 30s.
              </span>
            </div>
            <div className="dp-modal-actions">
              <ActionButton
                onClick={() => {
                  void respondToPairingRequest(pendingPairing.id, false);
                  setPendingPairing(null);
                  pushToast("warn", "Pairing rejected");
                }}
              >
                Reject
              </ActionButton>
              <ActionButton
                variant="primary"
                onClick={() => {
                  void respondToPairingRequest(pendingPairing.id, true);
                  setPendingPairing(null);
                  pushToast("ok", "Pairing accepted", `${pendingPairing.peer_name} is now trusted.`);
                }}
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
              setSnapshot(await fetchUiSnapshot());
              setLiveMetrics(await fetchLivePeerMetrics());
              return msg;
            }}
            onArrange={() => setActiveTab("arrange")}
            onDisconnectPeer={async (peerIdHex) => {
              await disconnectPeer(peerIdHex);
              setSnapshot(await fetchUiSnapshot());
              setLiveMetrics(await fetchLivePeerMetrics());
              pushToast("info", "Disconnected");
            }}
            onRevokePeer={async (peerIdHex) => {
              await revokePeer(peerIdHex);
              setSnapshot(await fetchUiSnapshot());
              setLiveMetrics(await fetchLivePeerMetrics());
              pushToast("warn", "Device revoked");
            }}
            onDeletePeer={async (peerIdHex) => {
              await deletePeer(peerIdHex);
              setSnapshot(await fetchUiSnapshot());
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
            onIdentify={triggerIdentify}
          />
        )}

        {activeTab === "transfers" && (
          <TransfersPage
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
        panicHotkey={snapshot.config.settings.panic_hotkey}
        version={snapshot.version}
      />
    </div>
  );
}
