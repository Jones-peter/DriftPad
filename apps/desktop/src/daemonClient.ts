import { invoke } from "@tauri-apps/api/core";
import type { DeskMonitorEntry } from "./deskLayout";

export interface AppSettings {
  corner_dead_zone_dip: number;
  natural_scroll: boolean;
  pointer_gain_percent: number;
  clipboard_direction: string;
  clipboard_max_mb: number;
  file_transfer_direction: string;
  max_file_mb: number;
  blocked_extensions: string[];
  listen_port: number;
  lan_discovery_enabled: boolean;
  auto_reconnect: boolean;
  panic_hotkey: string;
  /**
   * Update channel: "stable" (default) checks the latest full
   * GitHub release; "beta" also considers pre-releases. Persisted
   * natively in the daemon config (`settings.update_channel`).
   * Absent on old backends = "stable".
   */
  update_channel?: "stable" | "beta";
  /**
   * Flash the taskbar / bounce the dock icon when a connection
   * request needs approval. Persisted natively in the daemon
   * config (`settings.connection_request_notifications`).
   * Absent on old backends = true.
   */
  connection_request_notifications?: boolean;
  /**
   * Whether a newly approved connection may access this computer's
   * shared files by default (the approval popup's "Can access my
   * shared files" checkbox starts from this). Persisted natively in
   * the daemon config (`settings.default_file_access`) once the
   * backend carries the field; absent on old backends = true, and
   * the UI mirrors it in localStorage until then so the toggle
   * survives snapshot polls that drop the unknown field.
   */
  default_file_access?: boolean;
  /**
   * Automatic clipboard file copy/paste. Opt-in on both systems
   * (default off); absent on old backends = off.
   */
  clipboard_files_enabled?: boolean;
  /** Total cap for one clipboard-files batch in MiB (default 100). */
  clipboard_files_max_mb?: number;
  /** Drag files across a screen edge. Opt-in on both systems. */
  edge_drag_enabled?: boolean;
  /** Share a low-rate preview thumbnail with connected systems. */
  screen_preview_enabled?: boolean;
  /** Preview source: "wallpaper" (default) or "screen". */
  screen_preview_source?: "wallpaper" | "screen";
  /** Seconds between preview thumbnails (default 30, min 15). */
  screen_preview_interval_secs?: number;
  /**
   * Mascot crossing animation when the cursor drifts to another
   * system. Persisted natively in the daemon config
   * (`settings.crossing_animation_enabled`); absent on old
   * backends = true.
   */
  crossing_animation_enabled?: boolean;
  /** Share files by QR link to any device on the Wi-Fi (default on). */
  qr_share_enabled?: boolean;
  /** Minutes a QR share link stays live (default 10, 1–60). */
  qr_share_expiry_minutes?: number;
  /** Every QR share must be protected by a PIN (default off). */
  qr_share_pin_required?: boolean;
  /** Approve each device before it can use a QR share (default on). */
  qr_share_approval_required?: boolean;
  /** Devices on a QR share may upload files back (default on). */
  qr_share_upload_enabled?: boolean;
  /**
   * Closing the main window: "quit" (default — app exits fully,
   * nothing lingers in the tray/background) or "tray" (hide to
   * tray, keep listening). Minimising never quits either way.
   * Absent on old backends = "quit".
   */
  close_behavior?: "quit" | "tray";
  /** Drift Island mascot pill overlay (default on). */
  drift_island_enabled?: boolean;
  /** Plugin ids disabled in Settings → Plugins. */
  disabled_plugins?: string[];
  /** Remote wake/lock/shutdown base; not active yet. */
  remote_power_enabled?: boolean;
  profile_name?: string;
  profile_picture?: string;
  profile_company?: string;
  profile_employee_code?: string;
  /** Date of birth, YYYY-MM-DD; empty when not set. */
  profile_dob?: string;
  profile_status_message?: string;
  presence_status?: "online" | "away" | "busy";
  dnd_enabled?: boolean;
  health_water_minutes?: number;
  health_stand_minutes?: number;
  health_stretch_minutes?: number;
}

/** Factory defaults, mirrors AppSettings::default() in the daemon. */
export const DEFAULT_APP_SETTINGS: AppSettings = {
  corner_dead_zone_dip: 8,
  natural_scroll: false,
  pointer_gain_percent: 175,
  clipboard_direction: "bidirectional",
  clipboard_max_mb: 32,
  file_transfer_direction: "bidirectional",
  max_file_mb: 0,
  blocked_extensions: [],
  listen_port: 24800,
  lan_discovery_enabled: true,
  auto_reconnect: true,
  panic_hotkey: "Ctrl+Alt+Shift+Esc",
  update_channel: "stable",
  connection_request_notifications: true,
  default_file_access: true,
  clipboard_files_enabled: true,
  clipboard_files_max_mb: 100,
  edge_drag_enabled: true,
  screen_preview_enabled: false,
  screen_preview_source: "wallpaper",
  screen_preview_interval_secs: 30,
  crossing_animation_enabled: true,
  qr_share_enabled: true,
  qr_share_expiry_minutes: 10,
  qr_share_pin_required: false,
  qr_share_approval_required: true,
  qr_share_upload_enabled: true,
  close_behavior: "quit",
  drift_island_enabled: true,
  disabled_plugins: [],
  remote_power_enabled: false,
  profile_name: "",
  profile_picture: "",
  profile_company: "",
  profile_employee_code: "",
  profile_dob: "",
  profile_status_message: "",
  presence_status: "online",
  dnd_enabled: false,
  health_water_minutes: 60,
  health_stand_minutes: 45,
  health_stretch_minutes: 90,
};

/** Work Desk event send/drain (chat, presence, shared tasks, poll). */
export async function sendOfficeEvent(json: string, peerIdHex?: string): Promise<number> {
  if (!isTauriRuntime()) return 0;
  try {
    return await invoke<number>("send_office_event", { json, peerIdHex: peerIdHex ?? null });
  } catch { return 0; }
}
export async function peekOfficeEvents(): Promise<Array<[string, string]>> {
  if (!isTauriRuntime()) return [];
  try {
    return await invoke<Array<[string, string]>>("peek_office_events");
  } catch { return []; }
}
/** Manual Work Desk (chat) connect to a paired friendly system.
 * Independent of mouse/keyboard control approval. */
export async function connectWorkdeskPeer(peerIdHex: string): Promise<string> {
  if (!isTauriRuntime()) return "Preview mode: would connect for chat";
  return await invoke<string>("connect_workdesk_peer", { peerIdHex });
}
export async function drainOfficeEvents(): Promise<Array<[string, string]>> {
  if (!isTauriRuntime()) return [];
  try {
    return await invoke<Array<[string, string]>>("drain_office_events");
  } catch { return []; }
}

const FILE_ACCESS_BY_DEFAULT_STORAGE_KEY = "driftpad.fileAccessByDefault";

/**
 * Resolves the file-access default: the backend setting wins when
 * present, then the localStorage mirror, then true (checked).
 */
export function resolveFileAccessByDefault(
  settingsValue: boolean | undefined,
  storedValue: string | null,
): boolean {
  if (typeof settingsValue === "boolean") return settingsValue;
  if (storedValue === "true") return true;
  if (storedValue === "false") return false;
  return true;
}

