import React from "react";
import { Check, ChevronRight, Circle, X, Brain } from "lucide-react";
import { ToolInput, ToolOutput } from "@/components/ai-elements/tool";
import { ScreenshotDisclosure } from "@/components/ChatMessageV2";
import type { ChatMessage } from "@/types/chat";
import {
  STEP_CLOCK_AFTER_MS,
  formatSeconds,
  middleTruncate,
  stepState,
  stepTitle,
  type StepState,
} from "@/lib/stepActivity";
import { cn } from "@/lib/utils";

/** One tick a second, only while something is running. */
function useNow(active: boolean): number {
  const [now, setNow] = React.useState(() => Date.now());
  React.useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const id = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(id);
  }, [active]);
  return now;
}

const startOf = (m: ChatMessage): number | undefined =>
  m.requested_at ?? m.timestamp;

/** Time from one row's start to the next's, for a thought that has no length. */
function gap(a: ChatMessage, b: ChatMessage): number | undefined {
  const from = startOf(a);
  const to = startOf(b);
  return from !== undefined && to !== undefined && to >= from ? to - from : undefined;
}

function Glyph({ state, thought }: { state: StepState; thought: boolean }) {
  const base = "size-3.5 shrink-0";
  if (state === "running")
    return (
      <span
        aria-hidden
        className="size-2 shrink-0 animate-pulse rounded-full bg-foreground/70 motion-reduce:animate-none"
      />
    );
  if (state === "failed") return <X aria-hidden className={cn(base, "text-red-500")} />;
  if (state === "unknown")
    // A plain, still, uncoloured dot: not the pulse (running), not the hollow
    // circle (stopped). A legacy row must not read as either.
    return (
      <span aria-hidden className="flex size-3.5 shrink-0 items-center justify-center">
        <span className="size-1.5 rounded-full bg-muted-foreground/50" />
      </span>
    );
  if (state === "stopped")
    return <Circle aria-hidden className={cn(base, "text-muted-foreground")} />;
  return thought ? (
    <Brain aria-hidden className={cn(base, "text-muted-foreground")} />
  ) : (
    <Check aria-hidden className={cn(base, "text-muted-foreground")} />
  );
}

const STATE_WORD: Record<StepState, string> = {
  running: "running",
  done: "done",
  failed: "failed",
  stopped: "stopped",
  unknown: "finished",
};

function StepRow({
  msg,
  now,
  ticking,
  thoughtMs,
}: {
  msg: ChatMessage;
  now: number;
  ticking: boolean;
  /** How long the thought lasted, read off when the next row arrived. */
  thoughtMs?: number;
}) {
  const [open, setOpen] = React.useState(false);
  const thought = msg.role === "thinking";
  const state: StepState = thought ? "done" : stepState(msg);
  const started = startOf(msg);
  const elapsed =
    state === "running" && ticking && started ? now - started : undefined;

  let right: string | null = null;
  if (msg.duration_ms !== undefined && state !== "running") {
    right = formatSeconds(msg.duration_ms);
  } else if (elapsed !== undefined && elapsed >= STEP_CLOCK_AFTER_MS) {
    right = formatSeconds(elapsed);
  } else if (msg.approval_state === "pending") {
    right = "waiting for you";
  }

  const title = thought
    ? (msg.duration_ms ?? thoughtMs) !== undefined && !msg.isStreaming
      ? `Thought for ${Math.max(1, Math.round((msg.duration_ms ?? thoughtMs ?? 0) / 1000))}s`
      : msg.isStreaming
        ? "Thinking…"
        : "Thought"
    : stepTitle(msg);
  const errorLine =
    state === "failed"
      ? (msg.result_content ?? msg.content ?? "").split("\n")[0]
      : "";
  const hasDetail = thought
    ? !!msg.content
    : !!msg.tool_args || msg.tool_output !== undefined || !!msg.screenshot_base64;

  return (
    <li className="min-w-0">
      <button
        type="button"
        aria-expanded={hasDetail ? open : undefined}
        aria-label={`${title}, ${STATE_WORD[state]}`}
        disabled={!hasDetail}
        onClick={() => setOpen((o) => !o)}
        className={cn(
          "flex w-full min-w-0 items-center gap-2 rounded-md px-1 py-1 text-left text-[13px]",
          hasDetail && "hover:bg-muted/50",
          state === "failed" && "text-red-500",
          state === "stopped" && "text-muted-foreground",
        )}
      >
        <Glyph state={state} thought={thought} />
        <span className="min-w-0 flex-1 truncate" title={title}>
          {middleTruncate(title, 64)}
        </span>
        {right && (
          <span className="shrink-0 text-xs tabular-nums text-muted-foreground">
            {right}
          </span>
        )}
      </button>
      {errorLine && (
        <p className="truncate pl-6 text-xs text-red-500/90">{errorLine}</p>
      )}
      {open && hasDetail && (
        <div className="space-y-2 pb-2 pl-6 pr-1">
          {thought ? (
            <p className="whitespace-pre-wrap text-xs text-muted-foreground">
              {msg.content}
            </p>
          ) : (
            <>
              {msg.tool_args && <ToolInput input={msg.tool_args} />}
              {msg.success !== undefined && (
                <ToolOutput
                  output={msg.tool_output}
                  errorText={msg.success ? undefined : msg.result_content}
                />
              )}
              <ScreenshotDisclosure
                screenshots={
                  msg.screenshot_base64
                    ? [{ base64: msg.screenshot_base64, toolName: msg.tool_name }]
                    : undefined
                }
              />
            </>
          )}
        </div>
      )}
    </li>
  );
}

