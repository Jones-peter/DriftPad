import { useId } from "react";

/**
 * DriftPad mascot: a friendly robot mouse cursor — white rounded pointer
 * body with the Concept 1 blue sweep, navy face screen, antenna light,
 * glove hands and keyboard-keycap feet (↑ / →). Hand-crafted SVG, one
 * component, pose-driven. Palette matches DriftpadLogo:
 * navy #071f4d, blue #0b63f6 → #00a6ff, sky #7db8ff, pale #e6f2ff.
 *
 * Decorative by default (aria-hidden); pass `title` to expose it as an image.
 */
export type MascotPose =
  | "idle" // waiting / sleepy — Get connected, nothing happening yet
  | "searching" // looking for nearby systems (magnifier + signal arcs)
  | "connected" // session live, happy wave
  | "approval" // raised hand + "?" — consent prompt
  | "transfer" // carrying a folder — file shelf / transfers
  | "empty" // shrug — nothing here yet
  | "error" // offline / failed — drooped antenna, alert badge
  | "success" // both hands up, check badge
  | "water" // holding a water bottle — drink reminder
  | "stand" // standing tall, up arrow — stand & walk reminder
  | "stretch"; // arms stretched wide — stretch reminder

/** Consistent sizing tiers — use these, not ad-hoc pixel sizes. */
export const MASCOT_SIZE = {
  /** Inline in banners / rows (update banner, About, error notice). */
  inline: 36,
  /** Empty states (no devices, desk, transfers, settings search). */
  empty: 64,
  /** Approval modal. */
  modal: 72,
  /** Hero states (splash, waiting/get-connected, client-connected). */
  hero: 80,
} as const;

interface MascotProps {
  pose?: MascotPose;
  size?: number;
  className?: string;
  title?: string;
}

const NAVY = "#071f4d";
const BLUE = "#0b63f6";
const SKY = "#7db8ff";
const PALE = "#e6f2ff";

/** Cursor-pointer body silhouette (slight rightward lean, tail notch). */
const BODY =
  "M38 18 Q38 12 46 11.5 L73 12.5 Q81 13 84 20 L94 52 Q96 59 89 61 " +
  "L77 63.5 L83 83 Q84.5 89 78 89.5 L69 90 Q64 90 62 85 L57.5 74 " +
  "L44 78 Q34.5 79 33.5 68 L33 27 Q33 20 38 18 Z";

function Glove({ x, y, r = 6.5 }: { x: number; y: number; r?: number }) {
  return (
    <g>
      <circle cx={x} cy={y} r={r} fill="#ffffff" stroke={NAVY} strokeWidth="2.6" />
      <path
        d={`M${x - r * 0.45} ${y - r * 0.55} q${r * 0.2} ${r * 0.55} 0 ${r * 1.05} M${x + r * 0.35} ${y - r * 0.6} q${r * 0.2} ${r * 0.6} 0 ${r * 1.1}`}
        fill="none"
        stroke={NAVY}
        strokeWidth="1.6"
        strokeLinecap="round"
        opacity="0.35"
      />
    </g>
  );
}

function Arm({
  d,
  hand,
  wave = false,
}: {
  d: string;
  hand: [number, number];
  wave?: boolean;
}) {
  return (
    <g className={wave ? "dp-mascot-wave" : undefined}>
      <path d={d} fill="none" stroke={NAVY} strokeWidth="6" strokeLinecap="round" />
      <Glove x={hand[0]} y={hand[1]} r={wave ? 7.5 : 6.5} />
    </g>
  );
}

function OpenEye({ cx, dx = 0, dy = 0 }: { cx: number; dx?: number; dy?: number }) {
  return (
    <g>
      <ellipse cx={cx} cy="39" rx="4.8" ry="5.8" fill="#ffffff" />
      <circle cx={cx + dx} cy={39.5 + dy} r="3.1" fill={BLUE} />
      <circle cx={cx + dx} cy={39.5 + dy} r="1.7" fill={NAVY} />
      <circle cx={cx + dx - 1} cy={37.8 + dy} r="1" fill="#ffffff" />
    </g>
  );
}

