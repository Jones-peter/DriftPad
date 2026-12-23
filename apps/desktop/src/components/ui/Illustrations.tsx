import { useId } from "react";

/**
 * Hand-crafted premium device illustrations, drawn in code (Concept 2).
 * Detailed laptop / desktop / monitor artwork: gradient screens with a
 * soft wave + gloss sweep, dark bezels, keyboard decks, tower units and
 * floor shadows. Presentation only — the variant is generic device art,
 * never a claim about a peer's platform.
 */

export type DeviceVariant = "laptop" | "monitor" | "desktop";

interface DeviceIllustrationProps {
  /** Screen palette index 0-5, or "self" for this computer. */
  tone?: number | "self";
  /** Rendered width in px; height follows the artwork ratio. */
  size?: number;
  variant?: DeviceVariant;
  /** Greyed-out artwork for offline devices. */
  muted?: boolean;
}

/** Screen gradient palettes [deep, mid, light] per tone. */
const SCREEN_PALETTES: Array<[string, string, string]> = [
  ["#0b4fd6", "#2f7df6", "#bcd9ff"],
  ["#0a6e63", "#18a999", "#c2f0e7"],
  ["#5b3fd4", "#8b6ff0", "#ddd2ff"],
  ["#b45309", "#f59e0b", "#fde6bd"],
  ["#0e7490", "#22a8cf", "#c4ecfa"],
  ["#be3455", "#f06a8a", "#ffd3de"],
];
const SELF_PALETTE: [string, string, string] = ["#0647c9", "#1f6bff", "#a9ccff"];

function ScreenArt({
  x,
  y,
  w,
  h,
  rx,
  gid,
  muted,
}: {
  x: number;
  y: number;
  w: number;
  h: number;
  rx: number;
  gid: string;
  muted?: boolean;
}) {
  const clipId = `${gid}-clip`;
  return (
    <>
      <clipPath id={clipId}>
        <rect x={x} y={y} width={w} height={h} rx={rx} />
      </clipPath>
      <g clipPath={`url(#${clipId})`} opacity={muted ? 0.45 : 1}>
        <rect x={x} y={y} width={w} height={h} fill={`url(#${gid})`} />
        {/* soft wave layers across the wallpaper */}
        <path
          d={`M${x} ${y + h * 0.72} C ${x + w * 0.3} ${y + h * 0.42}, ${x + w * 0.55} ${y + h * 0.95}, ${x + w} ${y + h * 0.55} L${x + w} ${y + h} L${x} ${y + h} Z`}
          fill="#ffffff"
          opacity="0.22"
        />
        <path
          d={`M${x} ${y + h * 0.88} C ${x + w * 0.35} ${y + h * 0.6}, ${x + w * 0.6} ${y + h * 1.05}, ${x + w} ${y + h * 0.78} L${x + w} ${y + h} L${x} ${y + h} Z`}
          fill="#ffffff"
          opacity="0.3"
        />
        {/* diagonal gloss sweep */}
        <path
          d={`M${x + w * 0.08} ${y + h} L${x + w * 0.52} ${y} L${x + w * 0.78} ${y} L${x + w * 0.34} ${y + h} Z`}
          fill="#ffffff"
          opacity="0.16"
        />
        {/* menu bar hint */}
        <rect x={x} y={y} width={w} height={Math.max(2.4, h * 0.07)} fill="#ffffff" opacity="0.35" />
      </g>
    </>
  );
}

