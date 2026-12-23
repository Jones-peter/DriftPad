import { DriftpadLogo } from "../DriftpadLogo";
import {
  CheckIcon,
  ChevronRightIcon,
  CopyIcon,
  DeskIcon,
  GlobeIcon,
  NetworkIcon,
  RadarIcon,
  SettingsIcon,
  ShieldCheckIcon,
  TransferIcon,
} from "../ui/Icons";
import { DeviceIllustration } from "../ui/Illustrations";
import { t } from "../../i18n";

export type ActiveTab = "home" | "arrange" | "transfers" | "settings";

interface AppSidebarProps {
  activeTab: ActiveTab;
  onTabChange: (tab: ActiveTab) => void;
  /** Real merged device count (discovered + trusted + live), for the badge. */
  deviceCount: number;
  /** QUIC listener state — drives the Local Network status. */
  quicListening: boolean;
  lanAddress: string;
  discoveryEnabled: boolean;
  ownName: string;
  ownPlatform: string;
  connectionNumber: string;
  ownNumberCopied: boolean;
  onCopyOwnNumber: () => void;
  version: string;
}

const NAV_ITEMS: Array<{ value: ActiveTab; label: string; icon: React.ReactNode }> = [
  { value: "home", label: t("nav.home"), icon: <RadarIcon size={18} /> },
  { value: "arrange", label: t("nav.arrange"), icon: <DeskIcon size={18} /> },
  { value: "transfers", label: t("nav.transfers"), icon: <TransferIcon size={18} /> },
  { value: "settings", label: t("nav.settings"), icon: <SettingsIcon size={18} /> },
];

/**
 * Concept-2 left sidebar: brand, primary navigation (existing pages
 * only), real network status, Secure Link card, and this computer.
 * Collapses to an icon rail at narrow widths (see tokens.css).
 */
export function AppSidebar({
  activeTab,
  onTabChange,
  deviceCount,
  quicListening,
  lanAddress,
  discoveryEnabled,
  ownName,
  ownPlatform,
  connectionNumber,
  ownNumberCopied,
  onCopyOwnNumber,
  version,
}: AppSidebarProps) {
  return (
    <aside className="dp-sidebar">
      <div className="dp-brand">
        <DriftpadLogo size={40} />
        <div className="dp-brand-text">
          <h1 className="dp-brand-name">{t("app.title")}</h1>
          <span className="dp-brand-sub">
            {t("app.tagline")}
            <span className="dp-brand-version dp-mono">v{version}</span>
          </span>
        </div>
      </div>

      <nav className="dp-side-nav" aria-label="Primary navigation">
        {NAV_ITEMS.map((item) => (
          <button
            key={item.value}
            type="button"
            className="dp-side-nav-item"
            aria-current={activeTab === item.value ? "page" : undefined}
            title={item.label}
            onClick={() => onTabChange(item.value)}
          >
            <span className="dp-side-nav-icon">{item.icon}</span>
            <span className="dp-side-nav-label">{item.label}</span>
            {item.value === "home" && deviceCount > 0 && (
              <span className="dp-side-nav-badge">{deviceCount}</span>
            )}
          </button>
        ))}
      </nav>

      <div className="dp-side-section">
        <h2 className="dp-side-section-title">{t("nav.network")}</h2>
        <div className="dp-side-net-row">
          <span className="dp-side-net-icon">
            <NetworkIcon size={17} />
          </span>
          <span className="dp-side-net-text">
            <strong>{t("nav.localNetwork")}</strong>
            <span className="dp-side-net-status">
              <span
                className={`dp-status-dot ${quicListening ? "dp-status-dot--on" : "dp-status-dot--off"}`}
                aria-hidden="true"
              />
              {quicListening ? t("nav.connected") : t("nav.offline")}
              {lanAddress ? (
                <span className="dp-mono dp-side-net-addr">
                  {" · "}
                  {lanAddress.replace(/:\d+$/, "")}
                </span>
              ) : null}
            </span>
          </span>
        </div>
        <div className="dp-side-net-row">
          <span className="dp-side-net-icon">
            <GlobeIcon size={17} />
          </span>
          <span className="dp-side-net-text">
            <strong>mDNS / Bonjour</strong>
            <span className="dp-side-net-status">
              {discoveryEnabled ? t("nav.discoveryOn") : t("nav.discoveryOff")}
            </span>
          </span>
        </div>
      </div>

      <div className="dp-secure-card">
        <span className="dp-secure-icon">
          <ShieldCheckIcon size={19} />
        </span>
        <div className="dp-secure-text">
          <strong>{t("nav.secureLink")}</strong>
          <p>{t("nav.secureLinkBody")}</p>
          <button
            type="button"
            className="dp-secure-link"
            onClick={() => onTabChange("settings")}
          >
            {t("nav.secureLinkAction")}
            <ChevronRightIcon size={13} />
          </button>
        </div>
      </div>

      <div className="dp-side-spacer" />

      <div className="dp-own-card">
        <span className="dp-own-thumb" aria-hidden="true">
          <DeviceIllustration tone="self" size={46} variant="monitor" />
          <span
            className={`dp-status-dot dp-own-dot ${quicListening ? "dp-status-dot--on" : "dp-status-dot--off"}`}
          />
        </span>
        <span className="dp-own-text">
          <strong className="dp-own-name">{ownName}</strong>
          <span className="dp-own-sub">
            {t("home.thisComputer")}
            {ownPlatform ? ` · ${ownPlatform}` : ""}
          </span>
          <button
            type="button"
            className="dp-own-number"
            onClick={onCopyOwnNumber}
            title={t("home.radarCopyOwn")}
            aria-label={`${t("home.connectionNumber")} ${connectionNumber}. ${t("home.radarCopyOwn")}`}
          >
            <span className="dp-mono">{connectionNumber}</span>
            {ownNumberCopied ? <CheckIcon size={12} /> : <CopyIcon size={12} />}
          </button>
        </span>
      </div>
    </aside>
  );
}
