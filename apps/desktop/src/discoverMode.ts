/**
 * Discover page mode model (SHAREit-style Send / Receive):
 *
 * - "connect"        — this computer is the controller: radar of online
 *                      systems, tap a row in the side list to request a
 *                      connection (the other side approves every time).
 * - "get-connected"  — this computer is the client: it shows its own
 *                      connection number and waits for requests, which
 *                      always pop up as an approval modal (App.tsx).
 *
 * The chosen mode is a UI preference persisted in localStorage and
 * pushed best-effort to the backend (`set_discover_mode`), which stores
 * it, exposes it in the snapshot, and advertises it in the discovery
 * beacon. It is advisory only: the backend never auto-rejects inbound
 * requests based on mode (approval every time, and a machine that has
 * not pushed a mode yet must stay reachable). The live session always
 * wins over the stored mode:
 * while another system controls this one the client-connected view is
 * forced, and while this system controls another the connect view is
 * forced (one-to-one: no receiving while controlling, and vice versa).
 */

export type DiscoverMode = "connect" | "get-connected";

export const DISCOVER_MODE_STORAGE_KEY = "driftpad.discoverMode.v1";

export function parseDiscoverMode(value: string | null | undefined): DiscoverMode {
  return value === "get-connected" ? "get-connected" : "connect";
}

export function loadDiscoverMode(): DiscoverMode {
  try {
    return parseDiscoverMode(window.localStorage.getItem(DISCOVER_MODE_STORAGE_KEY));
  } catch {
    return "connect";
  }
}

export function storeDiscoverMode(mode: DiscoverMode): void {
  try {
    window.localStorage.setItem(DISCOVER_MODE_STORAGE_KEY, mode);
  } catch {
    // Private-mode / storage-disabled webviews: mode just won't persist.
  }
}

/**
 * The mode actually shown. A live session overrides the stored choice so
 * the UI can never offer connect options while controlled, or a waiting
 * screen while controlling another system.
 */
export function resolveEffectiveMode(input: {
  stored: DiscoverMode;
  controlled: boolean;
  controlling: boolean;
}): DiscoverMode {
  if (input.controlled) return "get-connected";
  if (input.controlling) return "connect";
  return input.stored;
}