/** Current file-access default for the approval checkbox / Settings. */
export function loadFileAccessByDefault(settingsValue?: boolean): boolean {
  let stored: string | null = null;
  try {
    stored =
      typeof window !== "undefined"
        ? window.localStorage.getItem(FILE_ACCESS_BY_DEFAULT_STORAGE_KEY)
        : null;
  } catch {
    stored = null;
  }
  return resolveFileAccessByDefault(settingsValue, stored);
}

/** Mirrors the Settings toggle locally (see AppSettings note above). */
export function storeFileAccessByDefault(value: boolean): void {
  try {
    if (typeof window !== "undefined") {
      window.localStorage.setItem(FILE_ACCESS_BY_DEFAULT_STORAGE_KEY, String(value));
    }
  } catch {
    // Private mode etc.: the backend setting remains the source of truth.
  }
}

/**
 * Last-writer-wins version stamp of the desk arrangement. The backend
 * bumps it on a local arrangement edit and adopts the peer's stamp
 * when a synced layout arrives; the UI echoes it back on save so the
 * backend can tell a fresh edit from a stale snapshot. Absent on old
 * backends (treat as never-arranged).
 */
export interface DeskLayoutStamp {
  updated_at_unix_ms: number;
  origin_peer_id_hex: string;
  seq: number;
}

export interface DaemonPersistentConfig {
  role: "server" | "client";
  machine_name: string;
  desk_monitors: DeskMonitorEntry[];
  desk_layout_stamp?: DeskLayoutStamp;
  settings: AppSettings;
}

export interface PlatformSupportReport {
  os: string;
  session: string;
  compositor_detail: string;
  can_capture_input: boolean;
  can_inject_input: boolean;
  can_sync_clipboard: boolean;
  can_native_drag: boolean;
  required_permissions: string[];
  notes: string[];
}

export interface TrustedPeer {
  peer_id_hex: string;
  display_name: string;
  paired_at_unix_s: number;
  revoked: boolean;
  /**
   * Global file-access permission from the approval popup checkbox.
   * False = control only, regardless of per-share toggles. Absent on
   * old backends = true.
   */
  file_access?: boolean;
}

export interface DiscoveredLanPeer {
  connection_number: string;
  connection_digits: string;
  display_name: string;
  lan_address: string;
  /** False for old clients that expected the broadcast number as a password. */
  supports_consent_pairing?: boolean;
  /**
   * Advertised platform (e.g. "Windows"), when discovery provides it.
   * Current beacons do not send it, so the UI must treat it as optional
   * and never guess a peer's platform.
   */
  platform?: string;
  /**
   * Advertised Discover mode ("connect" / "get-connected") from the
   * UDP beacon; absent/null for old clients and mDNS-only sightings.
   * Advisory display info only.
   */
  discover_mode?: string | null;
  /**
   * Advertised busy state from the UDP beacon: true while the peer
   * cannot accept a controller (already controlled by another
   * system, or controlling others itself). Advisory only — the
   * transport busy-rejection is authoritative. Absent on old clients
   * and mDNS-only sightings.
   */
  busy?: boolean;
}

/** A connection request waiting for this user's approval (auto-rejects in 30s). */
export interface PendingPairingRequest {
  id: number;
  peer_name: string;
  fingerprint_hex: string;
  remote_address: string;
  confirmation_code: string;
  expires_at_unix_s: number;
  /**
   * Initial state for the approval popup's "Can access my shared
   * files" checkbox, decided by the backend: the Settings default
   * for a new pairing, or the peer's current permission for a
   * session re-approval. This is authoritative — deriving it from
   * the Settings toggle alone would silently re-grant a peer whose
   * access was previously unchecked. Absent on old backends.
   */
  file_access_default?: boolean;
  /**
   * "pairing" = new computer asking to connect (confirmation code is
   * shown on this host only — the initiator UI never displays it, so
   * the UI must not ask the user to compare codes); "session" =
   * already-paired peer asking to connect again — approval is still
   * required every time. Absent on old backends: treat as "pairing".
   */
  kind?: "pairing" | "session" | string;
}

/** True for an already-paired peer's repeat connection request. */
export function isSessionRequest(req: PendingPairingRequest): boolean {
  return req.kind === "session";
}

export interface HealthStatus {
  uptime_secs: number;
  paired_peers: number;
  revoked_peers: number;
  quic_listening: boolean;
  input_motion_datagrams: number;
  input_key_events: number;
  input_button_events: number;
  input_control_messages: number;
}

export interface UiSnapshotData {
  version: string;
  protocol_version: number;
  state: string;
  pairing_open: boolean;
  active_pairing_code: string | null;
  config: DaemonPersistentConfig;
  platform_report: PlatformSupportReport;
  peers: TrustedPeer[];
  locked_settings: string[];
  policy_source: string;
  connection_number: string;
  local_lan_address: string;
  quic_listening: boolean;
  quic_error: string | null;
  health: HealthStatus;
  /**
   * Discover mode last pushed to the backend ("connect" /
   * "get-connected"); absent on old backends. The UI's stored mode
   * stays authoritative for the toggle.
   */
  discover_mode?: string;
  /** This system's stable peer id (hex); absent on old backends. */
  local_peer_id_hex?: string;
}

export function createFallbackSnapshot(): UiSnapshotData {
  return {
    version: "1.0.0",
    protocol_version: 1,
    state: "Local",
    pairing_open: false,
    active_pairing_code: null,
    config: {
      role: "server",
      machine_name: "This computer",
      desk_monitors: [
        {
          key: "local:1",
          peer_id_hex: "local",
          machine_name: "This computer",
          monitor_id: 1,
          phys_width: 1920,
          phys_height: 1080,
          scale_percent: 100,
          desk_x_dip: 0,
          desk_y_dip: 0,
          is_local: true,
          online: true,
        },
        {
          key: "preview:10",
          peer_id_hex: "preview",
          machine_name: "Laptop (unpaired preview)",
          monitor_id: 10,
          phys_width: 3840,
          phys_height: 2160,
          scale_percent: 200,
          desk_x_dip: 1920,
          desk_y_dip: 0,
          is_local: false,
          online: false,
        },
      ],
      desk_layout_stamp: { updated_at_unix_ms: 0, origin_peer_id_hex: "", seq: 0 },
      settings: { ...DEFAULT_APP_SETTINGS, blocked_extensions: [] },
    },
    platform_report: {
      os: "windows",
      session: "win32",
      compositor_detail: "Browser preview mode",
      can_capture_input: true,
      can_inject_input: true,
      can_sync_clipboard: true,
      can_native_drag: false,
      required_permissions: [],
      notes: [],
    },
    peers: [],
    locked_settings: [],
    policy_source: "none",
    connection_number: "482 194 703",
    local_lan_address: "192.168.1.10:24800",
    quic_listening: true,
    quic_error: null,
    health: {
      uptime_secs: 0,
      paired_peers: 0,
      revoked_peers: 0,
      quic_listening: true,
      input_motion_datagrams: 0,
      input_key_events: 0,
      input_button_events: 0,
      input_control_messages: 0,
    },
  };
}

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/**
 * Structural equality for polled backend state. Every Tauri invoke
 * returns fresh objects, so storing a poll result unconditionally
 * re-renders the whole app on every tick even when nothing changed
 * (idle included). Callers keep the previous state reference when
 * this returns true, letting React bail out. Key order is stable
 * for serde replies and for objects this module constructs; a
 * false negative only costs the re-render we already had.
 */
export function polledJsonEqual(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  try {
    return JSON.stringify(a) === JSON.stringify(b);
  } catch {
    return false;
  }
}

