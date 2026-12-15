/**
 * Which reply an agent-rendered control belongs to, and whether that reply
 * is still current.
 *
 * The transcript sets this once per assistant bubble (see `isCurrentReply`).
 * Controls that continue the conversation (QueryButton, Form) read it and go
 * inert when the reply they sit in has been superseded. Controls that do not
 * depend on the conversation (OpenButton, CopyButton, NowPlayingCard) never
 * read it.
 *
 * Outside the transcript (the component gallery, a unit test) there is no
 * provider, and the answer is "current": a control is live unless something
 * says otherwise about the reply around it.
 */

import { createContext, useContext } from "react";

interface ReplyContextValue {
  /** Nothing the person or Juno said comes after this reply, and it has finished streaming. */
  current: boolean;
}

export const ReplyContext = createContext<ReplyContextValue | null>(null);

export function useReplyIsCurrent(): boolean {
  return useContext(ReplyContext)?.current ?? true;
}
