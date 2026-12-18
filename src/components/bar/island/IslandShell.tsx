import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { AnimatePresence, motion } from "motion/react";
import { cn } from "@/lib/utils";
import type { Size } from "@/lib/steadyFrame";
import type { DotLook, ShapeSize, Words } from "./islandModel";
import { VOICE_TRANSITION, voiceScale } from "../voiceLevel";
import { BarFlameBorder } from "../BarFlameBorder";
import type { flameForState } from "../barFlame";

/**
 * The island's body: one black shape whose width, height and corner radius
 * move on a single critically damped spring. Inside it the face's content
 * crossfades (opacity, a little blur, a few pixels of travel), and the
 * composer, which belongs to no face, stays mounted the whole time. Nothing
 * reflows: every layer is absolutely positioned.
 */

/**
 * Hairline plus depth so the black shape reads on a black wallpaper too. The
 * deepest layer must end inside SHADOW_PAD or the window edge slices it into
 * a hard line; islandShadow.test.ts holds it there.
 */
export const ISLAND_GLOW =
  "0 0 0 0.5px rgba(255,255,255,0.22), 0 1px 2px rgba(0,0,0,0.5), 0 4px 12px rgba(0,0,0,0.35)";

/**
 * One spring for the shape: critically damped (damping = 2 * sqrt(stiffness *
 * mass)), so it never overshoots, settled in about 300ms.
 */
export const ISLAND_SPRING = { type: "spring" as const, stiffness: 440, damping: 42, mass: 1 };
/** Reduce Motion: a short ease for size and fades, no spring and no blur. */
export const ISLAND_EASE = { duration: 0.15, ease: "easeOut" as const };

/** A face's content: in over 180ms starting 60ms into the spring, out over 120ms. */
export function layerMotion(reducedMotion: boolean) {
  if (reducedMotion) {
    return {
      initial: { opacity: 0 },
      animate: { opacity: 1, transition: ISLAND_EASE },
      exit: { opacity: 0, transition: ISLAND_EASE },
    };
  }
  return {
    initial: { opacity: 0, filter: "blur(4px)", y: 4 },
    animate: {
      opacity: 1,
      filter: "blur(0px)",
      y: 0,
      transition: { duration: 0.18, delay: 0.06, ease: "easeOut" as const },
    },
    exit: { opacity: 0, filter: "blur(4px)", transition: { duration: 0.12, ease: "easeIn" as const } },
  };
}

interface IslandShellProps {
  size: ShapeSize;
  /** Which face is on stage; a change crossfades `layer`. */
  layerKey: string;
  /** The face's own content, crossfaded when `layerKey` changes. */
  layer: ReactNode;
  /** Where the face's content sits inside the shape. */
  layerStyle?: CSSProperties;
  /** Mounted for the life of the island and never keyed: the composer. */
  children?: ReactNode;
  reducedMotion: boolean;
  /** The Pill's activity flame around the shape's border; null when idle. */
  flame?: ReturnType<typeof flameForState>;
  onClick?: () => void;
  className?: string;
  /** The shape has reached this size, or null while it is still moving. */
  onSettled?: (reached: Size | null) => void;
}