export async function fetchUiSnapshot(): Promise<UiSnapshotData> {
  if (!isTauriRuntime()) {
    return createFallbackSnapshot();
  }
  const reply = await invoke<{ status: string } & Partial<UiSnapshotData>>("get_ui_snapshot");
  if (reply.status === "ui_snapshot" && reply.config && reply.platform_report) {
    return {
      version: reply.version ?? "1.0.0",
      protocol_version: reply.protocol_version ?? 1,
      state: reply.state ?? "Local",
      pairing_open: Boolean(reply.pairing_open),
      active_pairing_code: reply.active_pairing_code ?? null,
      config: reply.config,
      platform_report: reply.platform_report,
      peers: reply.peers ?? [],
      locked_settings: reply.locked_settings ?? [],
      policy_source: reply.policy_source ?? "none",
      connection_number: reply.connection_number ?? "000 000 000",
      local_lan_address: reply.local_lan_address ?? "127.0.0.1:24800",
      quic_listening: Boolean(reply.quic_listening),
      quic_error: reply.quic_error ?? null,
      health: reply.health ?? createFallbackSnapshot().health,
      discover_mode: reply.discover_mode,
      local_peer_id_hex: reply.local_peer_id_hex,
    };
  }
  return createFallbackSnapshot();
}

export async function persistUiConfig(config: DaemonPersistentConfig): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("save_ui_config", { config });
}

export async function requestPairingCode(ttlSecs = 60): Promise<string> {
  if (!isTauriRuntime()) {
    return String(Math.floor(100000 + Math.random() * 900000));
  }
  const reply = await invoke<{ status: string; code?: string; message?: string }>(
    "open_pairing_window",
    { ttlSecs },
  );
  if (reply.status === "pairing_opened" && reply.code) {
    return reply.code;
  }
  throw new Error(reply.message ?? "Could not open pairing window");
}

export async function fetchDiscoveredLanPeers(): Promise<DiscoveredLanPeer[]> {
  if (!isTauriRuntime()) {
    return [];
  }
  try {
    return await invoke<DiscoveredLanPeer[]>("list_discovered_lan_peers");
  } catch {
    return [];
  }
}

export async function connectByConnectionNumber(
  connectionNumber: string,
  manualAddress?: string,
): Promise<string> {
  if (!isTauriRuntime()) {
    return `Preview mode: would connect to Connection Number ${connectionNumber}`;
  }
  const reply = await invoke<{ status: string; message?: string }>(
    "connect_by_connection_number",
    {
      connectionNumber,
      manualAddress: manualAddress?.trim() ? manualAddress.trim() : null,
    },
  );
  if (reply.status === "ok") {
    return reply.message ?? "Connected";
  }
  throw new Error(reply.message ?? "Connection failed");
}

export async function connectToPeer(address: string, code: string): Promise<string> {
  if (!isTauriRuntime()) {
    return `Preview mode: would pair with ${address} using code ${code}`;
  }
  const reply = await invoke<{ status: string; message?: string }>("pair_with_peer", {
    address,
    code,
  });
  if (reply.status === "ok") {
    return reply.message ?? "Paired";
  }
  throw new Error(reply.message ?? "Pairing failed");
}

/**
 * Polls the consent gate. Returns `undefined` on a transient invoke
 * failure so the caller keeps the modal it is already showing instead of
 * flickering it away; `null` means definitively no pending request.
 */
export async function fetchPendingPairingRequest(): Promise<
  PendingPairingRequest | null | undefined
> {
  if (!isTauriRuntime()) return null;
  try {
    return await invoke<PendingPairingRequest | null>("get_pending_pairing_request");
  } catch {
    return undefined;
  }
}

/**
 * Answers a connection request. `fileAccess` is the approval popup's
 * "Can access my shared files" checkbox: when true, the approved
 * system may browse/download this computer's shared files for the
 * session. Assumed backend signature:
 * `respond_to_pairing_request(request_id, accept, file_access)`.
 * Older backends without the parameter ignore the extra invoke arg.
 */
export async function respondToPairingRequest(
  requestId: number,
  accept: boolean,
  fileAccess = true,
): Promise<boolean> {
  // Browser preview has no consent gate; report success so the dev
  // consent-dialog preview behaves like an accepted/rejected request.
  if (!isTauriRuntime()) return true;
  try {
    return await invoke<boolean>("respond_to_pairing_request", {
      requestId,
      accept,
      fileAccess,
    });
  } catch {
    return false;
  }
}

export async function revokePeer(peerIdHex: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("revoke_paired_peer", { peerIdHex });
}

export async function disconnectPeer(peerIdHex: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("disconnect_peer", { peerIdHex });
}

export async function deletePeer(peerIdHex: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("delete_paired_peer", { peerIdHex });
}

export interface UpdateCheckResult {
  currentVersion: string;
  /** Channel checked ("stable" | "beta"); absent on old backends. */
  channel?: UpdateChannel;
  latestTag: string;
  /** Version of the latest release when known (rolling beta included). */
  latestVersion?: string | null;
  publishedAt: string;
  releaseUrl: string;
  installerUrl: string | null;
  sha256SumsUrl: string | null;
  hasUpdate: boolean;
}

/**
 * Signed Tauri updater path: verifies the release signature against
 * the bundled public key, installs, and relaunches. Returns false
 * when no signed update is available (e.g. beta channel ahead of
 * stable, or releases before signing) so callers fall back to the
 * verified silent-NSIS installer flow.
 */
export async function installSignedUpdate(): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  try {
    const { check } = await import("@tauri-apps/plugin-updater");
    const update = await check();
    if (!update) return false;
    await update.downloadAndInstall();
    const { relaunch } = await import("@tauri-apps/plugin-process");
    await relaunch();
    return true;
  } catch {
    return false;
  }
}

export async function downloadAndInstallUpdate(
  installerUrl: string,
  sha256SumsUrl: string | null,
): Promise<string> {
  if (!isTauriRuntime()) {
    await openExternalUrl(installerUrl);
    return "Opened installer download in browser.";
  }
  return invoke<string>("download_and_install_update", {
    installerUrl,
    sha256sumsUrl: sha256SumsUrl,
  });
}

/** Parses `vX.Y.Z` / `X.Y.Z-beta.N`; null for rolling tags like `beta`. */
export function parseVersion(
  raw: string,
): { core: [number, number, number]; beta: number | null } | null {
  const match = /^v?(\d+)\.(\d+)\.(\d+)(?:-beta\.(\d+))?$/.exec(raw.trim());
  if (!match) return null;
  return {
    core: [Number(match[1]), Number(match[2]), Number(match[3])],
    beta: match[4] === undefined ? null : Number(match[4]),
  };
}

/** Semver order incl. prereleases: 1.1.0-beta.2 < 1.1.0-beta.10 < 1.1.0. */
export function compareSemver(a: string, b: string): number {
  const pa = parseVersion(a);
  const pb = parseVersion(b);
  if (!pa || !pb) return 0;
  for (let i = 0; i < 3; i++) {
    const da = pa.core[i] ?? 0;
    const db = pb.core[i] ?? 0;
    if (da !== db) return da > db ? 1 : -1;
  }
  if (pa.beta === pb.beta) return 0;
  if (pa.beta === null) return 1;
  if (pb.beta === null) return -1;
  return pa.beta > pb.beta ? 1 : -1;
}

