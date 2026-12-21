import { useEffect, useState } from "react";
import { t } from "./i18n";

type Theme = "light" | "dark";

export function App() {
  const [theme, setTheme] = useState<Theme>("dark");

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  const toggleTheme = () => {
    setTheme((prev) => (prev === "dark" ? "light" : "dark"));
  };

  return (
    <div className="dp-shell">
      <header className="dp-topbar">
        <div className="dp-brand">
          <h1>{t("app.title")}</h1>
          <span className="dp-tagline">{t("app.tagline")}</span>
        </div>

        <div className="dp-controls">
          <div className="dp-status-pill" role="status" aria-live="polite">
            <span className="dp-status-dot" aria-hidden="true" />
            <span>{t("status.local")}</span>
            <span className="dp-mono">v1</span>
          </div>

          <button
            type="button"
            className="dp-button"
            onClick={toggleTheme}
            aria-label={theme === "dark" ? t("theme.toggle.toLight") : t("theme.toggle.toDark")}
          >
            {theme === "dark" ? t("theme.toggle.toLight") : t("theme.toggle.toDark")}
          </button>
        </div>
      </header>

      <main className="dp-desk" aria-label={t("desk.ariaLabel")}>
        <div className="dp-monitors">
          <section className="dp-monitor dp-monitor--primary" aria-label={t("desk.primaryScreen")}>
            <span className="dp-monitor-title">{t("desk.primaryScreen")}</span>
            <span className="dp-monitor-meta">{t("role.server")}</span>
          </section>

          <div className="dp-seam" aria-hidden="true" />

          <section className="dp-monitor dp-monitor--remote" aria-label={t("desk.remoteScreen")}>
            <span className="dp-monitor-title">{t("desk.remoteScreen")}</span>
            <span className="dp-monitor-meta">{t("desk.remoteHint")}</span>
          </section>
        </div>
      </main>
    </div>
  );
}
