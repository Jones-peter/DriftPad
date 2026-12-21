export function DriftpadLogo({ size = 28 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 64 64"
      fill="none"
      aria-hidden="true"
      style={{ flexShrink: 0, display: "block" }}
    >
      <rect x="4" y="4" width="56" height="56" rx="16" fill="#141821" />
      <rect x="13" y="18" width="17" height="24" rx="4" stroke="#F7F8FA" strokeWidth="2.75" />
      <rect x="34" y="22" width="17" height="20" rx="4" stroke="#3B6CFF" strokeWidth="2.75" />
      <path d="M22 30H42" stroke="#3B6CFF" strokeWidth="2.75" strokeLinecap="round" />
      <path
        d="M37.5 25.5L42.5 30L37.5 34.5"
        stroke="#3B6CFF"
        strokeWidth="2.75"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <circle cx="22" cy="30" r="2.25" fill="#F7F8FA" />
    </svg>
  );
}
