import { EVENTS } from "@/lib/constants.generated";

/** What tells a bar that failed to render there is something new to draw. */
export const BAR_EVENTS = [
  EVENTS.BAR_STATE_UPDATE,
  EVENTS.BAR_PRESENTED,
  EVENTS.BAR_TOGGLE_PANE,
  EVENTS.BAR_CONFIG_CHANGED,
  EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED,
  EVENTS.MESSAGES_CONVERSATION_LOADED,
];