function Face({ pose, faceId }: { pose: MascotPose; faceId: string }) {
  const happy = pose === "connected" || pose === "success" || pose === "transfer" || pose === "water" || pose === "stand" || pose === "stretch";
  const smile = (
    <path
      d="M58.5 46.5 Q63.5 51.5 68.5 46.5"
      fill="none"
      stroke="#ffffff"
      strokeWidth="2.6"
      strokeLinecap="round"
    />
  );
  return (
    <g>
      <rect x="42" y="23" width="42" height="33" rx="11" fill={NAVY} />
      <rect x="42" y="23" width="42" height="33" rx="11" fill={`url(#${faceId})`} opacity="0.35" />
      {happy && (
        <>
          <ellipse cx="48.5" cy="47" rx="3.4" ry="2" fill={SKY} opacity="0.55" />
          <ellipse cx="78.5" cy="47" rx="3.4" ry="2" fill={SKY} opacity="0.55" />
        </>
      )}

      {happy && (
        <>
          <path d="M49.5 41 Q54.5 34.5 59.5 41" fill="none" stroke={SKY} strokeWidth="3" strokeLinecap="round" />
          <path d="M67.5 41 Q72.5 34.5 77.5 41" fill="none" stroke={SKY} strokeWidth="3" strokeLinecap="round" />
          {pose === "success" ? (
            <path d="M57.5 45.5 Q63.5 55 69.5 45.5 Q63.5 48.5 57.5 45.5 Z" fill="#ffffff" />
          ) : (
            smile
          )}
        </>
      )}

      {pose === "idle" && (
        <>
          <path d="M49.5 38.5 Q54.5 42.5 59.5 38.5" fill="none" stroke={SKY} strokeWidth="3" strokeLinecap="round" />
          <path d="M67.5 38.5 Q72.5 42.5 77.5 38.5" fill="none" stroke={SKY} strokeWidth="3" strokeLinecap="round" />
          <circle cx="63.5" cy="48.5" r="2.2" fill="none" stroke="#ffffff" strokeWidth="2.2" />
        </>
      )}

      {pose === "searching" && (
        <>
          <OpenEye cx={54.5} dx={1.6} />
          <OpenEye cx={72.5} dx={1.6} />
          <circle cx="63.5" cy="49" r="2.4" fill="none" stroke="#ffffff" strokeWidth="2.2" />
        </>
      )}

      {pose === "approval" && (
        <>
          <OpenEye cx={54.5} />
          <OpenEye cx={72.5} />
          {smile}
        </>
      )}

      {pose === "empty" && (
        <>
          <circle cx="54.5" cy="39" r="2.4" fill={SKY} />
          <circle cx="72.5" cy="39" r="2.4" fill={SKY} />
          <path d="M59.5 48.5 H67.5" stroke="#ffffff" strokeWidth="2.6" strokeLinecap="round" />
        </>
      )}

      {pose === "error" && (
        <>
          <path d="M49 34.5 Q54 31.5 59.5 33.5 M78 34.5 Q73 31.5 67.5 33.5" stroke={SKY} strokeWidth="2.6" strokeLinecap="round" />
          <OpenEye cx={54.5} dy={1.2} />
          <OpenEye cx={72.5} dy={1.2} />
          <path
            d="M58 49.5 q2.75 -2.6 5.5 0 q2.75 2.6 5.5 0"
            fill="none"
            stroke="#ffffff"
            strokeWidth="2.4"
            strokeLinecap="round"
          />
        </>
      )}
    </g>
  );
}