export function DeviceIllustration({
  tone = 0,
  size = 72,
  variant = "laptop",
  muted = false,
}: DeviceIllustrationProps) {
  const rawId = useId().replace(/[^a-zA-Z0-9]/g, "");
  const gid = `dp-screen-${rawId}`;
  const palette =
    tone === "self" ? SELF_PALETTE : (SCREEN_PALETTES[tone % SCREEN_PALETTES.length] as [string, string, string]);
  const bezel = muted ? "#8a919e" : "#23272f";
  const body = muted ? "#c3c9d4" : "#3a404c";
  const bodyDark = muted ? "#a7aeba" : "#272c36";

  return (
    <svg
      width={size}
      height={Math.round(size * 0.72)}
      viewBox="0 0 140 101"
      fill="none"
      aria-hidden="true"
      focusable="false"
      style={{ display: "block", flexShrink: 0 }}
    >
      <defs>
        <linearGradient id={gid} x1="0" y1="0" x2="1" y2="1">
          <stop offset="0%" stopColor={palette[2]} />
          <stop offset="45%" stopColor={palette[1]} />
          <stop offset="100%" stopColor={palette[0]} />
        </linearGradient>
        <linearGradient id={`${gid}-deck`} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor={muted ? "#d6dbe4" : "#565e6d"} />
          <stop offset="100%" stopColor={bodyDark} />
        </linearGradient>
      </defs>

      {/* floor shadow */}
      <ellipse cx="70" cy="94" rx="52" ry="5" fill="#0f2a5c" opacity={muted ? 0.08 : 0.16} />

      {variant === "laptop" && (
        <>
          <rect x="24" y="10" width="92" height="62" rx="7" fill={bezel} />
          <rect x="24" y="10" width="92" height="62" rx="7" stroke="#ffffff" strokeOpacity="0.25" />
          <ScreenArt x={28.5} y={14.5} w={83} h={53} rx={4} gid={gid} muted={muted} />
          <circle cx="70" cy="12.2" r="1.1" fill="#9fb4d8" opacity="0.9" />
          {/* hinge + keyboard deck in perspective */}
          <path d="M18 74h104l7 11a4 4 0 0 1-3.4 6H14.4a4 4 0 0 1-3.4-6L18 74Z" fill={`url(#${gid}-deck)`} />
          <path d="M18 74h104l2.2 3.5H15.8L18 74Z" fill="#ffffff" opacity="0.18" />
          <rect x="58" y="79" width="24" height="5.5" rx="2.4" fill="#ffffff" opacity="0.28" />
          {[0, 1, 2, 3, 4, 5].map((i) => (
            <rect key={i} x={30 + i * 13.4} y="75.6" width="9" height="1.7" rx="0.85" fill="#ffffff" opacity="0.16" />
          ))}
        </>
      )}

      {variant === "monitor" && (
        <>
          <rect x="14" y="8" width="112" height="70" rx="8" fill={bezel} />
          <rect x="14" y="8" width="112" height="70" rx="8" stroke="#ffffff" strokeOpacity="0.25" />
          <ScreenArt x={18.5} y={12.5} w={103} h={61} rx={5} gid={gid} muted={muted} />
          <path d="M63 78h14l2.5 9h-19L63 78Z" fill={body} />
          <rect x="44" y="87" width="52" height="5" rx="2.5" fill={bodyDark} />
          <rect x="44" y="87" width="52" height="2" rx="1" fill="#ffffff" opacity="0.2" />
        </>
      )}

      {variant === "desktop" && (
        <>
          {/* tower */}
          <rect x="8" y="18" width="30" height="70" rx="5" fill={bodyDark} />
          <rect x="8" y="18" width="30" height="70" rx="5" stroke="#ffffff" strokeOpacity="0.2" />
          <rect x="13" y="24" width="20" height="3" rx="1.5" fill="#ffffff" opacity="0.22" />
          <rect x="13" y="31" width="20" height="3" rx="1.5" fill="#ffffff" opacity="0.14" />
          <circle cx="23" cy="76" r="4.6" stroke={muted ? "#d6dbe4" : palette[1]} strokeWidth="2" opacity="0.95" />
          <circle cx="23" cy="76" r="1.4" fill={muted ? "#d6dbe4" : palette[1]} />
          {/* monitor */}
          <rect x="46" y="14" width="86" height="56" rx="7" fill={bezel} />
          <rect x="46" y="14" width="86" height="56" rx="7" stroke="#ffffff" strokeOpacity="0.25" />
          <ScreenArt x={50.5} y={18.5} w={77} h={47} rx={4} gid={gid} muted={muted} />
          <path d="M83 70h12l2.2 10H80.8L83 70Z" fill={body} />
          <rect x="64" y="80" width="50" height="5" rx="2.5" fill={bodyDark} />
          <rect x="64" y="80" width="50" height="2" rx="1" fill="#ffffff" opacity="0.2" />
        </>
      )}
    </svg>
  );
}

