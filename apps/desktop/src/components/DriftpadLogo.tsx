import { useId } from "react";

/**
 * DriftPad mark (Concept 01): a bold D formed by two screens — the deep-blue
 * left screen with its base bar, the lighter D-bowl right screen — with a
 * cursor crossing the gap between them. Mirrors site/public/logo.svg and
 * apps/desktop/src-tauri/icons/icon.svg; keep the paths in sync.
 */
export function DriftpadLogo({ size = 32 }: { size?: number }) {
  const rawId = useId().replace(/[^a-zA-Z0-9]/g, "");
  const screenId = `dp-screen-${rawId}`;
  const bowlId = `dp-bowl-${rawId}`;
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
        <linearGradient id={screenId} x1="7" y1="7" x2="27" y2="55" gradientUnits="userSpaceOnUse">
          <stop offset="0" stopColor="#0b63f6" />
          <stop offset="1" stopColor="#004fc4" />
        </linearGradient>
        <linearGradient id={bowlId} x1="32" y1="7" x2="57" y2="55" gradientUnits="userSpaceOnUse">
          <stop offset="0" stopColor="#00a6ff" />
          <stop offset="1" stopColor="#0066cc" />
        </linearGradient>
      </defs>
      {/* Left screen (first computer) with its base bar */}
      <path d="M14 7h13v37H7V14q0-7 7-7Z" fill={`url(#${screenId})`} />
      <path d="M7 48h20v7H12q-5 0-5-5v-2Z" fill={`url(#${screenId})`} />
      {/* Right screen: the bowl of the D (second computer) */}
      <path
        fillRule="evenodd"
        d="M32 7a25 24 0 0 1 0 48V7Zm0 13a13 11 0 0 1 0 22V20Z"
        fill={`url(#${bowlId})`}
      />
      {/* Cursor crossing the gap between the two screens */}
      <path
        d="M27.5 23 45 33l-8 2 5.5 11-7 2.5L32 38.5 27.5 23Z"
        fill="#0066e0"
        stroke="#ffffff"
        strokeWidth="2.2"
        strokeLinejoin="round"
      />
    </svg>
  );
}