function PoseExtras({ pose }: { pose: MascotPose }) {
  switch (pose) {
    case "idle":
      return (
        <g fill={SKY} fontFamily="inherit" fontWeight="700">
          <text x="94" y="34" fontSize="11">z</text>
          <text x="101" y="25" fontSize="14">z</text>
        </g>
      );
    case "searching":
      return (
        <g className="dp-mascot-sway">
          <circle cx="103" cy="35" r="9.5" fill="#bfdbfe" opacity="0.75" />
          <circle cx="103" cy="35" r="9.5" fill="none" stroke={NAVY} strokeWidth="3" />
          <path d="M97 30 a7 7 0 0 1 5 -3.5" fill="none" stroke="#ffffff" strokeWidth="2.4" strokeLinecap="round" />
          <path d="M96.5 43.5 L90 51" stroke={NAVY} strokeWidth="4.5" strokeLinecap="round" />
        </g>
      );
    case "approval":
      return (
        <g>
          <circle cx="103" cy="17" r="9.5" fill="#ffffff" stroke={NAVY} strokeWidth="2.6" />
          <text x="103" y="22.5" textAnchor="middle" fontSize="13" fontWeight="800" fill={BLUE} fontFamily="inherit">
            ?
          </text>
          <path d="M96 24 L91 29 L99 28 Z" fill="#ffffff" stroke={NAVY} strokeWidth="2" strokeLinejoin="round" />
        </g>
      );
    case "transfer":
      return (
        <g>
          <path
            d="M45 72 q0 -3 3 -3 h7 l3.5 4 H74 q3 0 3 3 v13 q0 3 -3 3 H48 q-3 0 -3 -3 Z"
            fill={SKY}
            stroke={NAVY}
            strokeWidth="2.6"
            strokeLinejoin="round"
          />
          <path d="M45 78 h32 v11 q0 3 -3 3 H48 q-3 0 -3 -3 Z" fill={BLUE} opacity="0.85" />
          <path d="M54 85.5 h14 M61 81.5 v7 M57.5 85 l3.5 3.5 L64.5 85" fill="none" stroke="#ffffff" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" />
        </g>
      );
    case "success":
      return (
        <g>
          <circle cx="103" cy="17" r="9.5" fill={BLUE} stroke={NAVY} strokeWidth="2.6" />
          <path d="M98.5 17.5 l3.2 3.2 l5.8 -6.4" fill="none" stroke="#ffffff" strokeWidth="2.8" strokeLinecap="round" strokeLinejoin="round" />
          <path d="M14 22 v6 M11 25 h6 M106 52 v6 M103 55 h6" stroke={SKY} strokeWidth="2.6" strokeLinecap="round" />
        </g>
      );
    case "error":
      return (
        <g>
          <circle cx="103" cy="17" r="9.5" fill="#ffffff" stroke="#e11d48" strokeWidth="2.8" />
          <path d="M103 11.5 v7" stroke="#e11d48" strokeWidth="3.2" strokeLinecap="round" />
          <circle cx="103" cy="22" r="1.9" fill="#e11d48" />
        </g>
      );
    case "water":
      return (
        <g className="dp-mascot-sway">
          {/* water bottle in the right glove */}
          <rect x="95" y="52" width="7" height="7" rx="2" fill={NAVY} />
          <path d="M92.5 59 q0 -3 3 -3 h6 q3 0 3 3 v24 q0 6 -6 6 q-6 0 -6 -6 Z" fill="#e0f2fe" stroke={NAVY} strokeWidth="2.6" strokeLinejoin="round" />
          <path d="M92.5 68 q3 -2.4 6 0 q3 2.4 6 0 v15 q0 6 -6 6 q-6 0 -6 -6 Z" fill="#38bdf8" opacity="0.85" />
          <path d="M95.5 63 v18" stroke="#ffffff" strokeWidth="2.2" strokeLinecap="round" opacity="0.8" />
          <path d="M86 44 q2.6 3.4 0 5.4 q-2.6 -2 0 -5.4" fill="#38bdf8" />
          <path d="M110 40 q2.6 3.4 0 5.4 q-2.6 -2 0 -5.4" fill="#38bdf8" opacity="0.7" />
        </g>
      );
    case "stand":
      return (
        <g>
          <circle cx="103" cy="17" r="9.5" fill={BLUE} stroke={NAVY} strokeWidth="2.6" />
          <path d="M103 22.5 v-10 M98.8 16.6 L103 12.4 L107.2 16.6" fill="none" stroke="#ffffff" strokeWidth="2.6" strokeLinecap="round" strokeLinejoin="round" />
          <path d="M14 96 h18 M18 102 h14" stroke={SKY} strokeWidth="2.6" strokeLinecap="round" opacity="0.7" />
        </g>
      );
    case "stretch":
      return (
        <g fill="none" stroke={SKY} strokeWidth="2.6" strokeLinecap="round" className="dp-mascot-pulse">
          <path d="M8 30 q6 -6 13 -5" />
          <path d="M99 25 q7 -1 13 5" />
          <path d="M12 44 q5 -3 10 -2" opacity="0.6" />
          <path d="M98 42 q5 -1 10 2" opacity="0.6" />
        </g>
      );
    case "connected":
      return (
        <g fill="none" stroke={SKY} strokeWidth="2.8" strokeLinecap="round" className="dp-mascot-pulse">
          <path d="M50 2.5 a10 10 0 0 1 7 6" />
          <path d="M55 0.8 a15 15 0 0 1 10 9" opacity="0.55" />
        </g>
      );
    default:
      return null;
  }
}