/** Meeting/reminder Join links: https only, opened in the system
 *  browser via a dedicated command. Plain <a target="_blank"> does
 *  not reliably leave the Tauri webview, so Join must go through
 *  here. Anything non-https is refused. */
export async function openJoinUrl(url: string): Promise<void> {
  if (!/^https:\/\/[^\s]+$/.test(url) || url.length > 500) return;
  if (isTauriRuntime()) {
    await invoke("open_join_url", { url });
  } else if (typeof window !== "undefined") {
    window.open(url, "_blank", "noopener,noreferrer");
  }
}

export async function openExternalUrl(url: string): Promise<void> {
  if (isTauriRuntime()) {
    await invoke("open_external_url", { url });
  } else if (typeof window !== "undefined") {
    window.open(url, "_blank", "noopener,noreferrer");
  }
}

export type UpdateChannel = "stable" | "beta";

/** Normalizes a persisted channel value; anything unknown is stable. */
export function parseUpdateChannel(value: string | null | undefined): UpdateChannel {
  return value === "beta" ? "beta" : "stable";
}

interface GithubRelease {
  tag_name?: string;
  published_at?: string;
  html_url?: string;
  prerelease?: boolean;
  draft?: boolean;
  assets?: Array<{ name?: string; browser_download_url?: string }>;
}

export async function checkForGithubUpdate(
  currentVersion: string,
  channel: UpdateChannel = "stable",
): Promise<UpdateCheckResult> {
  // Preferred path: the Rust backend (`check_for_update` command ->
  // driftpad_daemon::update) resolves the channel, compares versions
  // (beta.N aware), and picks this OS/arch's installer. The fetch
  // implementation below remains as the browser-preview fallback.
  if (isTauriRuntime()) {
    return invoke<UpdateCheckResult>("check_for_update", { channel });
  }
  const headers = { Accept: "application/vnd.github+json" };
  let latest: GithubRelease | null = null;
  if (channel === "beta") {
    // Beta channel: newest published release, pre-releases included.
    const resp = await fetch(
      "https://api.github.com/repos/Jones-peter/DriftPad/releases?per_page=10",
      { headers },
    );
    if (resp.ok) {
      const releases = (await resp.json()) as GithubRelease[];
      latest =
        releases.find((r) => !r.draft && /^v?\d+\.\d+\.\d+/.test(r.tag_name ?? "")) ??
        releases.find((r) => !r.draft) ??
        null;
    }
  }
  if (!latest) {
    let resp = await fetch(
      "https://api.github.com/repos/Jones-peter/DriftPad/releases/latest",
      { headers },
    );
    if (!resp.ok) {
      resp = await fetch(
        "https://api.github.com/repos/Jones-peter/DriftPad/releases/tags/continuous",
        { headers },
      );
    }
    if (!resp.ok) {
      throw new Error(`GitHub release check returned HTTP ${resp.status}`);
    }
    latest = (await resp.json()) as GithubRelease;
  }
  const tag = latest.tag_name ?? `v${currentVersion}`;
  const assets = latest.assets ?? [];
  const platform =
    typeof navigator !== "undefined" ? navigator.platform.toLowerCase() : "";
  const installerSuffixes = platform.includes("mac")
    ? [".dmg"]
    : platform.includes("linux")
      ? [".appimage", ".deb"]
      : ["-setup.exe", ".msi"];
  const installer = installerSuffixes
    .map((suffix) =>
      assets.find((a) => (a.name ?? "").toLowerCase().endsWith(suffix)),
    )
    .find((a) => a !== undefined);
  const shaSums = assets.find((a) => (a.name ?? "").toUpperCase() === "SHA256SUMS.TXT");
  const hasUpdate = parseVersion(tag)
    ? compareSemver(tag, currentVersion) > 0
    : channel === "beta" && (tag === "beta" || tag === "continuous");

  return {
    currentVersion,
    channel,
    latestTag: tag,
    latestVersion: parseVersion(tag) ? tag.replace(/^v/, "") : null,
    publishedAt: latest.published_at ?? "",
    releaseUrl: latest.html_url ?? "https://github.com/Jones-peter/DriftPad/releases",
    installerUrl: installer?.browser_download_url ?? null,
    sha256SumsUrl: shaSums?.browser_download_url ?? null,
    hasUpdate,
  };
}

export async function panicRelease(): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("trigger_panic_release");
}

export interface LivePeerMetric {
  peer_id_hex: string;
  screen_number: number;
  connected: boolean;
  rtt_ms: number;
  /**
   * Link direction: "outbound" = we dialled this peer and control it;
   * "inbound" = it dialled us and controls this computer (display_name
   * carries the controller's name). Optional only for old backends;
   * see sessionRole.ts for the derivation fallback.
   */
  direction?: string;
  /** Alias some backends use for `direction`. */
  role?: string;
  /** Peer display name when the backend includes it in metrics. */
  display_name?: string;
  motion_coalesced: number;
  enter_acked: boolean;
  injection_failures: number;
  /** Keyboard-path diagnostics (optional on old backends). */
  keys_captured_raw?: number;
  keys_deduped?: number;
  suppression_active?: boolean;
  cursor_clipped?: boolean;
  foreground_is_own_process?: boolean;
  /** Peer-reported battery percent; absent/null = unavailable. */
  battery_percent?: number | null;
  charging?: boolean | null;
  /** Peer-reported master volume percent / mute. */
  volume_percent?: number | null;
  muted?: boolean | null;
}

/** Battery/volume of one system; null fields are unavailable. */
export interface SystemStatus {
  battery_percent: number | null;
  charging: boolean | null;
  volume_percent: number | null;
  muted: boolean | null;
}

export async function fetchLocalSystemStatus(): Promise<SystemStatus | null> {
  if (!isTauriRuntime()) {
    return import.meta.env.DEV
      ? { battery_percent: 73, charging: true, volume_percent: 40, muted: false }
      : null;
  }
  try {
    return await invoke<SystemStatus>("get_local_system_status");
  } catch {
    return null;
  }
}

export interface TransferProgressEvent {
  id: string;
  file_name: string;
  target: string;
  bytes_done: number;
  total_bytes: number;
  status: string;
}

/** One preview thumbnail (latest or history entry) for a system. */
export interface StoredPreview {
  peer_id_hex: string;
  display_name: string;
  /** "wallpaper" or "screen". */
  kind: string;
  width: number;
  height: number;
  captured_at_unix_ms: number;
  received_at_unix_ms: number;
  /** data:image/jpeg;base64,... ready for an <img> tag. */
  data_url: string;
}

/** Latest preview + bounded history for one connected system. */
export interface PeerPreviews {
  peer_id_hex: string;
  display_name: string;
  is_local: boolean;
  latest: StoredPreview;
  history: StoredPreview[];
}

export async function fetchScreenPreviews(): Promise<PeerPreviews[]> {
  if (!isTauriRuntime()) return [];
  try {
    return await invoke<PeerPreviews[]>("list_screen_previews");
  } catch {
    return [];
  }
}

export async function fetchLivePeerMetrics(): Promise<LivePeerMetric[]> {
  if (!isTauriRuntime()) return [];
  try {
    return await invoke<LivePeerMetric[]>("list_live_peer_metrics");
  } catch {
    return [];
  }
}

/**
 * Best-effort push of the Discover mode to the backend (snapshot +
 * discovery beacon). Advisory only — the backend never auto-rejects
 * based on mode — so failures (old backend without the command) are
 * ignored and the localStorage preference remains the source of truth.
 */
