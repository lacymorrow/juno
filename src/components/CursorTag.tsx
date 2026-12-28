import { HOVER_SHAPE } from "@/components/bar/island/islandModel";
import type { CursorLabel } from "@/lib/agentCursor";

/**
 * The name tag beside an agent cursor (LAC-9902): which session this is and
 * what it is doing, so a person can tell without opening the chat. Spec:
 * docs/design/session-dots/README.md, "Cursor on screen".
 *
 * Its height and radius are the island's hover pill (`HOVER_SHAPE`), so the
 * tag and the island cannot drift apart. Rust composes every word
 * (`cursor_overlay::cursor_label`); this only draws them.
 */

/** Where the tag sits, from the cursor's hotspot: to the lower right. */
export const TAG_OFFSET_X = 14;
export const TAG_OFFSET_Y = 18;

const STEP_GREY = "#C7C7CC";
const DOT_PX = 8;
const BADGE_PX = 16;
const MAX_WIDTH_PX = 320;
const TRUNCATE = { minWidth: 0, overflow: "hidden", textOverflow: "ellipsis" } as const;

export const CursorTag = ({ label, color }: { label: CursorLabel; color: string }) => {
  const needsYou = label.needs_you === true;
  const step = label.step?.trim() || null;
  return (
    <div
      className="juno-cursor-tag"
      data-needs-you={needsYou ? "true" : "false"}
      // Not role="status": a live region would make VoiceOver read every
      // step aloud. An image with a name is read only when someone reaches it.
      role="img"
      aria-label={step ? `${label.name}: ${step}` : label.name}
      style={{
        display: "inline-flex",
        alignItems: "center",
        gap: 6,
        height: HOVER_SHAPE.height,
        borderRadius: HOVER_SHAPE.radius,
        padding: needsYou ? "0 10px 0 6px" : "0 10px",
        maxWidth: MAX_WIDTH_PX,
        background: needsYou ? color : "#000000",
        color: needsYou ? "#000000" : "#FFFFFF",
        fontFamily: "-apple-system, BlinkMacSystemFont, system-ui, sans-serif",
        fontSize: 12,
        lineHeight: 1,
        whiteSpace: "nowrap",
        boxShadow: "0 2px 8px rgba(0, 0, 0, 0.28)",
      }}
    >
      {needsYou ? (
        <span
          aria-hidden="true"
          style={{
            flex: "none",
            width: BADGE_PX,
            height: BADGE_PX,
            borderRadius: BADGE_PX / 2,
            background: "#000000",
            color,
            fontWeight: 700,
            fontSize: 11,
            display: "inline-flex",
            alignItems: "center",
            justifyContent: "center",
          }}
        >
          !
        </span>
      ) : (
        <span
          aria-hidden="true"
          style={{ flex: "none", width: DOT_PX, height: DOT_PX, borderRadius: DOT_PX / 2, background: color }}
        />
      )}
      {/* Name and step shrink and end in "..." the same way. */}
      <span style={{ ...TRUNCATE, flex: "0 1 auto", fontWeight: 600 }}>{label.name}</span>
      {step && (
        <span
          style={{
            ...TRUNCATE,
            color: needsYou ? "#000000" : STEP_GREY,
          }}
        >
          {step}
        </span>
      )}
    </div>
  );
};