/** Arm paths + hand positions per pose. Shoulders ≈ (37,58) and (87,57). */
const ARMS: Record<
  MascotPose,
  { left: string; leftHand: [number, number]; right: string; rightHand: [number, number]; wave?: "left" | "right" }
> = {
  idle: { left: "M37 58 Q28 64 26 71", leftHand: [25.5, 73], right: "M87 57 Q95 63 96.5 70", rightHand: [97, 72] },
  searching: { left: "M37 58 Q28 62 25 67", leftHand: [24, 69], right: "M87 57 Q92 54 90.5 50", rightHand: [90, 49] },
  connected: { left: "M37 56 Q27 48 23 39", leftHand: [22, 36], right: "M87 55 Q96 48 99 40", rightHand: [100, 37], wave: "left" },
  approval: { left: "M37 56 Q27 48 23 39", leftHand: [22, 36], right: "M87 57 Q95 63 96.5 70", rightHand: [97, 72], wave: "left" },
  transfer: { left: "M36 58 Q39 72 45 81", leftHand: [45, 84], right: "M88 57 Q85 72 78 81", rightHand: [77.5, 84] },
  empty: { left: "M37 57 Q27 56 20 51", leftHand: [18.5, 50], right: "M87 56 Q97 55 103 50", rightHand: [104.5, 49] },
  error: { left: "M37 58 Q29 67 27 75", leftHand: [26.5, 77], right: "M87 57 Q94 66 95.5 74", rightHand: [96, 76] },
  success: { left: "M37 56 Q27 47 22 38", leftHand: [21, 35], right: "M87 55 Q97 47 101 38", rightHand: [102, 35], wave: "right" },
  water: { left: "M37 56 Q27 48 23 39", leftHand: [22, 36], right: "M87 57 Q94 64 96 71", rightHand: [97, 74], wave: "left" },
  stand: { left: "M37 56 Q27 46 21 34", leftHand: [20, 31], right: "M87 55 Q97 45 103 33", rightHand: [104, 30] },
  stretch: { left: "M37 54 Q24 48 14 40", leftHand: [12, 37], right: "M87 53 Q100 47 110 39", rightHand: [112, 36] },
};

