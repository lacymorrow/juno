/**
 * Interactive components for agent JSX responses.
 *
 * - QueryButton: Submit a new query to the agent
 * - OpenButton: Open a URL, file path or app
 * - CopyButton: Copy text to clipboard
 * - NewChatButton: Leave this conversation for an empty one
 * - Actions: the row they sit in, at most one primary
 *
 * All three are the shadcn `Button` at `size="card"` (24px, no icon), so they
 * take their colours from the Mac tokens. `primary` is the blue one.
 * Components are registered in availableComponents for react-jsx-parser.
 */

import { invoke } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import { homeDir } from "@tauri-apps/api/path";
import { Button } from "@/components/ui/button";
import { useReplyIsCurrent } from "@/components/ui/reply-context";
import { cn } from "@/lib/utils";
import { shapeOf } from "@/lib/logShape";
import { COMMANDS, EVENTS } from "@/lib/constants.generated";
import { Children, cloneElement, isValidElement, useState, useCallback, useEffect, useRef } from "react";

/**
 * Dispatch a query on behalf of an agent-rendered component.
 *
 * Uses the same unified submission pipeline as the chat input and the bar,
 * so the chat window receives the user message, the floating bar shows its
 * submitting state, and the promise resolves once the query is accepted
 * rather than after the entire agent run.
 */
export async function dispatchQuery(
  query: string,
  conversation?: string | null,
  retryId?: string | null,
): Promise<void> {
  // `conversation` and `retryId` are only sent when a card names them, so the plain call stays `{ query }`.
  await invoke(COMMANDS.AGENT_DISPATCH_QUERY, {
    query,
    ...(conversation ? { conversation } : {}),
    ...(retryId ? { retryId } : {}),
  });
}

/**
 * Keep a single pending reset timer per button and clear it on unmount so a
 * late `setStatus` never fires against an unmounted component.
 */
function useStatusResetTimer(reset: () => void) {
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    return () => {
      if (timerRef.current) clearTimeout(timerRef.current);
    };
  }, []);

  return useCallback(
    (delayMs: number) => {
      if (timerRef.current) clearTimeout(timerRef.current);
      timerRef.current = setTimeout(reset, delayMs);
    },
    [reset],
  );
}

// ============================================================
// Actions: the row the buttons sit in
// ============================================================

/**
 * A row of buttons. Left-aligned under prose, right-aligned in a card footer.
 * Only the first `primary` stays primary: a card has one main action.
 */
export function Actions({ children, className }: { children?: React.ReactNode; className?: string }) {
  let seenPrimary = false;
  const items = Children.map(children, (child) => {
    if (!isValidElement<{ primary?: boolean }>(child) || !child.props.primary) return child;
    if (!seenPrimary) {
      seenPrimary = true;
      return child;
    }
    return cloneElement(child, { primary: false });
  });

  return (
    <div
      data-slot="actions"
      className={cn("flex flex-wrap items-center gap-2 [[data-slot=card-footer]_&]:justify-end", className)}
    >
      {items}
    </div>
  );
}

// ============================================================
// QueryButton — submit a new query to the agent
// ============================================================

interface ButtonCommonProps {
  /** The one main action of the card or row. */
  primary?: boolean;
  /** Older answers pass a variant or size; the card button has one of each. */
  variant?: string;
  size?: string;
  className?: string;
}

interface QueryButtonProps extends ButtonCommonProps {
  /** The query to submit */
  query: string;
  /** Button label */
  label?: string;
}