export async function setDiscoverMode(mode: string): Promise<void> {
  if (!isTauriRuntime()) return;
  try {
    await invoke("set_discover_mode", { mode });
  } catch {
    // Old backend: mode stays a local UI preference.
  }
}

export async function setTransfersPaused(paused: boolean): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("set_transfers_paused", { paused });
}

export function peerIdHexToConnectionNumber(peerIdHex: string): string {
  const clean = peerIdHex.trim().slice(0, 16);
  if (clean.length < 16 || !/^[0-9a-fA-F]+$/.test(clean)) return "";
  const val = BigInt(`0x${clean}`);
  const num = Number((val % 900_000_000n) + 100_000_000n);
  const s = String(num).padStart(9, "0");
  return `${s.slice(0, 3)} ${s.slice(3, 6)} ${s.slice(6, 9)}`;
}

export async function pickFilesForTransfer(): Promise<string[]> {
  if (!isTauriRuntime()) return [];
  return invoke<string[]>("pick_files_for_transfer");
}

export async function openDownloadsFolder(): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("open_downloads_folder");
}

/** Drop/hover position in logical (CSS) pixels, for hit-testing. */
export interface WindowDropPosition {
  x: number;
  y: number;
}

export async function subscribeWindowFileDrop(
  onDrop: (paths: string[], position?: WindowDropPosition) => void,
  onHoverChange?: (hovering: boolean, position?: WindowDropPosition) => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  const { getCurrentWebview } = await import("@tauri-apps/api/webview");
  // Tauri reports physical pixels; elementFromPoint wants CSS pixels.
  const logical = (pos: { x: number; y: number }): WindowDropPosition => {
    const ratio = typeof window !== "undefined" ? window.devicePixelRatio || 1 : 1;
    return { x: pos.x / ratio, y: pos.y / ratio };
  };
  return getCurrentWebview().onDragDropEvent((event) => {
    const payload = event.payload;
    if (payload.type === "enter" || payload.type === "over") {
      onHoverChange?.(true, logical(payload.position));
    } else if (payload.type === "leave") {
      onHoverChange?.(false);
    } else if (payload.type === "drop") {
      onHoverChange?.(false);
      if (payload.paths.length > 0) {
        onDrop(payload.paths, logical(payload.position));
      }
    }
  });
}

/**
 * Smoothed transfer speed (bytes/sec) from successive progress
 * events. Returns undefined until two samples far enough apart
 * exist, and after a restart (byte count going backwards) so the UI
 * never shows a stale or negative rate.
 */
export function estimateSpeedBps(
  prev: { bytesDone: number; atMs: number; speedBps?: number } | undefined,
  bytesDone: number,
  atMs: number,
): number | undefined {
  if (!prev || bytesDone < prev.bytesDone) return undefined;
  const dtMs = atMs - prev.atMs;
  if (dtMs < 50) return prev.speedBps;
  const instant = ((bytesDone - prev.bytesDone) * 1000) / dtMs;
  if (prev.speedBps === undefined) return instant;
  return prev.speedBps * 0.7 + instant * 0.3;
}

export async function sendPathsToPeer(peerIdHex: string, paths: string[]): Promise<string> {
  if (!isTauriRuntime()) {
    return `Preview mode: queued ${paths.length} item(s)`;
  }
  return invoke<string>("send_files_to_peer", { peerIdHex, paths });
}

export async function subscribeTransferProgress(
  onProgress: (payload: TransferProgressEvent) => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  const { listen } = await import("@tauri-apps/api/event");
  return listen<TransferProgressEvent>("driftpad://transfer-progress", (event) =>
    onProgress(event.payload),
  );
}

export async function triggerIdentifyBroadcast(): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("trigger_identify");
}

export async function subscribeIdentifyEvents(
  onIdentify: (payload: { screen_number: number; machine_name: string }) => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  const { listen } = await import("@tauri-apps/api/event");
  const unlisten = await listen<{ screen_number: number; machine_name: string }>(
    "driftpad://identify",
    (event) => onIdentify(event.payload),
  );
  return unlisten;
}

export async function exportRedactedDiagnostics(fallback: UiSnapshotData): Promise<string> {
  if (!isTauriRuntime()) {
    return JSON.stringify(
      {
        version: fallback.version,
        protocol_version: fallback.protocol_version,
        role: fallback.config.role,
        paired_peer_count: fallback.peers.length,
        monitor_count: fallback.config.desk_monitors.length,
        platform: fallback.platform_report,
        settings: fallback.config.settings,
      },
      null,
      2,
    );
  }
  return invoke<string>("export_diagnostics_json");
}

export async function exportAuditLogJson(fallback: UiSnapshotData): Promise<string> {
  if (!isTauriRuntime()) {
    return JSON.stringify(
      {
        record_count: 0,
        chain_valid: true,
        policy_source: fallback.policy_source,
        records: [],
      },
      null,
      2,
    );
  }
  return invoke<string>("export_audit_log_json");
}

/** One file/folder shared into the network (name/size only, never a path). */
export interface SharedItemInfo {
  id: string;
  name: string;
  size_bytes: number;
  is_dir: boolean;
  file_count: number;
  blake3_hex?: string | null;
  /**
   * Per-system access for own shares, when the backend reports it.
   * Several shapes are accepted defensively (see
   * `isShareAccessAllowed`); absent = every connected system that
   * was granted file access may use the item.
   */
  allowed_peer_ids?: string[] | null;
  denied_peer_ids?: string[] | null;
  access?: Array<{
    peer_id_hex?: string;
    peerIdHex?: string;
    peer_name?: string;
    peerName?: string;
    allowed?: boolean;
  }> | null;
  /**
   * True once an explicit per-system allowed set exists for this
   * item (first access toggle). Systems not in `access` are then
   * NOT allowed, even though no entry names them.
   */
  access_restricted?: boolean;
  /**
   * Own shares only: local path of the shared item, when the
   * backend reports it. Used to preselect this single item in the
   * QR share modal; absent = the QR button opens the modal with
   * the item name and the file must be picked there. Never sent
   * to other systems.
   */
  path?: string;
}

/**
 * Whether `peerIdHex` may access an own shared item, from whatever
 * access shape the backend sent. Default (no access info at all) is
 * allowed: connection approval already gates file access. But an
 * explicit empty `allowed_peer_ids` means "nobody" (the backend's
 * `Some(empty set)`), and `access_restricted` with no entry for the
 * peer means the peer is outside the explicit set.
 */
export function isShareAccessAllowed(item: SharedItemInfo, peerIdHex: string): boolean {
  const entry = item.access?.find(
    (a) => (a.peer_id_hex ?? a.peerIdHex) === peerIdHex,
  );
  if (entry && typeof entry.allowed === "boolean") return entry.allowed;
  if (item.denied_peer_ids?.includes(peerIdHex)) return false;
  if (Array.isArray(item.allowed_peer_ids)) {
    return item.allowed_peer_ids.includes(peerIdHex);
  }
  if (item.access_restricted) return false;
  return true;
}

/**
 * Grants/revokes one connected system's access to one own shared
 * item. Assumed backend signature:
 * `set_share_access(item_id, peer_id_hex, allowed)`.
 */
export async function setShareAccess(
  itemId: string,
  peerIdHex: string,
  allowed: boolean,
): Promise<void> {
  if (!isTauriRuntime()) return;
  const result = await invoke<unknown>("set_share_access", {
    itemId,
    peerIdHex,
    allowed,
  });
  if (result === false) {
    throw new Error("The access change was not applied.");
  }
}

