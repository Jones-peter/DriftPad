import type { ReactNode } from "react";

export type BadgeTone = "neutral" | "ok" | "warn" | "locked";

interface StatusBadgeProps {
  tone?: BadgeTone;
  children: ReactNode;
}

export function StatusBadge({ tone = "neutral", children }: StatusBadgeProps) {
  const cls = tone === "neutral" ? "dp-badge" : `dp-badge dp-badge--${tone}`;
  return <span className={cls}>{children}</span>;
}