export function IslandShell({
  size,
  layerKey,
  layer,
  layerStyle,
  children,
  reducedMotion,
  flame = null,
  onClick,
  className,
  onSettled,
}: IslandShellProps) {
  const m = layerMotion(reducedMotion);
  const shellRef = useRef<HTMLDivElement>(null);
  // Measured, not timed: the spring's length depends on where it started, and
  // an interrupted one has no end of its own to wait for.
  const onSettledRef = useRef(onSettled);
  onSettledRef.current = onSettled;
  useEffect(() => {
    const el = shellRef.current;
    if (!el) return;
    const target = { width: size.width, height: size.height };
    const check = () => {
      const there = Math.abs(el.offsetWidth - target.width) < 1 && Math.abs(el.offsetHeight - target.height) < 1;
      onSettledRef.current?.(there ? target : null);
    };
    check();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(check);
    observer.observe(el);
    return () => observer.disconnect();
  }, [size.width, size.height]);
  return (
    <motion.div
      ref={shellRef}
      data-testid="island-shell"
      data-face={layerKey}
      onClick={onClick}
      initial={false}
      animate={{ width: size.width, height: size.height, borderRadius: size.radius }}
      transition={reducedMotion ? ISLAND_EASE : ISLAND_SPRING}
      // Isolated, and not clipped: the flame sits at z-index -1, above the
      // black face but behind the content, and licks outward past the edge.
      // The content clips in the inner layer, which follows the radius.
      className={cn("relative isolate shrink-0 bg-black text-white", className)}
      style={{ boxShadow: ISLAND_GLOW, willChange: "width, height, border-radius" }}
    >
      {flame && (
        <BarFlameBorder
          color={flame.color}
          intensity={flame.intensity}
          breath={flame.breath}
          accent={flame.accent}
          radius={size.radius}
        />
      )}
      <div className="absolute inset-0 overflow-hidden" style={{ borderRadius: "inherit" }}>
        <AnimatePresence initial={false}>
          <motion.div
            key={layerKey}
            className="absolute inset-x-0"
            style={layerStyle ?? { top: 0, bottom: 0 }}
            initial={m.initial}
            animate={m.animate}
            exit={m.exit}
          >
            {layer}
          </motion.div>
        </AnimatePresence>
        {children}
      </div>
    </motion.div>
  );
}

// === THE DOT ===

export const DOT_KEYFRAMES = `
@keyframes isl-slow {
  0%, 100% { opacity: 0.4; transform: scale(1); }
  50%      { opacity: 0.6; transform: scale(1.08); }
}
@keyframes isl-breathe {
  0%, 100% { opacity: 0.6; transform: scale(1); }
  50%      { opacity: 1; transform: scale(1.25); }
}
@keyframes isl-ring {
  0%   { transform: scale(1); opacity: 0.3; }
  100% { transform: scale(3.5); opacity: 0; }
}
@keyframes isl-orbit {
  0%   { transform: translateX(0) scale(1); }
  25%  { transform: translateX(4px) scale(0.92); }
  50%  { transform: translateX(0) scale(1); }
  75%  { transform: translateX(-4px) scale(0.92); }
  100% { transform: translateX(0) scale(1); }
}
@keyframes isl-ripple {
  0%   { box-shadow: 0 0 0 0 rgba(255,255,255,0.14); }
  100% { box-shadow: 0 0 0 8px rgba(255,255,255,0); }
}
@keyframes isl-shake {
  0%, 100% { transform: translateX(0); }
  20%  { transform: translateX(-2px); }
  40%  { transform: translateX(2px); }
  60%  { transform: translateX(-1px); }
  80%  { transform: translateX(1px); }
}
@keyframes isl-flash {
  0%   { opacity: 1; transform: scale(1.5); }
  100% { opacity: 0.5; transform: scale(1); }
}
/* Reduce Motion is a system setting, not a per-dot choice. */
@media (prefers-reduced-motion: reduce) {
  [style*="isl-"] { animation: none !important; }
}
/* The card body scrolls behind a thin, quiet bar; never a white track. */
.island-scroll { scrollbar-width: thin; scrollbar-color: rgba(255,255,255,0.22) transparent; }
.island-scroll::-webkit-scrollbar { width: 6px; }
.island-scroll::-webkit-scrollbar-track { background: transparent; }
.island-scroll::-webkit-scrollbar-thumb { background: rgba(255,255,255,0.22); border-radius: 3px; }
/*
 * A table in the small answer pane: the rows and nothing around them, tight
 * enough that a short plan fits with its buttons. Columns that cannot fit are
 * reached by scrolling sideways. Streamdown's scroller is overflow-x/y auto, so
 * the sideways bar eats into its height and a second, vertical bar appears beside
 * the pane's: the scroller never needs to scroll vertically (its height is its
 * content), so it is clipped to x only. The frame's copy, download and fullscreen
 * controls stay in the full conversation, which has the room for them.
 */
[data-surface="island"] [data-streamdown="table-wrapper"] { margin-block: 0; padding: 0; gap: 0; border: 0; background: transparent; }
[data-surface="island"] [data-streamdown="table-wrapper"] > div:not(:last-child) { display: none; }
[data-surface="island"] [data-streamdown="table-wrapper"] > div:last-child { background: transparent; overflow-y: hidden; scrollbar-width: thin; scrollbar-color: rgba(255,255,255,0.22) transparent; }
[data-surface="island"] [data-streamdown="table-header-cell"],
[data-surface="island"] [data-streamdown="table-cell"] { padding: 5px 8px; font-size: 12px; line-height: 1.4; vertical-align: top; }
`;