/** Another connected system's shares, grouped under its name. */
export interface ShareGroup {
  owner_peer_id_hex: string;
  owner_name: string;
  via_relay: boolean;
  items: SharedItemInfo[];
}

/** Network file sharing state for the Transfers page. */
export interface ShareState {
  local_name: string;
  connected_systems: number;
  mine: SharedItemInfo[];
  groups: ShareGroup[];
  /**
   * This system's own peer id hex, when the backend exposes it.
   * Used to browse own shared folders through `browse_shared_item`;
   * absent on older backends (own browse then sends an empty owner
   * and the UI degrades to list-only if that is rejected).
   */
  local_peer_id_hex?: string;
  /** Recent finished share transfers, newest first (backend-capped). */
  history?: DownloadHistoryEntry[];
}

/** One finished share transfer from the backend history. */
export interface DownloadHistoryEntry {
  file_name: string;
  peer_name: string;
  direction: "download" | "upload" | string;
  bytes: number;
  finished_at_unix_s: number;
  status: "completed" | "failed" | string;
}

/** One entry inside a shared folder, from `browse_shared_item`. */
export interface SharedBrowseEntry {
  name: string;
  is_dir: boolean;
  size_bytes: number;
}

/** One level of a shared folder (lazy, level-by-level browsing). */
export interface SharedBrowseResult {
  entries: SharedBrowseEntry[];
  /** True when the folder has more entries than the backend returned. */
  truncated: boolean;
}

/**
 * Normalizes a raw `browse_shared_item` reply. The backend struct may
 * serialize snake_case (serde default) or camelCase depending on its
 * rename attributes, so accept both spellings for every field and
 * drop malformed entries instead of crashing the file manager.
 */
export function normalizeBrowseResult(raw: unknown): SharedBrowseResult {
  if (!raw || typeof raw !== "object") return { entries: [], truncated: false };
  const obj = raw as Record<string, unknown>;
  const rawEntries = Array.isArray(obj.entries)
    ? obj.entries
    : Array.isArray(obj.items)
      ? obj.items
      : [];
  const entries: SharedBrowseEntry[] = [];
  for (const item of rawEntries) {
    if (!item || typeof item !== "object") continue;
    const e = item as Record<string, unknown>;
    const name = typeof e.name === "string" ? e.name : "";
    if (!name) continue;
    const size = e.size_bytes ?? e.sizeBytes ?? e.size;
    entries.push({
      name,
      is_dir: Boolean(e.is_dir ?? e.isDir ?? e.is_directory ?? e.isDirectory),
      size_bytes: typeof size === "number" && Number.isFinite(size) ? size : 0,
    });
  }
  return {
    entries,
    truncated: Boolean(obj.truncated ?? obj.is_truncated ?? obj.has_more ?? obj.hasMore),
  };
}

/** Joins a browse relPath with a child name ("" is the shared-item root). */
export function joinRelPath(relPath: string, name: string): string {
  return relPath ? `${relPath}/${name}` : name;
}

/**
 * Lists one level inside a shared folder. `relPath` is "" for the
 * shared item's root, "a/b" for a nested folder. Lazy: callers fetch
 * exactly the level being shown.
 */
export async function browseSharedItem(
  ownerPeerIdHex: string,
  itemId: string,
  relPath = "",
): Promise<SharedBrowseResult> {
  if (!isTauriRuntime()) {
    return { entries: [], truncated: false };
  }
  const raw = await invoke<unknown>("browse_shared_item", {
    ownerPeerIdHex,
    itemId,
    relPath,
  });
  return normalizeBrowseResult(raw);
}

/** Previewable file kinds, decided by extension before any fetch. */
export type SharedPreviewKind = "image" | "text";

const PREVIEW_IMAGE_EXTS = new Set([
  "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "avif", "ico",
]);
const PREVIEW_TEXT_EXTS = new Set([
  "txt", "md", "markdown", "json", "csv", "log", "xml", "yaml", "yml",
  "toml", "ini", "rs", "ts", "tsx", "js", "jsx", "py", "html", "css",
  "sh", "c", "h", "cpp", "java", "go", "rb", "php",
]);

/** Client-side caps so a huge file is never pulled just to preview. */
export const PREVIEW_MAX_IMAGE_BYTES = 25 * 1024 * 1024;
export const PREVIEW_MAX_TEXT_BYTES = 2 * 1024 * 1024;

export function sharedPreviewKind(name: string): SharedPreviewKind | null {
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  if (PREVIEW_IMAGE_EXTS.has(ext)) return "image";
  if (PREVIEW_TEXT_EXTS.has(ext)) return "text";
  return null;
}

export interface SharedPreview {
  kind: SharedPreviewKind;
  /** data:image/... URL for kind "image". */
  dataUrl?: string;
  /** Decoded text for kind "text" (render as text, never HTML). */
  text?: string;
  truncated: boolean;
}

/**
 * Normalizes a raw `preview_shared_item` reply, accepting the same
 * snake_case/camelCase spellings as the browse reply. Returns null
 * for anything that is not a usable image/text preview.
 */
export function normalizeSharedPreview(raw: unknown): SharedPreview | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const truncated = Boolean(obj.truncated ?? obj.is_truncated ?? obj.has_more);
  const text = obj.text ?? obj.content;
  if (typeof text === "string") return { kind: "text", text, truncated };
  const dataUrl = obj.data_url ?? obj.dataUrl;
  if (typeof dataUrl === "string" && dataUrl.startsWith("data:image/")) {
    return { kind: "image", dataUrl, truncated };
  }
  const base64 = obj.base64 ?? obj.data_base64 ?? obj.dataBase64;
  const mime = obj.mime_type ?? obj.mimeType ?? obj.mime;
  if (
    typeof base64 === "string" &&
    base64.length > 0 &&
    typeof mime === "string" &&
    mime.startsWith("image/")
  ) {
    return { kind: "image", dataUrl: `data:${mime};base64,${base64}`, truncated };
  }
  return null;
}

/**
 * Fetches a small preview of one shared file (image bytes as a data
 * URL, or decoded text). Assumed backend signature:
 * `preview_shared_item(owner_peer_id_hex, item_id, rel_path)` ->
 * `{ kind, mime_type?, data_url? | base64?, text?, truncated }`,
 * with the same authorisation as browse/download and its own size
 * cap. Backends without the command reject the invoke; callers show
 * a "preview unavailable" state instead of failing the page.
 */
export async function previewSharedItem(
  ownerPeerIdHex: string,
  itemId: string,
  relPath: string | null,
): Promise<SharedPreview> {
  if (!isTauriRuntime()) {
    throw new Error("Preview is not available in browser preview mode.");
  }
  const raw = await invoke<unknown>("preview_shared_item", {
    ownerPeerIdHex,
    itemId,
    relPath,
  });
  const preview = normalizeSharedPreview(raw);
  if (!preview) throw new Error("The sharing system sent no usable preview.");
  return preview;
}

export async function fetchShareState(): Promise<ShareState> {
  if (!isTauriRuntime()) {
    return { local_name: "This computer", connected_systems: 0, mine: [], groups: [] };
  }
  const raw = await invoke<ShareState & { localPeerIdHex?: string }>("get_share_state");
  // Old/partial backends may omit fields; the page maps over these
  // unconditionally, so normalize instead of crashing the tab.
  return {
    local_name: raw.local_name ?? "This computer",
    connected_systems: raw.connected_systems ?? 0,
    mine: Array.isArray(raw.mine) ? raw.mine : [],
    groups: Array.isArray(raw.groups) ? raw.groups : [],
    history: Array.isArray(raw.history) ? raw.history : [],
    local_peer_id_hex: raw.local_peer_id_hex ?? raw.localPeerIdHex,
  };
}

