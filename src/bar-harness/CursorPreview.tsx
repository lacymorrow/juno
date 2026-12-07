import { AgentCursor, CURSOR_CSS } from "@/components/DesktopCursorOverlay";
import type { CursorLabel, DrawnCursor } from "@/lib/agentCursor";

/**
 * Every agent cursor state on one board (route `/__cursor-preview`, LAC-9902),
 * drawn by the overlay's own `AgentCursor`, so QA can shoot two and three
 * cursors and the needs-you tag without three live runs. Unlinked; nothing
 * here touches Tauri.
 *
 * The tag words are what Rust sends (`cursor_overlay::cursor_label`).
 */

const BLUE = "#0A84FF";
const ORANGE = "#FF9F0A";
const GREEN = "#30D158";

function cursor(id: string, x: number, y: number, color: string, label: CursorLabel | null): DrawnCursor {
  return { id, x, y, color, look: "ghost", visible: true, pulse: 0, instant: true, label };
}

interface Frame {
  title: string;
  cursors: DrawnCursor[];
}

const FRAMES: Frame[] = [
  { title: "No sessions", cursors: [] },
  {
    title: "One working",
    cursors: [cursor("a", 60, 60, BLUE, { name: "Figma export", step: "Clicking Export" })],
  },
  {
    title: "Two",
    cursors: [
      cursor("a", 40, 40, BLUE, { name: "Figma export", step: "Clicking Export" }),
      cursor("b", 200, 130, ORANGE, { name: "Expense report", step: "Typing in Amount" }),
    ],
  },
  {
    title: "Three",
    cursors: [
      cursor("a", 30, 30, BLUE, { name: "Figma export", step: "Clicking Export" }),
      cursor("b", 220, 90, ORANGE, { name: "Expense report", step: "Typing in Amount" }),
      cursor("c", 60, 160, GREEN, { name: "Flight search", step: "Scrolling results" }),
    ],
  },
  {
    title: "Needs you",
    cursors: [
      cursor("a", 60, 60, ORANGE, { name: "Stripe", step: "needs you: sign in", needs_you: true }),
    ],
  },
  {
    title: "No task name, no step",
    cursors: [cursor("a", 60, 60, BLUE, { name: "Juno" })],
  },
  {
    title: "Long step",
    cursors: [
      cursor("a", 20, 60, GREEN, {
        name: "Quarterly numbers",
        step: "Reading the third sheet of the quarterly revenue workbook in Numbers",
      }),
    ],
  },
  {
    title: "Untagged (no session)",
    cursors: [cursor("a", 60, 60, BLUE, null)],
  },
];

const FRAME_W = 460;
const FRAME_H = 220;

const CursorPreview = () => (
  <div
    style={{
      minHeight: "100vh",
      padding: 24,
      background: "#1C1C1E",
      fontFamily: "-apple-system, system-ui, sans-serif",
      display: "grid",
      gridTemplateColumns: `repeat(auto-fill, ${FRAME_W}px)`,
      gap: 24,
    }}
  >
    <style>{CURSOR_CSS}</style>
    {FRAMES.map((frame) => (
      <figure key={frame.title} style={{ margin: 0 }} data-frame={frame.title}>
        <div
          style={{
            position: "relative",
            width: FRAME_W,
            height: FRAME_H,
            overflow: "hidden",
            borderRadius: 10,
            background: "linear-gradient(135deg, #E9E9EE 0%, #D5D8E0 100%)",
          }}
        >
          {frame.cursors.map((c) => (
            <AgentCursor key={c.id} cursor={c} originX={0} originY={0} systemShape={null} />
          ))}
        </div>
        <figcaption style={{ color: "#C7C7CC", fontSize: 12, marginTop: 8 }}>{frame.title}</figcaption>
      </figure>
    ))}
  </div>
);

export default CursorPreview;