export function QueryButton({ query, label, primary, className }: QueryButtonProps) {
  const [status, setStatus] = useState<"idle" | "loading" | "sent" | "error">("idle");
  const resetToIdle = useCallback(() => setStatus("idle"), []);
  const scheduleReset = useStatusResetTimer(resetToIdle);
  // A follow-up only makes sense under the reply it follows up. Once the
  // conversation has moved past that reply the button goes inert: it stays
  // where it was, so the record reads the same, but a press does nothing and
  // cannot end whatever run is going now.
  const current = useReplyIsCurrent();

  const handleClick = useCallback(async () => {
    setStatus("loading");
    try {
      await dispatchQuery(query);
      // The new user message appearing is the feedback; the button just comes back.
      setStatus("sent");
      scheduleReset(1500);
    } catch (err) {
      console.error("QueryButton: Failed to submit query:", err);
      setStatus("error");
      scheduleReset(3000);
    }
  }, [query, scheduleReset]);

  return (
    <span className="inline-flex flex-col items-end gap-1">
      <Button
        type="button"
        size="card"
        variant={primary ? "default" : "secondary"}
        onClick={handleClick}
        disabled={!current || status === "loading"}
        data-state={current ? undefined : "superseded"}
        className={className}
      >
        {label || query}
      </Button>
      {status === "error" && (
        <span className="text-[11px] text-muted-foreground">Could not send that. Try again.</span>
      )}
    </span>
  );
}

// ============================================================
// NewChatButton: leave this conversation for an empty one
// ============================================================

/**
 * Under a reply that says this conversation cannot go on
 * (`agent/reasoning_flag.rs`). The same two steps as New Chat in the tray:
 * Rust moves to a new conversation, then whichever window shows the chat
 * clears its view. It sends nothing.
 */
export function NewChatButton({ label, primary, className }: ButtonCommonProps & { label?: string }) {
  const [status, setStatus] = useState<"idle" | "working" | "error">("idle");

  const handleClick = useCallback(async () => {
    setStatus("working");
    try {
      await invoke(COMMANDS.CONVERSATIONS_NEW_CONVERSATION);
      await emit(EVENTS.MENU_NEW_CHAT_REQUESTED);
      setStatus("idle");
    } catch (err) {
      console.warn("NewChatButton: could not start a new chat", shapeOf(err));
      setStatus("error");
    }
  }, []);

  return (
    <span className="inline-flex flex-col items-end gap-1">
      <Button
        type="button"
        size="card"
        variant={primary ? "default" : "secondary"}
        onClick={handleClick}
        disabled={status === "working"}
        className={className}
      >
        {label || "Start new chat"}
      </Button>
      {status === "error" && (
        <span role="alert" className="text-[11px] text-muted-foreground">
          Could not start a new chat. Try again.
        </span>
      )}
    </span>
  );
}

// ============================================================
// InertButton — a bare <Button> the model wrote, bound to nothing
// ============================================================

/**
 * The registry used to hand the model the raw shadcn Button. Nothing can be
 * wired to it from markup, so every one it wrote was a button that did
 * nothing when pressed: the dead-control defect. It still renders, so an
 * answer that leaned on it keeps its words and its shape, but it is disabled,
 * and it never takes a click. The working buttons are QueryButton, OpenButton
 * and CopyButton.
 *
 * It takes only `children` and `className`. A `variant`, `size` or `onClick`
 * the model wrote is dropped on purpose: a disabled control has one look, and
 * a handler from markup was never real.
 */
export function InertButton({
  children,
  className,
}: {
  children?: React.ReactNode;
  className?: string;
  [prop: string]: unknown;
}) {
  return (
    <Button type="button" size="card" variant="secondary" disabled data-state="inert" className={className}>
      {children}
    </Button>
  );
}

// ============================================================
// OpenButton — open a URL or file path
// ============================================================

interface OpenButtonProps extends ButtonCommonProps {
  /** URL to open in default browser */
  url?: string;
  /** File path to open — converted to file:// URL */
  path?: string;
  /** Application name to open (e.g. "Safari", "Finder") */
  app?: string;
  /** Button label */
  label?: string;
}

