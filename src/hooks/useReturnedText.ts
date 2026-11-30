import type { Dispatch, SetStateAction } from "react";
import { useMessageQueue } from "@/hooks/useMessageQueue";
import { joinDrafts } from "@/lib/queuedMessages";

/**
 * For the bar looks that draw no queued cards: a stop still hands the queued
 * words back to their text box, so nothing is dropped.
 */
export function useReturnedText(setText: Dispatch<SetStateAction<string>>): void {
  useMessageQueue("bar", (returned) => setText((current) => joinDrafts(returned.text, current)));
}
