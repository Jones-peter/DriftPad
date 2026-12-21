import { DriftpadLogo } from "../DriftpadLogo";
import { t } from "../../i18n";

export function SplashScreen() {
  return (
    <div className="dp-splash" role="status" aria-live="polite">
      <DriftpadLogo size={52} />
      <h1 className="dp-splash-title">{t("loading.title")}</h1>
      <p className="dp-splash-status">{t("loading.status")}</p>
      <div className="dp-splash-bar" aria-hidden="true" />
    </div>
  );
}
