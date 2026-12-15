import type { ChatMessage } from "@/types/chat";

/**
 * Whether a reply is still the one the conversation is waiting on.
 *
 * A reply carries controls that continue the conversation: a QueryButton
 * sends a follow-up, a Form sends answers. Those only mean something while
 * the reply is the latest word. Once the person has said something else, or
 * Juno has answered again, the question the buttons answer has moved on, and
 * a press would land a stale follow-up in a conversation that no longer
 * expects it (and, during a run, end that run).
 *
 * So a reply is current when nothing the person or Juno said follows it.
 * Rows the transcript does not treat as turns (tool calls, system notes,
 * thinking) do not supersede it. A reply still streaming is not current
 * either: its markup may be half-written and the turn is not over.
 *
 * Pure, so the rule is testable without a renderer. Display-only: it decides
 * what is clickable, never what the backend does with a query.
 */
export function isCurrentReply(conversation: readonly ChatMessage[], index: number): boolean {
  const msg = conversation[index];
  if (!msg || msg.role !== "assistant" || msg.isStreaming) return false;
  for (let i = index + 1; i < conversation.length; i++) {
    const role = conversation[i].role;
    if (role === "user" || role === "assistant") return false;
  }
  return true;
}