export function OpenButton({ url, path, app, label, primary, className }: OpenButtonProps) {
  const [status, setStatus] = useState<"idle" | "loading" | "error">("idle");

  const handleClick = useCallback(async () => {
    setStatus("loading");
    try {
      if (app) {
        await invoke(COMMANDS.DESKTOP_OPEN_APPLICATION, { appName: app });
      } else if (path) {
        // The model writes paths the way people say them, "~/Downloads".
        // Dropping the tilde used to send file:///Downloads, a folder that
        // does not exist, so the button looked pressed and nothing opened.
        const expanded = path.startsWith("~")
          ? path.replace(/^~/, (await homeDir()).replace(/\/$/, ""))
          : path;
        const fileUrl = expanded.startsWith("file://") ? expanded : `file://${expanded}`;
        await invoke(COMMANDS.DESKTOP_OPEN_URL, { url: fileUrl });
      } else if (url) {
        await invoke(COMMANDS.DESKTOP_OPEN_URL, { url });
      }
      setStatus("idle");
    } catch (err) {
      console.error("OpenButton: Failed to open:", err);
      setStatus("error");
      setTimeout(() => setStatus("idle"), 3000);
    }
  }, [url, path, app]);

  const target = app || path || url || "";
  const displayLabel = label || (app ? app : path ? path.split("/").pop() : target);

  return (
    <span className="inline-flex flex-col items-end gap-1">
      <Button
        type="button"
        size="card"
        variant={primary ? "default" : "secondary"}
        onClick={handleClick}
        disabled={status === "loading"}
        className={className}
      >
        {displayLabel}
      </Button>
      {status === "error" && (
        <span className="text-[11px] text-muted-foreground">Could not open that.</span>
      )}
    </span>
  );
}

// ============================================================
// CliSetupButton — sign in to, or install, the AI tool (LAC-9324)
// ============================================================

interface CliSetupButtonProps extends ButtonCommonProps {
  /** Which tool: "claude" or "codex" */
  tool: string;
  /**
   * Accepted so model-authored JSX still parses, and ignored: a model can write
   * any value here. The text comes from the tool's state, read in Rust (LAC-10048).
   */
  problem?: string;
  /** Accepted so model-authored JSX still parses, and ignored, like `problem`. */
  label?: string;
  /** Id of the refused message to send again. Without a known one nothing is sent. */
  retry?: string;
}

type CliSetupOutcome =
  | { ready: { retry: string | null; conversation: string | null } }
  | "still_signed_out"
  | "install_failed"
  | "busy";

/**
 * What `cli_setup_status` reads from the tool itself. `busy`: another card is
 * setting the tool up. `unknown`: the sign-in check stalled, so the card says
 * the neutral "Set up" and stays pressable; a press signs in and re-verifies
 * (LAC-10166).
 */
type CliStatus = "missing" | "signed_out" | "ready" | "busy" | "unknown";

const CLI_STATUSES: readonly string[] = ["missing", "signed_out", "ready", "busy", "unknown"];

/** How often a card waiting on another card's setup asks again. */
const BUSY_RECHECK_MS = 2000;

/**
 * Display only: Rust installs the tool or runs its sign-in, waits for the
 * browser, reads the sign-in state from the tool, and hands back the message
 * to send again. This button just asks and sends it.
 *
 * The text comes from the tool's state as Rust reads it (`cli_setup_status`),
 * never from the `problem` or `label` props. A model-authored reply can render
 * this component and write any props, and must not be able to call an install
 * button "Sign in" or "Continue" (LAC-9836, LAC-10048). Until the state is
 * known, or if it cannot be read, the button says the neutral "Set up".
 */
