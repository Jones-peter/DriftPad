import type { ReactNode } from "react";

export type IconTone = "blue" | "green" | "amber" | "red" | "slate" | "teal";

interface GroupedSectionProps {
  title?: string;
  meta?: ReactNode;
  footer?: string;
  children: ReactNode;
}

export function GroupedSection({ title, meta, footer, children }: GroupedSectionProps) {
  return (
    <section className="dp-group">
      {(title || meta) && (
        <div className="dp-group-header">
          {title ? <h3 className="dp-group-title">{title}</h3> : <span />}
          {meta ? <span className="dp-group-meta">{meta}</span> : null}
        </div>
      )}
      <div className="dp-group-surface">{children}</div>
      {footer ? <p className="dp-group-footer">{footer}</p> : null}
    </section>
  );
}

interface GroupedIconBadgeProps {
  tone: IconTone;
  children: ReactNode;
}

export function GroupedIconBadge({ tone, children }: GroupedIconBadgeProps) {
  return <span className={`dp-icon-tile dp-icon-tile--${tone}`}>{children}</span>;
}

interface GroupedRowProps {
  icon?: ReactNode;
  title: ReactNode;
  description?: ReactNode;
  trailing?: ReactNode;
  disabled?: boolean;
}

export function GroupedRow({
  icon,
  title,
  description,
  trailing,
  disabled = false,
}: GroupedRowProps) {
  return (
    <div
      className={`dp-row ${icon ? "dp-row--with-icon" : ""}`}
      aria-disabled={disabled || undefined}
    >
      <div className="dp-row-left">
        {icon}
        <div className="dp-row-text">
          <div className="dp-row-title">{title}</div>
          {description ? <p className="dp-row-desc">{description}</p> : null}
        </div>
      </div>
      {trailing ? <div className="dp-row-right">{trailing}</div> : null}
    </div>
  );
}
