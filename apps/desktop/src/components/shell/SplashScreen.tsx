import { Mascot, MASCOT_SIZE } from "../ui/Mascot";
import { t } from "../../i18n";

export function SplashScreen() {
  return (
    <div className="dp-splash" role="status" aria-live="polite">
      <Mascot pose="searching" size={MASCOT_SIZE.hero} />
      <h1 className="dp-splash-title">{t("loading.title")}</h1>
      <p className="dp-splash-status">{t("loading.status")}</p>
      <div className="dp-splash-bar" aria-hidden="true" />
    </div>
  );
}
