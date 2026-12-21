import type { ButtonHTMLAttributes, ReactNode } from "react";

export type ButtonVariant = "secondary" | "primary" | "warn" | "danger";
export type ButtonSize = "md" | "sm";

interface ActionButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant;
  size?: ButtonSize;
  children: ReactNode;
}

export function ActionButton({
  variant = "secondary",
  size = "md",
  className,
  children,
  type = "button",
  ...rest
}: ActionButtonProps) {
  const classes = [
    "dp-btn",
    variant !== "secondary" ? `dp-btn--${variant}` : "",
    size === "sm" ? "dp-btn--sm" : "",
    className ?? "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <button type={type} className={classes} {...rest}>
      {children}
    </button>
  );
}
