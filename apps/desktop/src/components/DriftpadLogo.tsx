import { useId } from "react";

/** DriftPad mark: blue gradient tile with a white "D" whose counter is a screen. */
export function DriftpadLogo({ size = 32 }: { size?: number }) {
  const rawId = useId().replace(/[^a-zA-Z0-9]/g, "");
  const gid = `dp-logo-${rawId}`;
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 64 64"
      fill="none"
      aria-hidden="true"
      style={{ flexShrink: 0, display: "block" }}
    >
      <defs>
        <linearGradient id={gid} x1="6" y1="4" x2="58" y2="60" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#3d8bff" />
          <stop offset="55%" stopColor="#0066ff" />
          <stop offset="100%" stopColor="#0043c4" />
        </linearGradient>
      </defs>
      <rect x="3" y="3" width="58" height="58" rx="15" fill={`url(#${gid})`} />
      <rect x="3" y="3" width="58" height="58" rx="15" stroke="#ffffff" strokeOpacity="0.35" />
      <path
        d="M20 15h13.5c10.6 0 17.5 7.3 17.5 17s-6.9 17-17.5 17H20V15Zm8.5 8v18h4.6c5.8 0 9.4-3.6 9.4-9s-3.6-9-9.4-9h-4.6Z"
        fill="#ffffff"
        fillRule="evenodd"
      />
      {/* cursor dot travelling through the D */}
      <circle cx="47.5" cy="32" r="3" fill="#bcd9ff" />
    </svg>
  );
}