function useDotKeyframes() {
  useEffect(() => {
    const id = "island-dot-keyframes";
    if (document.getElementById(id)) return;
    const style = document.createElement("style");
    style.id = id;
    style.textContent = DOT_KEYFRAMES;
    document.head.appendChild(style);
  }, []);
}

const DOT_ANIMATION: Record<DotLook["motion"], string | undefined> = {
  slow: "isl-slow 4s ease-in-out infinite",
  breathe: "isl-breathe 1.4s ease-in-out infinite",
  still: undefined,
  orbit: "isl-orbit 1.1s ease-in-out infinite",
  ripple: "isl-ripple 1.4s ease-out infinite",
  shake: "isl-shake 0.4s ease-out",
  flash: "isl-flash 0.6s ease-out forwards",
};

/** One dot, 7px. State is told by its colour and motion, never an icon. */
export function IslandDot({
  look,
  size = 7,
  level = 0,
}: {
  look: DotLook;
  size?: number;
  /** The mic level while the island listens (0..1). The dot swells with it;
   *  0 leaves the dot at its own size and motion. */
  level?: number;
}) {
  useDotKeyframes();
  const swell = voiceScale(level);
  const base = {
    width: size,
    height: size,
    borderRadius: size,
    backgroundColor: look.color,
    opacity: look.opacity,
  };
  const animation = DOT_ANIMATION[look.motion];
  return (
    <span
      className="relative flex shrink-0 items-center justify-center"
      style={{ width: size, height: size, transform: `scale(${swell})`, transition: VOICE_TRANSITION }}
      data-testid="island-dot"
      data-motion={look.motion}
      data-swell={swell.toFixed(2)}
      aria-hidden="true"
    >
      <span className="relative z-10 block" style={{ ...base, animation }} />
      {look.motion === "breathe" && (
        <span
          className="absolute block"
          style={{ ...base, opacity: 0.25, animation: "isl-ring 2s ease-out infinite" }}
        />
      )}
    </span>
  );
}

// === THE WORDS ===

const TONE_CLASS: Record<Words["tone"], string> = {
  live: "text-white/90",
  dim: "text-white/45",
  provisional: "text-white/55 italic",
  error: "text-[#FF6961]",
  plain: "text-white/75",
};

/**
 * The one line inside the ear and status postures. Newest words stay visible:
 * the box is right-to-left so overflow clips the start of the line, and a
 * fade appears on the left edge only once there is more than fits. No motion,
 * so a long dictation reads like a ticker without scrolling.
 */
export function IslandWords({ words, className }: { words: Words; className?: string }) {
  const boxRef = useRef<HTMLDivElement>(null);
  const [overflowing, setOverflowing] = useState(false);
  // Measured again whenever the box changes size: the shell is still
  // springing open when the words first mount, so a one-time measurement
  // would call every line overflowing.
  useLayoutEffect(() => {
    const el = boxRef.current;
    if (!el) return;
    const measure = () => setOverflowing(el.scrollWidth > el.clientWidth + 1);
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [words.text]);
  const mask = overflowing ? "linear-gradient(to right, transparent, black 20px)" : undefined;
  return (
    <div
      ref={boxRef}
      data-testid="island-words"
      data-overflowing={overflowing ? "true" : "false"}
      className={cn(
        "min-w-0 flex-1 overflow-hidden whitespace-nowrap text-left text-[13px] leading-none tracking-[-0.01em]",
        TONE_CLASS[words.tone],
        className,
      )}
      style={{ direction: "rtl", maskImage: mask, WebkitMaskImage: mask }}
    >
      <bdi style={{ direction: "ltr", unicodeBidi: "isolate" }}>{words.text}</bdi>
    </div>
  );
}