/** Shares files/folders into the network for connected systems to download. */
export async function sharePaths(paths: string[]): Promise<string> {
  if (!isTauriRuntime()) {
    return `Preview mode: would share ${paths.length} item(s) into the network`;
  }
  return invoke<string>("share_paths", { paths });
}

export async function unshareItem(itemId: string): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  return invoke<boolean>("unshare_item", { itemId });
}

/**
 * Downloads a shared item from its owner into Downloads/Driftpad.
 * `relPath` null/omitted downloads the whole item; a relPath inside a
 * shared folder downloads just that file, or that subfolder as a .zip
 * (folder downloads always arrive as .zip).
 */
export async function downloadSharedItem(
  ownerPeerIdHex: string,
  itemId: string,
  relPath: string | null = null,
): Promise<string> {
  if (!isTauriRuntime()) {
    return "Preview mode: download would start";
  }
  return invoke<string>("download_shared_item", { ownerPeerIdHex, itemId, relPath });
}

export async function pickFolderForShare(): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  return invoke<string | null>("pick_folder_for_share");
}

/** Fires whenever local or remote share lists change. */
export async function subscribeSharesChanged(
  onChanged: () => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  const { listen } = await import("@tauri-apps/api/event");
  return listen("driftpad://shares-changed", () => onChanged());
}

/**
 * Start-on-login state. The OS registration itself is the source of
 * truth (Windows Run key / macOS LaunchAgent / Linux autostart
 * .desktop file, managed by the desktop shell); there is no config
 * mirror to drift out of sync.
 */
export async function fetchAutostartEnabled(): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  return invoke<boolean>("get_autostart_enabled");
}

/** Registers/unregisters start-on-login; resolves to the new state. */
export async function setAutostartEnabled(enabled: boolean): Promise<boolean> {
  if (!isTauriRuntime()) return enabled;
  return invoke<boolean>("set_autostart_enabled", { enabled });
}

/**
 * Asks the OS to get the user's attention (taskbar flash on
 * Windows, dock bounce on macOS) for a connection request that
 * auto-rejects in 30s. Best-effort: never throws into the UI.
 */
export async function requestConnectionAttention(): Promise<void> {
  if (!isTauriRuntime()) return;
  try {
    const { getCurrentWindow, UserAttentionType } = await import("@tauri-apps/api/window");
    await getCurrentWindow().requestUserAttention(UserAttentionType.Critical);
  } catch {
    // Attention request is advisory; the approval modal still shows.
  }
}

/** Human message from a Tauri invoke rejection (often a plain string). */
function invokeErrorMessage(err: unknown, fallback: string): string {
  if (err instanceof Error && err.message) return err.message;
  if (typeof err === "string" && err.trim()) return err;
  return fallback;
}

/** One approved device session on the live QR share. */
export interface QrSessionInfo {
  id: string | number;
  device: string;
  browser: string;
  ip: string;
  approved_at_unix_s: number;
}

/**
 * A live QR file share: anyone on the same Wi-Fi can open `url`
 * to download the shared item/files (and upload back when
 * `allow_upload`). File transfer only.
 */
export interface QrShareInfo {
  url: string;
  /** PIN the other device must type, or null when the share has none. */
  pin: string | null;
  expires_at_unix_s: number;
  file_count: number;
  total_bytes: number;
  /** Devices on this share may upload files back to this computer. */
  allow_upload: boolean;
  /** Each new device waits for approval here before it can download. */
  require_approval: boolean;
  /** Names of files received from devices on this share so far. */
  received_files: string[];
  /** Shared item/file names, when the backend reports them. */
  file_names?: string[];
  /**
   * Owner system name when this share relays another connected
   * system's item through this computer; absent = this computer.
   */
  source_name?: string;
  /** Approved device sessions; revoke ends one immediately. */
  sessions: QrSessionInfo[];
}

/** A device waiting for approval to use the live QR share. */
export interface QrPendingRequest {
  id: string | number;
  device: string;
  browser: string;
  ip: string;
  requested_at_unix_s: number;
  /** Shared item/file count, when the backend reports it. */
  file_count?: number;
}

/** Normalizes one approved-session entry; null when it has no id. */
export function normalizeQrSession(raw: unknown): QrSessionInfo | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const id = obj.id;
  if (typeof id !== "string" && typeof id !== "number") return null;
  if (typeof id === "string" && !id) return null;
  const str = (value: unknown): string =>
    typeof value === "string" ? value : "";
  const approved =
    obj.approved_at_unix_s ??
    obj.approvedAtUnixS ??
    obj.connected_at_unix_s ??
    obj.connectedAtUnixS;
  return {
    id,
    device: str(obj.device),
    browser: str(obj.browser),
    ip: str(obj.ip),
    approved_at_unix_s:
      typeof approved === "number" && Number.isFinite(approved) ? approved : 0,
  };
}

/**
 * Normalizes a raw QR-share reply, accepting snake_case or camelCase
 * field spellings like the other share replies. Returns null when
 * there is no usable URL (no share running / malformed reply).
 * Fields absent on older backends default to the safe reading: no
 * PIN, no approval gate, no uploads, nothing received.
 */
export function normalizeQrShareInfo(raw: unknown): QrShareInfo | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const url = obj.url;
  if (typeof url !== "string" || !url) return null;
  const num = (value: unknown): number =>
    typeof value === "number" && Number.isFinite(value) ? value : 0;
  const bool = (value: unknown, fallback: boolean): boolean =>
    typeof value === "boolean" ? value : fallback;
  const pinRaw = obj.pin;
  const pin =
    typeof pinRaw === "string" && pinRaw.trim()
      ? pinRaw.trim()
      : typeof pinRaw === "number" && Number.isFinite(pinRaw)
        ? String(pinRaw)
        : null;
  const receivedRaw = obj.received_files ?? obj.receivedFiles;
  const namesRaw = obj.file_names ?? obj.fileNames ?? obj.files ?? obj.names;
  const sourceRaw =
    obj.source_name ?? obj.sourceName ?? obj.owner_name ?? obj.ownerName;
  const fileNames = Array.isArray(namesRaw)
    ? namesRaw.filter((name): name is string => typeof name === "string")
    : undefined;
  return {
    url,
    pin,
    expires_at_unix_s: num(obj.expires_at_unix_s ?? obj.expiresAtUnixS),
    file_count: num(obj.file_count ?? obj.fileCount),
    total_bytes: num(obj.total_bytes ?? obj.totalBytes),
    allow_upload: bool(obj.allow_upload ?? obj.allowUpload, false),
    require_approval: bool(
      obj.require_approval ??
        obj.requireApproval ??
        obj.approval_required ??
        obj.approvalRequired,
      false,
    ),
    received_files: Array.isArray(receivedRaw)
      ? receivedRaw.filter((name): name is string => typeof name === "string")
      : [],
    ...(fileNames && fileNames.length > 0 ? { file_names: fileNames } : {}),
    ...(typeof sourceRaw === "string" && sourceRaw.trim()
      ? { source_name: sourceRaw.trim() }
      : {}),
    sessions: Array.isArray(obj.sessions)
      ? obj.sessions
          .map(normalizeQrSession)
          .filter((session): session is QrSessionInfo => session !== null)
      : [],
  };
}

