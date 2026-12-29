import { useEffect, useState } from "react";

import {
  checkForGithubUpdate,
  downloadAndInstallUpdate,
  installSignedUpdate,
  openExternalUrl,
  parseUpdateChannel,
  type UpdateCheckResult,
} from "../daemonClient";
import { ActionButton } from "./ui/ActionButton";
import { Mascot, MASCOT_SIZE } from "./ui/Mascot";
import { NoticeBanner } from "./ui/NoticeBanner";

interface UpdateBannerProps {
  /** Running app version (snapshot.version). */
  currentVersion: string;
  /** Persisted settings.update_channel; unknown values mean stable. */
  updateChannel?: string | null;
}

/**
 * Startup update banner: checks the configured channel once on mount
 * and, when a newer build exists, offers the verified installer
 * download. Silent when up to date or when the check fails (offline
 * must never nag). Settings keeps the manual "Check for updates" flow.
 *
 * Wired in App.tsx under the topbar, after the snapshot loads.
 */
export function UpdateBanner({ currentVersion, updateChannel }: UpdateBannerProps) {
  const [result, setResult] = useState<UpdateCheckResult | null>(null);
  const [dismissed, setDismissed] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [message, setMessage] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    checkForGithubUpdate(currentVersion, parseUpdateChannel(updateChannel))
      .then((info) => {
        if (!cancelled && info.hasUpdate) setResult(info);
      })
      .catch(() => {
        // Offline / no release yet: stay silent.
      });
    return () => {
      cancelled = true;
    };
  }, [currentVersion, updateChannel]);

  if (!result || dismissed) return null;

  const label = result.latestVersion
    ? `Update available: v${result.currentVersion} → v${result.latestVersion}`
    : `A new DriftPad ${result.channel ?? "stable"} build is available`;

  return (
    <NoticeBanner tone="info">
      <span className="dp-notice-with-mascot">
        <Mascot pose="success" size={MASCOT_SIZE.inline} />
        <span>
          {label}.
          {message ? ` ${message}` : ""} Signed release — signature and checksum verified before install; unsigned builds are refused.
        </span>
      {result.installerUrl ? (
        <ActionButton
          size="sm"
          variant="primary"
          disabled={installing}
          onClick={async () => {
            if (!result.installerUrl) return;
            setInstalling(true);
            try {
              if (await installSignedUpdate()) return;
              setMessage(
                await downloadAndInstallUpdate(
                  result.installerUrl,
                  result.sha256SumsUrl,
                ),
              );
            } catch (err) {
              setMessage(
                err instanceof Error ? err.message : "Update download failed.",
              );
            } finally {
              setInstalling(false);
            }
          }}
        >
          {installing ? "Downloading..." : "Update & restart"}
        </ActionButton>
      ) : (
        <ActionButton
          size="sm"
          variant="primary"
          onClick={() => void openExternalUrl(result.releaseUrl)}
        >
          View release
        </ActionButton>
      )}{" "}
        <ActionButton size="sm" onClick={() => setDismissed(true)}>
          Later
        </ActionButton>
      </span>
    </NoticeBanner>
  );
}