export interface ActivityBlockProps {
  rows: ChatMessage[];
  /** The reply's first text has landed: the run is over, fold it. */
  answered: boolean;
  /**
   * What `agent-active` last said. `null` means no word yet, so a running row
   * is believed; `false` stops the clocks. Stopped rows are Rust's to send.
   */
  agentActive: boolean | null;
}

/**
 * The run between a person's message and Juno's reply, drawn as one block.
 * Open while it works, folded to one line when the reply lands, held open when
 * something failed or was stopped. It decides nothing about the steps: every
 * glyph is read off the row.
 */
export const ActivityBlock = React.memo(function ActivityBlock({
  rows,
  answered,
  agentActive,
}: ActivityBlockProps) {
  const states = rows.map((m) => (m.role === "thinking" ? "done" : stepState(m)));
  const anyRunning = states.includes("running");
  const live =
    !answered && agentActive !== false && (agentActive === true || anyRunning);
  const now = useNow(live);

  const failed = states.filter((s) => s === "failed").length;
  const stopped = states.includes("stopped");
  const [userOpen, setUserOpen] = React.useState<boolean | null>(null);
  const open = userOpen ?? (!answered || failed > 0 || stopped);

  const starts = rows.map(startOf).filter((t): t is number => t !== undefined);
  const ends = rows
    .map((m) => {
      const s = startOf(m);
      return s !== undefined && m.duration_ms !== undefined
        ? s + m.duration_ms
        : s;
    })
    .filter((t): t is number => t !== undefined);
  const hasDurations = rows.some((m) => m.duration_ms !== undefined);
  let elapsedMs: number | null = null;
  if (starts.length > 0) {
    const first = Math.min(...starts);
    if (live) elapsedMs = now - first;
    else if (hasDurations) elapsedMs = Math.max(...ends) - first;
  }

  const steps = rows.length;
  const parts: string[] = [];
  const time = elapsedMs !== null ? formatSeconds(elapsedMs) : null;
  if (stopped && !live) {
    parts.push(time ? `Stopped after ${time}` : "Stopped");
  } else if (live) {
    parts.push("Working");
  } else {
    parts.push(time ? `Worked for ${time}` : "Worked");
  }
  parts.push(`${steps} ${steps === 1 ? "step" : "steps"}`);
  if (live && time) parts.push(time);
  if (failed > 0) parts.push(`${failed} failed`);
  const header = parts.join(" · ");

  return (
    <section
      aria-label="What Juno did"
      className="w-full rounded-lg border border-border/40 px-2 py-1"
    >
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setUserOpen(!open)}
        className="flex w-full items-center gap-1.5 rounded-md px-1 py-1 text-left text-[13px] text-muted-foreground hover:text-foreground"
      >
        <ChevronRight
          aria-hidden
          className={cn(
            "size-3.5 shrink-0 transition-transform motion-reduce:transition-none",
            open && "rotate-90",
          )}
        />
        <span className="tabular-nums">{header}</span>
      </button>
      {open && (
        <ol className="mt-0.5 space-y-0.5">
          {rows.map((m, i) => (
            <StepRow
              key={m.tool_use_id ?? m.messageId ?? `${i}-${m.timestamp ?? 0}`}
              msg={m}
              now={now}
              ticking={live}
              thoughtMs={
                m.role === "thinking" && i + 1 < rows.length
                  ? gap(m, rows[i + 1])
                  : undefined
              }
            />
          ))}
        </ol>
      )}
    </section>
  );
});