/**
 * Picks generic device art from the display name only (e.g. a machine
 * literally called "Office Desktop" gets desktop art). This never
 * asserts an OS/platform — that is shown only from daemon data.
 */
export function deviceVariantFor(name: string, key: string): DeviceVariant {
  const lower = name.toLowerCase();
  if (/(desktop|tower|workstation|\bpc\b|imac|studio display)/.test(lower)) return "desktop";
  if (/(laptop|macbook|thinkpad|notebook|chromebook|xps|surface)/.test(lower)) return "laptop";
  if (/(monitor|display|screen)/.test(lower)) return "monitor";
  let hash = 0;
  for (let i = 0; i < key.length; i++) hash = (hash * 31 + key.charCodeAt(i)) >>> 0;
  return hash % 3 === 0 ? "monitor" : "laptop";
}

/** Two devices exchanging a file — Transfers dropzone / empty state. */
export function TransferIllustration({ size = 96 }: { size?: number }) {
  return (
    <svg width={size} height={Math.round(size * 0.78)} viewBox="0 0 140 109" fill="none" aria-hidden="true" focusable="false">
      <circle cx="70" cy="52" r="48" fill="#e8f1ff" />
      <circle cx="70" cy="52" r="48" stroke="#c9defc" strokeDasharray="3 5" />
      <g transform="translate(2 34) scale(0.62)">
        <DeviceIllustration tone={0} size={140} variant="laptop" />
      </g>
      <g transform="translate(56 34) scale(0.62)">
        <DeviceIllustration tone={1} size={140} variant="monitor" />
      </g>
      <path d="M58 30h24m0 0-6-6m6 6-6 6" stroke="#0066ff" strokeWidth="3" strokeLinecap="round" strokeLinejoin="round" />
      <path d="M82 44H58m0 0 6-6m-6 6 6 6" stroke="#0066ff" strokeWidth="3" strokeLinecap="round" strokeLinejoin="round" opacity="0.4" />
    </svg>
  );
}

/** Shield + device — pairing consent dialog. */
export function PairingIllustration({ size = 84 }: { size?: number }) {
  const rawId = useId().replace(/[^a-zA-Z0-9]/g, "");
  const gid = `dp-pair-${rawId}`;
  return (
    <svg width={size} height={Math.round(size * 0.86)} viewBox="0 0 140 120" fill="none" aria-hidden="true" focusable="false">
      <defs>
        <linearGradient id={gid} x1="0" y1="0" x2="1" y2="1">
          <stop offset="0%" stopColor="#2fbf71" />
          <stop offset="100%" stopColor="#128a43" />
        </linearGradient>
      </defs>
      <circle cx="66" cy="56" r="50" fill="#e7f6ec" />
      <circle cx="66" cy="56" r="50" stroke="#bfe6cc" strokeDasharray="3 5" />
      <g transform="translate(6 26) scale(0.86)">
        <DeviceIllustration tone="self" size={140} variant="laptop" />
      </g>
      <path
        d="M104 62l17 6.2v11.6c0 11.2-7.1 19-17 23.2-9.9-4.2-17-12-17-23.2V68.2L104 62Z"
        fill={`url(#${gid})`}
        stroke="#ffffff"
        strokeWidth="3.5"
        strokeLinejoin="round"
      />
      <path d="m95.5 82.5 6 6 11-11.5" stroke="#ffffff" strokeWidth="4" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

/** Two monitors side by side — Desk toolbar accent. */
export function DeskIllustration({ size = 72 }: { size?: number }) {
  return (
    <svg width={size} height={Math.round(size * 0.72)} viewBox="0 0 140 101" fill="none" aria-hidden="true" focusable="false">
      <circle cx="70" cy="50" r="47" fill="#e8f1ff" />
      <g transform="translate(-16 22) scale(0.62)">
        <DeviceIllustration tone={0} size={140} variant="monitor" />
      </g>
      <g transform="translate(52 22) scale(0.62)">
        <DeviceIllustration tone={2} size={140} variant="monitor" />
      </g>
      <path d="M64 44l13 20 3.8-8.4 8.6-3L64 44Z" fill="#14181f" stroke="#ffffff" strokeWidth="2.4" strokeLinejoin="round" />
    </svg>
  );
}