/** Normalizes one raw pending-request reply; null when it has no id. */
export function normalizeQrPendingRequest(
  raw: unknown,
): QrPendingRequest | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const id = obj.id;
  if (typeof id !== "string" && typeof id !== "number") return null;
  if (typeof id === "string" && !id) return null;
  const str = (value: unknown): string =>
    typeof value === "string" ? value : "";
  const requested = obj.requested_at_unix_s ?? obj.requestedAtUnixS;
  const fileCount =
    obj.file_count ?? obj.fileCount ?? obj.item_count ?? obj.itemCount;
  return {
    id,
    device: str(obj.device),
    browser: str(obj.browser),
    ip: str(obj.ip),
    requested_at_unix_s:
      typeof requested === "number" && Number.isFinite(requested)
        ? requested
        : 0,
    ...(typeof fileCount === "number" && Number.isFinite(fileCount)
      ? { file_count: fileCount }
      : {}),
  };
}

export interface StartQrShareOptions {
  /** PIN for this share; null/omitted = no PIN (unless settings force one). */
  pin?: string | null;
  /** Let devices upload files back; omitted = allowed (settings still apply). */
  allowUpload?: boolean;
}

/**
 * Starts a temporary QR share for `paths`: the backend serves the
 * files on the local network and returns the link to encode. Throws
 * with a displayable message when sharing cannot start (including
 * browser preview, where there is no backend to serve files).
 */
export async function startQrShare(
  paths: string[],
  options?: StartQrShareOptions,
): Promise<QrShareInfo> {
  if (!isTauriRuntime()) {
    throw new Error("QR sharing needs the DriftPad app; it is not available in browser preview.");
  }
  let raw: unknown;
  try {
    raw = await invoke<unknown>("start_qr_share", {
      paths,
      pin: options?.pin ?? null,
      allowUpload: options?.allowUpload ?? true,
    });
  } catch (err) {
    throw new Error(invokeErrorMessage(err, "Could not start QR sharing."));
  }
  const info = normalizeQrShareInfo(raw);
  if (!info) throw new Error("QR sharing started but returned no link.");
  return info;
}

/**
 * A shared item owned by another connected system, identified the
 * same way as browse/download: owner peer id hex + item id +
 * relative path inside a shared folder (null = the whole item,
 * "" = a folder as ZIP, matching `download_shared_item`).
 */
export interface QrRemoteItem {
  ownerPeerIdHex: string;
  itemId: string;
  relPath: string | null;
  itemName: string;
  ownerName: string;
}

/**
 * Starts a QR share for another connected system's shared item:
 * downloads are prepared by the owner and relayed through this
 * computer to the scanning device. Approval happens here.
 */
export async function startQrShareRemote(
  remote: QrRemoteItem,
  options?: StartQrShareOptions,
): Promise<QrShareInfo> {
  if (!isTauriRuntime()) {
    throw new Error("QR sharing needs the DriftPad app; it is not available in browser preview.");
  }
  let raw: unknown;
  try {
    raw = await invoke<unknown>("start_qr_share_remote", {
      ownerPeerIdHex: remote.ownerPeerIdHex,
      itemId: remote.itemId,
      relPath: remote.relPath,
      pin: options?.pin ?? null,
      allowUpload: options?.allowUpload ?? true,
    });
  } catch (err) {
    throw new Error(invokeErrorMessage(err, "Could not start QR sharing."));
  }
  const info = normalizeQrShareInfo(raw);
  if (!info) throw new Error("QR sharing started but returned no link.");
  return info;
}

/** Stops the QR share; resolves false when none was running. */
export async function stopQrShare(): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  try {
    return await invoke<boolean>("stop_qr_share");
  } catch (err) {
    throw new Error(invokeErrorMessage(err, "Could not stop QR sharing."));
  }
}

/** The running QR share, or null when none (or on old backends). */
export async function fetchQrShareStatus(): Promise<QrShareInfo | null> {
  if (!isTauriRuntime()) return null;
  try {
    return normalizeQrShareInfo(await invoke<unknown>("qr_share_status"));
  } catch {
    return null;
  }
}

/** Devices waiting for approval on the live QR share (empty when none). */
export async function fetchQrPending(): Promise<QrPendingRequest[]> {
  if (!isTauriRuntime()) return [];
  try {
    const raw = await invoke<unknown>("qr_share_pending");
    const list = Array.isArray(raw)
      ? raw
      : raw && typeof raw === "object" && Array.isArray((raw as { pending?: unknown }).pending)
        ? (raw as { pending: unknown[] }).pending
        : [];
    return list
      .map(normalizeQrPendingRequest)
      .filter((req): req is QrPendingRequest => req !== null);
  } catch {
    return [];
  }
}

/**
 * Approves or rejects one pending QR-share device. Approved
 * devices can download the shared files (and upload back when the
 * share allows it). Resolves false when the request already
 * expired or was answered elsewhere.
 */
export async function respondQrRequest(
  id: string | number,
  approve: boolean,
): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  try {
    return await invoke<boolean>("respond_qr_share_request", {
      id,
      approve,
    });
  } catch {
    return false;
  }
}

/**
 * Revokes one approved QR session immediately (its downloads and
 * uploads stop). Resolves false when the session already ended.
 */
export async function revokeQrSession(id: string | number): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  try {
    return await invoke<boolean>("revoke_qr_session", { id });
  } catch {
    return false;
  }
}

/** One plugin registry row (Settings → Plugins). */
export interface PluginInfo {
  manifest: {
    id: string;
    name: string;
    version: string;
    description: string;
    capabilities: string[];
    author?: string;
    min_driftpad_version?: string;
    actions?: { id: string; title: string; capability: string }[];
    default_enabled?: boolean;
  };
  builtin: boolean;
  enabled: boolean;
}

const DEV_PLUGINS: PluginInfo[] = [
  {
    manifest: {
      id: "drift-island",
      name: "Drift Island",
      version: "1.1.0-beta.1",
      description:
        "Mascot pill overlay: connection status, transfer progress, approval shortcut.",
      capabilities: ["overlay", "status-read"],
    },
    builtin: true,
    enabled: true,
  },
  {
    manifest: {
      id: "system-status",
      name: "Battery & volume",
      version: "1.1.0-beta.1",
      description:
        "Shows this computer's battery/volume and shares it with connected systems.",
      capabilities: ["status-read"],
    },
    builtin: true,
    enabled: true,
  },
  {
    manifest: {
      id: "ping",
      name: "Ping (example)",
      version: "1.1.0-beta.1",
      description:
        "Example plugin: proves the registry, capability check and action dispatch.",
      capabilities: ["notifications"],
    },
    builtin: true,
    enabled: true,
  },
];

export async function fetchPlugins(): Promise<PluginInfo[]> {
  if (!isTauriRuntime()) return import.meta.env.DEV ? DEV_PLUGINS : [];
  try {
    return await invoke<PluginInfo[]>("list_plugins");
  } catch {
    return [];
  }
}

/** Runs an allowlisted built-in plugin action (e.g. ping). */
export async function runPluginAction(
  pluginId: string,
  action: string,
): Promise<string> {
  if (!isTauriRuntime()) return "Pong from the DriftPad mascot.";
  return invoke<string>("run_plugin_action", { pluginId, action });
}
