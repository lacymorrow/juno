// Canonical ChatMessage type — single source of truth for the chat conversation model.
// All consumers import from here.

/** What copy, share and save start from: one assistant reply plus the question it answered. */
export type ResponseExportInput = {
  question?: string;
  content: string;
  spoken: string[];
  timestamp?: number;
};

export type ChatMessage = {
  role:
    | "user"
    | "assistant"
    | "system"
    | "tool_call_request"
    | "tool_call_result"
    | "thinking";
  content: string;
  isJsx?: boolean;
  /**
   * Guidance the app wrote about itself (onboarding, status), not an answer to
   * anything. It reads like a reply, so without this flag the UI offers to copy
   * and share "Setup complete. Welcome to Juno!".
   */
  notice?: boolean;
  /**
   * Pictures the person attached to this message, as data URLs. Shown as
   * thumbnails in their own bubble so an attachment is visibly part of what
   * they sent.
   */
  images?: string[];
  screenshot_base64?: string;
  tool_name?: string;
  tool_args?: any;
  tool_output?: any;
  success?: boolean;
  /**
   * The result line for a `tool_call_request` that has completed.
   *
   * A tool call and its result are one row, not two: `success` switches the row
   * from running to done, and this carries the outcome text. `content` stays as
   * the request description so the row keeps its title after it resolves.
   */
  result_content?: string;
  timestamp?: number;
  /**
   * What the step is, in words, written by Rust (`describe_tool_call`). The
   * page renders it and never parses `tool_args` to build a sentence.
   */
  title?: string;
  /** Joins a request to its result. Absent on history from before it existed. */
  tool_use_id?: string;
  /** How long the step ran, from the result's `execution_time_ms`. */
  duration_ms?: number;
  /** When the request reached the page: the clock of a running step starts here. */
  requested_at?: number;
  /**
   * Rust ended this step without a real result (Escape, turn end, the process
   * died). Set only from the backend's terminal result; the page never decides it.
   */
  stopped?: boolean;
  isStreaming?: boolean;
  messageId?: string;
  agent_state?: string;
  tool_id?: string;
  approval_state?: "pending" | "approved" | "denied";
  ax_grounded?: boolean;
  ax_role?: string | null;
  ax_label?: string | null;
  ax_screen_coordinate?: [number, number];
  ax_action?: string;
  risk_level?: "low" | "medium" | "high" | "critical";
  target_app?: string;
  approval_timeout_seconds?: number;
  /**
   * A request needed an app that is not connected (LAC-4210). The row renders
   * as a card with one button, "Connect {app_name}"; the button runs the
   * app's own consent flow in the browser and then retries `retry_query`.
   */
  connect_app?: { toolkit_slug: string; app_name: string };
  /** The spoken/typed request to retry once the app connects. */
  retry_query?: string;
  /**
   * What a "Don't ask again" on this prompt would cover, in words a person can
   * read ("terminal commands", "the browser"), written by Rust.
   *
   * Absent means the button is not offered. Rust leaves it out for anything
   * irreversible, because no mode and no standing grant waives that floor, so a
   * button claiming otherwise would be another control that does not do what it
   * says.
   */
  always_allow_label?: string | null;
  /**
   * Set only for a send (a text or an email): the message as it will go out,
   * recipient as Contacts resolved them. The approval is drawn as a
   * MessageCard and answered by "send it" or its Send button.
   */
  message?: {
    kind?: "text" | "email" | string;
    to?: string;
    address?: string;
    service?: string;
    subject?: string;
    body?: string;
    prompt?: string;
  } | null;
  /**
   * Set only for a permission ask (`mac_apps::preflight`): the one line, and
   * the prompt that was spoken. Drawn as a PermissionAskCard with one button,
   * Continue, answered by that button or by saying "continue".
   */
  permission?: {
    line?: string;
    prompt?: string;
    permissions?: string[];
  } | null;
  continuation_request_id?: string;
  continuation_state?: "pending" | "stopped" | "continued";
  tts_metadata?: {
    has_spoken_content: boolean;
    tts_parts: string[];
    total_spoken_text: string;
  };
};
