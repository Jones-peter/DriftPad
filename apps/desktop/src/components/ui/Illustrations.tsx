/**
 * Hand-crafted flat SVG illustrations, drawn in code. One consistent style:
 * solid muted fills, 1.8px rounded strokes, no gradients, no stock imagery.
 */

interface DeviceIllustrationProps {
  /** Avatar tone index 0-5, or "self" for this computer. */
  tone?: number | "self";
  size?: number;
  /** Laptop (default) or desktop monitor shape. */
  variant?: "laptop" | "monitor";
}

const TONE_FILLS = ["#36536e", "#3d5c48", "#5c4763", "#6e5136", "#3c4a63", "#54604f"];

/** Small flat laptop/monitor illustration used for devices everywhere. */
export function DeviceIllustration({
  tone = 0,
  size = 34,
  variant = "laptop",
}: DeviceIllustrationProps) {
  const fill = tone === "self" ? "#1c1c1e" : (TONE_FILLS[tone % TONE_FILLS.length] as string);
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 48 48"
      fill="none"
      aria-hidden="true"
      focusable="false"
    >
      {variant === "laptop" ? (
        <>
          <rect x="9" y="10" width="30" height="21" rx="3" fill={fill} />
          <rect x="12.5" y="13.5" width="23" height="14" rx="1.6" fill="#ffffff" opacity="0.92" />
          <rect x="15.5" y="16.5" width="10" height="2.4" rx="1.2" fill={fill} opacity="0.55" />
          <rect x="15.5" y="21" width="15" height="2.4" rx="1.2" fill={fill} opacity="0.3" />
          <path
            d="M6 35.5h36l-2.6 3.4a2 2 0 0 1-1.6.8H10.2a2 2 0 0 1-1.6-.8L6 35.5Z"
            fill={fill}
            opacity="0.82"
          />
          <rect x="20.5" y="36.6" width="7" height="1.8" rx="0.9" fill="#ffffff" opacity="0.65" />
        </>
      ) : (
        <>
          <rect x="7" y="9" width="34" height="24" rx="3.5" fill={fill} />
          <rect x="10.5" y="12.5" width="27" height="17" rx="1.8" fill="#ffffff" opacity="0.92" />
          <rect x="14" y="16" width="11" height="2.6" rx="1.3" fill={fill} opacity="0.55" />
          <rect x="14" y="21" width="17" height="2.6" rx="1.3" fill={fill} opacity="0.3" />
          <path d="M24 33v4.5" stroke={fill} strokeWidth="3" strokeLinecap="round" />
          <path d="M16 40.5h16" stroke={fill} strokeWidth="3" strokeLinecap="round" />
        </>
      )}
    </svg>
  );
}

/** Two devices exchanging a file — Transfers dropzone / empty state. */
export function TransferIllustration({ size = 84 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 96 96"
      fill="none"
      aria-hidden="true"
      focusable="false"
    >
      <circle cx="48" cy="48" r="44" fill="#eaf3ff" />
      <rect x="14" y="34" width="26" height="19" rx="3" fill="#36536e" />
      <rect x="17.5" y="37.5" width="19" height="12" rx="1.6" fill="#ffffff" opacity="0.92" />
      <path d="M11 56h32l-2.4 3a2 2 0 0 1-1.6.8H15a2 2 0 0 1-1.6-.8L11 56Z" fill="#36536e" opacity="0.82" />
      <rect x="56" y="34" width="26" height="19" rx="3" fill="#3d5c48" />
      <rect x="59.5" y="37.5" width="19" height="12" rx="1.6" fill="#ffffff" opacity="0.92" />
      <path d="M53 56h32l-2.4 3a2 2 0 0 1-1.6.8H57a2 2 0 0 1-1.6-.8L53 56Z" fill="#3d5c48" opacity="0.82" />
      <path
        d="M42 40h10m0 0-3.4-3.4M52 40l-3.4 3.4"
        stroke="#0066cc"
        strokeWidth="2.4"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="M54 47H44m0 0 3.4-3.4M44 47l3.4 3.4"
        stroke="#0066cc"
        strokeWidth="2.4"
        strokeLinecap="round"
        strokeLinejoin="round"
        opacity="0.45"
      />
      <rect x="43" y="24" width="10" height="12" rx="2" fill="#ffffff" stroke="#0066cc" strokeWidth="1.8" />
      <path d="M46 28.5h4M46 32h4" stroke="#0066cc" strokeWidth="1.6" strokeLinecap="round" opacity="0.6" />
    </svg>
  );
}

/** Shield + device — pairing consent dialog. */
export function PairingIllustration({ size = 72 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 96 96"
      fill="none"
      aria-hidden="true"
      focusable="false"
    >
      <circle cx="48" cy="48" r="44" fill="#e8f6ec" />
      <rect x="24" y="30" width="40" height="27" rx="4" fill="#1c1c1e" />
      <rect x="28" y="34" width="32" height="19" rx="2" fill="#ffffff" opacity="0.94" />
      <rect x="32" y="38.5" width="13" height="3" rx="1.5" fill="#1c1c1e" opacity="0.5" />
      <rect x="32" y="44.5" width="20" height="3" rx="1.5" fill="#1c1c1e" opacity="0.28" />
      <path d="M20 60.5h48l-3 3.8a2.4 2.4 0 0 1-1.9.9H24.9a2.4 2.4 0 0 1-1.9-.9L20 60.5Z" fill="#1c1c1e" opacity="0.82" />
      <path
        d="M68 52l9 3.2v6.3c0 6-3.8 10.2-9 12.5-5.2-2.3-9-6.5-9-12.5v-6.3L68 52Z"
        fill="#34c759"
        stroke="#ffffff"
        strokeWidth="2.5"
        strokeLinejoin="round"
      />
      <path
        d="m63.8 63.2 3 3 5.6-6"
        stroke="#ffffff"
        strokeWidth="2.6"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

/** Monitor with cursor crossing the seam — Desk empty/toolbar accent. */
export function DeskIllustration({ size = 72 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 96 96"
      fill="none"
      aria-hidden="true"
      focusable="false"
    >
      <circle cx="48" cy="48" r="44" fill="#eaf3ff" />
      <rect x="12" y="28" width="34" height="26" rx="4" fill="#36536e" />
      <rect x="16" y="32" width="26" height="18" rx="2" fill="#ffffff" opacity="0.92" />
      <rect x="50" y="28" width="34" height="26" rx="4" fill="#3d5c48" />
      <rect x="54" y="32" width="26" height="18" rx="2" fill="#ffffff" opacity="0.92" />
      <path d="M29 54v5M20 62h18M67 54v5M58 62h18" stroke="#48484a" strokeWidth="3" strokeLinecap="round" />
      <path
        d="M44 40l7 12 2.2-5 5-1.8L44 40Z"
        fill="#1c1c1e"
        stroke="#ffffff"
        strokeWidth="1.8"
        strokeLinejoin="round"
      />
    </svg>
  );
}
