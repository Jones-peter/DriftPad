import { DriftpadLogo } from "../DriftpadLogo";
import {
  DeskIcon,
  HomeIcon,
  MonitorBadgeIcon,
  ReturnHomeIcon,
  SettingsIcon,
  TransferIcon,
} from "../ui/Icons";
import { SegmentedControl, type SegmentedOption } from "../ui/SegmentedControl";
import { t } from "../../i18n";

export type ActiveTab = "home" | "arrange" | "transfers" | "settings";

interface AppHeaderProps {
  activeTab: ActiveTab;
  onTabChange: (tab: ActiveTab) => void;
  onIdentify: () => void;
  onPanicRelease: () => void;
  panicHotkey: string;
}

const NAV_OPTIONS: SegmentedOption<ActiveTab>[] = [
  { value: "home", label: t("nav.home"), icon: <HomeIcon size={14} /> },
  { value: "arrange", label: t("nav.arrange"), icon: <DeskIcon size={14} /> },
  { value: "transfers", label: t("nav.transfers"), icon: <TransferIcon size={14} /> },
  { value: "settings", label: t("nav.settings"), icon: <SettingsIcon size={14} /> },
];

export function AppHeader({
  activeTab,
  onTabChange,
  onIdentify,
  onPanicRelease,
  panicHotkey,
}: AppHeaderProps) {
  return (
    <header className="dp-header">
      <div className="dp-brand">
        <DriftpadLogo size={26} />
        <h1 className="dp-brand-name">{t("app.title")}</h1>
      </div>

      <SegmentedControl
        options={NAV_OPTIONS}
        value={activeTab}
        onChange={onTabChange}
        ariaLabel="Primary navigation"
      />

      <div className="dp-header-actions">
        <button
          type="button"
          className="dp-toolbar-btn"
          title="Show screen numbers on every connected display"
          onClick={onIdentify}
        >
          <MonitorBadgeIcon size={14} />
          <span>{t("action.identify")}</span>
        </button>

        <button
          type="button"
          className="dp-toolbar-btn"
          title={`Return cursor and keyboard to this computer (${panicHotkey})`}
          onClick={onPanicRelease}
        >
          <ReturnHomeIcon size={14} />
          <span>{t("action.panicRelease")}</span>
        </button>
      </div>
    </header>
  );
}