export function CliSetupButton({ tool, retry, primary, className }: CliSetupButtonProps) {
  const [status, setStatus] = useState<"idle" | "working" | "retry">("idle");
  const [hint, setHint] = useState("");
  const [cliStatus, setCliStatus] = useState<CliStatus | null>(null);

  // Only the newest probe may set the state: a slow mount probe must not
  // overwrite the post-press one, and nothing in flight lands after unmount (LAC-10065).
  const probeSeq = useRef(0);
  // A press can end after the card unmounts; its follow-up probe and state
  // updates must not run then (LAC-10076).
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  // `fresh` skips the shared read cards take on mount (LAC-10071): after a
  // press the label must reflect what the press changed.
  const probe = useCallback(async (fresh: boolean) => {
    if (!mounted.current) return;
    const seq = ++probeSeq.current;
    let next: CliStatus | null = null;
    try {
      const read = await invoke<unknown>(COMMANDS.AGENT_CLI_SETUP_STATUS, { tool, fresh });
      next = typeof read === "string" && CLI_STATUSES.includes(read) ? (read as CliStatus) : null;
    } catch {
      next = null;
    }
    if (mounted.current && seq === probeSeq.current) setCliStatus(next);
  }, [tool]);

  useEffect(() => {
    void probe(false);
    return () => {
      probeSeq.current++;
    };
  }, [probe]);

  const missing = cliStatus === "missing";
  const signedOut = cliStatus === "signed_out";
  // Another card is setting this tool up. Wait for it instead of offering a
  // press that could only answer "Already working on it."
  const busy = cliStatus === "busy";

  // An interval, not a timeout: a re-read that answers `busy` again sets the
  // same value, which does not re-render, so a timeout would never re-arm
  // (LAC-10166). Only `busy` polls; `unknown` waits for a press.
  useEffect(() => {
    if (!busy) return;
    const timer = setInterval(() => void probe(false), BUSY_RECHECK_MS);
    return () => clearInterval(timer);
  }, [busy, probe]);

  const handleClick = useCallback(async () => {
    setStatus("working");
    try {
      const outcome = await invoke<CliSetupOutcome>(COMMANDS.AGENT_CLI_SETUP_RUN, {
        tool,
        retry: retry ?? null,
      });
      if (!mounted.current) return;
      if (typeof outcome === "object" && "ready" in outcome) {
        setStatus("idle");
        if (outcome.ready.retry) {
          try {
            await dispatchQuery(outcome.ready.retry, outcome.ready.conversation, retry);
          } catch (err) {
            if (!mounted.current) return;
            // The backend kept the message; the same card can send it again.
            // Length only: the error text can quote the message.
            console.warn("CliSetupButton: send failed", shapeOf(err));
            // Matches `CONVERSATION_GONE` in conversations.rs.
            setHint(
              err === "conversation_gone"
                ? "That conversation is gone."
                : "Couldn't send your message. Try again.",
            );
            setStatus("retry");
          }
        }
        return;
      }
      setHint(
        outcome === "install_failed"
          ? "That didn't install. Try again."
          : outcome === "busy"
            ? "Already working on it."
            : "Not signed in yet. Try again.",
      );
      setStatus("retry");
    } catch (err) {
      console.warn("CliSetupButton: setup failed", shapeOf(err));
      if (!mounted.current) return;
      setHint("That didn't finish. Try again.");
      setStatus("retry");
    } finally {
      // The press may have installed without signing in: say what is left.
      void probe(true);
    }
  }, [tool, retry, probe]);

  return (
    <span className="inline-flex flex-col items-end gap-1">
      <Button
        type="button"
        size="card"
        variant={primary ? "default" : "secondary"}
        onClick={handleClick}
        disabled={status === "working" || busy}
        className={className}
      >
        {status === "working" || busy
          ? missing ? "Installing…" : signedOut ? "Waiting for sign in…" : "Setting up…"
          : missing ? "Install" : signedOut ? "Sign in" : "Set up"}
      </Button>
      {status === "retry" && (
        <span className="text-[11px] text-muted-foreground">{hint}</span>
      )}
    </span>
  );
}

// ============================================================
// CopyButton — copy text to clipboard
// ============================================================

interface CopyButtonProps extends ButtonCommonProps {
  /** Text to copy */
  text: string;
  /** Button label */
  label?: string;
}

export function CopyButton({ text, label = "Copy", primary, className }: CopyButtonProps) {
  const [copied, setCopied] = useState(false);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    return () => {
      if (timerRef.current) clearTimeout(timerRef.current);
    };
  }, []);

  const handleClick = useCallback(async () => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      if (timerRef.current) clearTimeout(timerRef.current);
      timerRef.current = setTimeout(() => setCopied(false), 1500);
    } catch (err) {
      console.error("CopyButton: Failed to copy:", err);
    }
  }, [text]);

  // Both words are laid out in one cell, so the button keeps the wider width.
  return (
    <Button
      type="button"
      size="card"
      variant={primary ? "default" : "secondary"}
      onClick={handleClick}
      className={className}
    >
      <span className="grid">
        <span className={cn("col-start-1 row-start-1", copied && "invisible")}>{label}</span>
        <span className={cn("col-start-1 row-start-1", !copied && "invisible")} aria-hidden={!copied}>
          Copied
        </span>
      </span>
    </Button>
  );
}