export function Mascot({ pose = "idle", size = MASCOT_SIZE.empty, className, title }: MascotProps) {
  const rawId = useId().replace(/[^a-zA-Z0-9]/g, "");
  const clipId = `dp-mascot-clip-${rawId}`;
  const sweepId = `dp-mascot-sweep-${rawId}`;
  const faceId = `dp-mascot-face-${rawId}`;
  const arms = ARMS[pose];
  const offline = pose === "error";
  const drift = pose === "searching" || pose === "transfer" || pose === "connected";

  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 120 120"
      fill="none"
      className={className}
      role={title ? "img" : undefined}
      aria-label={title}
      aria-hidden={title ? undefined : true}
      style={{ flexShrink: 0, display: "block" }}
    >
      <defs>
        <clipPath id={clipId}>
          <path d={BODY} />
        </clipPath>
        <linearGradient id={sweepId} x1="55" y1="50" x2="95" y2="95" gradientUnits="userSpaceOnUse">
          <stop offset="0" stopColor="#00a6ff" />
          <stop offset="1" stopColor={BLUE} />
        </linearGradient>
        <linearGradient id={faceId} x1="42" y1="23" x2="84" y2="56" gradientUnits="userSpaceOnUse">
          <stop offset="0" stopColor="#1d4ed8" />
          <stop offset="1" stopColor={NAVY} />
        </linearGradient>
      </defs>
      <style>{`
        .dp-mascot-bob { animation: dp-mascot-bob 3.2s ease-in-out infinite; }
        .dp-mascot-wave { transform-box: fill-box; transform-origin: 85% 90%; animation: dp-mascot-wave 1.6s ease-in-out infinite; }
        .dp-mascot-sway { transform-box: fill-box; transform-origin: 20% 90%; animation: dp-mascot-wave 2.4s ease-in-out infinite; }
        .dp-mascot-pulse { animation: dp-mascot-pulse 1.8s ease-in-out infinite; }
        @keyframes dp-mascot-bob { 0%,100% { transform: translateY(0); } 50% { transform: translateY(-2px); } }
        @keyframes dp-mascot-wave { 0%,100% { transform: rotate(-5deg); } 50% { transform: rotate(7deg); } }
        @keyframes dp-mascot-pulse { 0%,100% { opacity: .45; } 50% { opacity: 1; } }
        @media (prefers-reduced-motion: reduce) {
          .dp-mascot-bob, .dp-mascot-wave, .dp-mascot-sway, .dp-mascot-pulse { animation: none; }
        }
      `}</style>

      {/* ground shadow + drift trail */}
      <ellipse cx="60" cy="112.5" rx="33" ry="4" fill={offline ? "#e2e8f0" : "#dbeafe"} />
      {drift && (
        <g fill="none" stroke={SKY} strokeLinecap="round">
          <path d="M8 92 Q20 104 38 105" strokeWidth="3.4" opacity="0.8" />
          <path d="M14 82 Q24 92 38 94" strokeWidth="2.6" opacity="0.5" />
        </g>
      )}

      <g className={offline ? undefined : "dp-mascot-bob"}>
        {/* legs + keycap feet */}
        <rect x="45" y="82" width="7.5" height="11" rx="3" fill={NAVY} />
        <rect x="68" y="82" width="7.5" height="11" rx="3" fill={NAVY} />
        <path
          d="M32 109 L36 93 Q36.8 90 40 90 L55 90 Q58.2 90 58.8 93 L60 103 Q60.6 109 56 109 Z"
          fill="#ffffff"
          stroke={NAVY}
          strokeWidth="2.6"
          strokeLinejoin="round"
        />
        <path d="M47.5 104 v-8 M43.6 99.6 L47.5 95.8 L51.4 99.6" fill="none" stroke={NAVY} strokeWidth="2.6" strokeLinecap="round" strokeLinejoin="round" />
        <path
          d="M62 109 L63.2 93 Q63.6 90 66.8 90 L81 90 Q84 90 85.4 93 L88.4 103 Q89.6 109 85.5 109 Z"
          fill={offline ? "#94a3b8" : BLUE}
          stroke={NAVY}
          strokeWidth="2.6"
          strokeLinejoin="round"
        />
        <path d="M68.5 99.5 h8.5 M73.4 95.9 L77.4 99.5 L73.4 103.1" fill="none" stroke="#ffffff" strokeWidth="2.6" strokeLinecap="round" strokeLinejoin="round" />

        {/* arms behind body */}
        <Arm d={arms.left} hand={arms.leftHand} wave={arms.wave === "left"} />
        <Arm d={arms.right} hand={arms.rightHand} wave={arms.wave === "right"} />

        {/* antenna */}
        {offline ? (
          <>
            <path d="M46 12 Q38 9 33.5 12" fill="none" stroke={NAVY} strokeWidth="3.2" strokeLinecap="round" />
            <circle cx="31.5" cy="13.5" r="5" fill="#94a3b8" stroke={NAVY} strokeWidth="2.6" />
          </>
        ) : (
          <>
            <path d="M46.5 12 Q44 8 42.5 6.5" fill="none" stroke={NAVY} strokeWidth="3.2" strokeLinecap="round" />
            <circle cx="41.5" cy="6" r="5.2" fill={pose === "idle" ? SKY : BLUE} stroke={NAVY} strokeWidth="2.6" />
            <circle cx="39.8" cy="4.4" r="1.5" fill="#ffffff" />
          </>
        )}

        {/* body */}
        <path d={BODY} fill="#ffffff" />
        <g clipPath={`url(#${clipId})`}>
          <ellipse cx="40" cy="45" rx="13" ry="34" fill={PALE} />
          <path d="M50 96 Q64 68 90 48 L98 62 L84 65 L92 96 Z" fill={`url(#${sweepId})`} />
          <path d="M50 96 Q64 68 90 48" fill="none" stroke={SKY} strokeWidth="2.6" opacity="0.8" />
        </g>
        <path d={BODY} fill="none" stroke={NAVY} strokeWidth="3" strokeLinejoin="round" />

        <Face pose={pose} faceId={faceId} />

        {/* transfer folder rides in front of the body, under the gloves */}
        {(pose === "transfer" || pose === "water") && (
          <>
            <PoseExtras pose={pose} />
            <Glove x={arms.leftHand[0]} y={arms.leftHand[1]} />
            <Glove x={arms.rightHand[0]} y={arms.rightHand[1]} />
          </>
        )}
      </g>

      {pose !== "transfer" && pose !== "water" && <PoseExtras pose={pose} />}
    </svg>
  );
}
