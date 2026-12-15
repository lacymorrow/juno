import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { COMMANDS } from "@/lib/constants.generated";
import type { ChatMessage } from "@/types/chat";

/**
 * Characters in the newest message: how a reply "kept growing" is told.
 * Non-string content (a tool call or approval card) counts as 0 on purpose: a
 * tail that changes state while you are away is not a "kept growing" reply.
 */
const tailChars = (conversation: ChatMessage[]): number => {
  const last = conversation[conversation.length - 1];
  return typeof last?.content === "string" ? last.content.length : 0;
};

/**
 * The person's own messages are never "new". A watermark taken before their
 * first message reached the view points at it, so skip forward to the first
 * reply; none yet means no line.
 */
const firstFromOthers = (
  conversation: ChatMessage[],
  index: number | null,
): number | null => {
  if (typeof index !== "number") return null;
  for (let i = index; i < conversation.length; i += 1) {
    if (conversation[i].role !== "user") return i;
  }
  return null;
};

const isAway = () => document.hidden || !document.hasFocus();

/**
 * Index (into `conversation`) of the first message that arrived while the
 * window was hidden or unfocused, or null.
 *
 * Rust keeps the last-seen mark per conversation and decides where the line
 * goes; this only reports the window leaving and returning, and the shape of
 * the conversation at each moment. Driven by window events, no timers.
 * Failures are swallowed: a missing "New" line is the whole cost.
 *
 * The line clears when the person sends, switches conversation, or leaves
 * again.
 */
export function useNewMessagesMarker(
  conversation: ChatMessage[],
  sentCount: number,
): number | null {
  const [marker, setMarker] = useState<number | null>(null);
  const latest = useRef(conversation);
  latest.current = conversation;
  const away = useRef(false);
  // Bumped whenever the line is cleared or a new answer is asked for, so an
  // `unseen_since` reply that lands after a send, a switch or a second blur
  // is dropped instead of drawing a line the person has already dismissed.
  const requestId = useRef(0);

  // Which conversation this is, as far as the view can tell: a new chat or a
  // loaded one starts with a different first message.
  const first = conversation[0];
  const conversationKey = first?.messageId ?? first?.timestamp ?? null;

  // An empty chat gaining its first message is the same conversation, not a
  // switch: only a key moving from one message to another clears the line.
  const previousKey = useRef(conversationKey);
  useEffect(() => {
    const switched =
      previousKey.current !== null && previousKey.current !== conversationKey;
    previousKey.current = conversationKey;
    if (!switched) return;
    requestId.current += 1;
    setMarker(null);
  }, [conversationKey]);

  // Sending clears the line, whatever the key did.
  useEffect(() => {
    requestId.current += 1;
    setMarker(null);
  }, [sentCount]);

  useEffect(() => {
    // Which events a hidden bar panel's webview really fires is unmeasured
    // (LAC-9753). Ids and counts only, so the log answers it. The mount line
    // records the starting state, so a panel that never fires an event is
    // still on record (and is told apart from broken log forwarding).
    // Temporary: remove once LAC-9753's attended run has its answer.
    const logState = (what: string) =>
      console.info(
        `[NewMarker] ${what} hidden=${document.hidden} focused=${document.hasFocus()} prevAway=${away.current} count=${latest.current.length}`,
      );

    away.current = isAway();
    logState("init");

    const sync = (event: Event) => {
      logState(event.type);
      const nowAway = isAway();
      if (nowAway === away.current) return;
      away.current = nowAway;
      const current = latest.current;
      const args = { count: current.length, tailChars: tailChars(current) };

      const mine = ++requestId.current;

      if (nowAway) {
        setMarker(null);
        invoke(COMMANDS.CONVERSATIONS_CONVERSATION_SEEN_COMMIT, args).catch(() => {});
        return;
      }
      invoke<number | null>(COMMANDS.CONVERSATIONS_CONVERSATION_UNSEEN_SINCE, args)
        .then((index) => {
          if (mine !== requestId.current) return;
          setMarker(firstFromOthers(latest.current, index));
        })
        .catch(() => {});
    };

    window.addEventListener("blur", sync);
    window.addEventListener("focus", sync);
    document.addEventListener("visibilitychange", sync);
    return () => {
      window.removeEventListener("blur", sync);
      window.removeEventListener("focus", sync);
      document.removeEventListener("visibilitychange", sync);
    };
  }, []);

  return marker;
}
