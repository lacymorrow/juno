import { Component, useEffect, type ErrorInfo, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";

import { useEventListener } from "@/hooks/useEventListener";
import { COMMANDS } from "@/lib/constants.generated";
import { formatArg } from "@/lib/forwardLogs";

/**
 * One quiet retry per this long. A render that fails once (data that was not
 * there yet) comes straight back; one that keeps failing settles on the
 * fallback and waits for a reset signal instead of looping.
 */
export const RETRY_WINDOW_MS = 10_000;
/** Different errors logged per boundary, so a failing stream cannot flood the log. */
const MAX_LOGGED_ERRORS = 10;
/** Characters of the error put ahead of the component stack. */
const MAX_HEADLINE_CHARS = 500;

/**
 * Straight to Rust, not through `console`: release builds strip every
 * `console.*` call (terser `drop_console`), so a console line would never
 * reach Juno's log from the app people run.
 */
async function logRenderError(surface: string, error: unknown, componentStack: string) {
  // Rust caps the line, so order is priority: what broke (kept short), then
  // which component, then the JS stack. Cut by code point: half a surrogate
  // pair would make Rust reject the whole call.
  const headline = Array.from(String(error)).slice(0, MAX_HEADLINE_CHARS).join("");
  const message = `[render] ${surface} failed: ${headline} |${componentStack} | ${formatArg(error)}`;
  try {
    await invoke(COMMANDS.APP_FRONTEND_LOG, { entries: [{ level: "error", message }] });
  } catch {
    // Nowhere left to say it, and the boundary has already done its job.
  }
}

interface RecoverableBoundaryProps {
  /** Names this surface in the log. */
  surface: string;
  children: ReactNode;
  /** The surface's normal empty state. Nothing is drawn by default. */
  fallback?: ReactNode;
  /** A change to any of these (navigation, new data) tries the surface again. */
  resetKeys?: readonly unknown[];
  /** Backend events that mean there is something new to draw. */
  resetOnEvents?: readonly string[];
  /** Try again when the person comes back to the window. */
  resetOnFocus?: boolean;
  /** The quiet retry is spent and the fallback is staying up. */
  onGiveUp?: () => void;
}

interface RecoverableBoundaryState {
  failed: boolean;
}

/**
 * Keeps a render error inside one surface: the rest of the window stays up,
 * the person sees that surface's ordinary empty state (never a bug report),
 * and the log gets the error with its component stack.
 */
export class RecoverableBoundary extends Component<
  RecoverableBoundaryProps,
  RecoverableBoundaryState
> {
  state: RecoverableBoundaryState = { failed: false };

  private lastRetry = Number.NEGATIVE_INFINITY;
  private logged = new Set<string>();

  static getDerivedStateFromError(): RecoverableBoundaryState {
    return { failed: true };
  }

  componentDidCatch(error: unknown, info: ErrorInfo) {
    const signature = String(error);
    if (!this.logged.has(signature) && this.logged.size < MAX_LOGGED_ERRORS) {
      this.logged.add(signature);
      void logRenderError(this.props.surface, error, info.componentStack ?? "");
    }
    const now = performance.now();
    if (now - this.lastRetry >= RETRY_WINDOW_MS) {
      this.lastRetry = now;
      this.reset();
    } else {
      this.props.onGiveUp?.();
    }
  }

  componentDidUpdate(prev: RecoverableBoundaryProps, prevState: RecoverableBoundaryState) {
    // `prevState.failed`: the update that broke the surface usually changed the
    // keys too, and resetting on that same change would loop.
    if (this.state.failed && prevState.failed && changed(prev.resetKeys, this.props.resetKeys)) {
      this.reset();
    }
  }

  private reset = () => this.setState({ failed: false });

  render() {
    if (!this.state.failed) return this.props.children;
    const { fallback = null, resetOnEvents = [], resetOnFocus = false } = this.props;
    return (
      <>
        {fallback}
        {/* Mounted only while failed, so a healthy surface listens to nothing extra. */}
        {resetOnEvents.map((event) => (
          <ResetOnEvent key={event} event={event} reset={this.reset} />
        ))}
        {resetOnFocus && <ResetOnFocus reset={this.reset} />}
      </>
    );
  }
}

function changed(before: readonly unknown[] = [], after: readonly unknown[] = []): boolean {
  return before.length !== after.length || before.some((key, i) => !Object.is(key, after[i]));
}

function ResetOnEvent({ event, reset }: { event: string; reset: () => void }) {
  useEventListener(event, reset);
  return null;
}

function ResetOnFocus({ reset }: { reset: () => void }) {
  useEffect(() => {
    window.addEventListener("focus", reset);
    return () => window.removeEventListener("focus", reset);
  }, [reset]);
  return null;
}
