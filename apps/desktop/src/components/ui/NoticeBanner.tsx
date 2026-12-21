import type { ReactNode } from "react";

export type NoticeTone = "info" | "ok" | "warn";

interface NoticeBannerProps {
  tone?: NoticeTone;
  children: ReactNode;
}

export function NoticeBanner({ tone = "info", children }: NoticeBannerProps) {
  const cls = tone === "info" ? "dp-notice" : `dp-notice dp-notice--${tone}`;
  return (
    <div className={cls} role="status">
      {children}
    </div>
  );
}
