/**
 * The chat transcript with a scripted conversation (route `/__transcript-preview`).
 *
 * A dev-only bench for the controls a reply carries and what happens to them
 * as the conversation moves on (LAC-9617). It runs the REAL `ChatContainerV2`
 * on a fixed list of messages, so what you see is what the main window and
 * the bar pane draw, with the same Tauri stand-in the component gallery uses:
 * nothing here can send a query or reach a real app.
 *
 * Query:
 *   scene=superseded    a reply with follow-up buttons and a form, before and
 *                       after the person has moved on (default)
 *   scene=continuation  the "Stop or continue?" row pending, stopped, continued
 *   scene=overflow      a conversation that outgrew the model, shed and answered
 *   scene=overflow-exhausted  the same, still refused after shedding
 *   scene=reasoning-flagged  Claude declined the turn; the way on is a new chat
 *   theme=light|dark    (default light)
 *
 * Unlinked, never reachable through normal UI. Only this route imports it.
 */

import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { useEffect, useMemo } from "react";
import { ChatContainerV2 } from "@/components/chat/ChatContainerV2";
import type { ChatMessage } from "@/types/chat";

let installed = false;
function installPreviewTauri(): void {
  if (installed || typeof window === "undefined") return;
  installed = true;
  mockWindows("main");
  mockIPC(
    async (cmd) => {
      if (cmd === "plugin:path|resolve_directory") return "/Users/demo/";
      if (cmd === "plugin:window|theme") return null;
      // dispatch_query, respond_to_agent_continuation, open_url: accepted and dropped.
      return null;
    },
    { shouldMockEvents: true },
  );
}

const T0 = Date.UTC(2026, 11, 2, 15, 4, 0);
const at = (seconds: number) => T0 + seconds * 1000;

const COLOURS = `Three that work with the oak floor.

<Actions>
  <QueryButton query="Repaint the walls in Clay #C9A47E" label="Clay" primary />
  <QueryButton query="Repaint the walls in Slate #4A5D6C" label="Slate" />
  <QueryButton query="Repaint the walls in Moss #6B7A5A" label="Moss" />
</Actions>`;

const REMINDER = `<Form title="New reminder" submit="Create reminder" intro="Create this reminder:">
  <Field label="What"><Input name="what" placeholder="Call Maya" /></Field>
  <Field label="When"><Input name="when" placeholder="Tomorrow 9 AM" /></Field>
  <Field label="Alert me"><Switch name="alert" defaultChecked /></Field>
</Form>`;

const user = (content: string, t: number): ChatMessage => ({ role: "user", content, timestamp: at(t) });
const reply = (content: string, t: number): ChatMessage => ({
  role: "assistant",
  content,
  timestamp: at(t),
  isJsx: true,
  messageId: `reply-${t}`,
});

// What a person reads when the conversation outgrew the model (LAC-10493).
// Both lines are emitted by Rust as ordinary streamed assistant replies
// (`announce_context_shed`), which is the point: neither is an error state.
//
// Kept in step by hand with `CONTEXT_SHED_NOTICE`
// (`src-tauri/src/agent/implementations/agent_runner.rs`) and
// `CONTEXT_TOO_LONG_REPLY` (`src-tauri/src/anthropic.rs`). Nothing generates
// these into TS, so if you change either constant, change it here too.
const SHED_NOTICE =
  "This chat got too long for the model to read, so I'm starting again from your last message.";
const TOO_LONG_REPLY =
  "This chat is too long for the model to read. Start a new chat and tell me where to pick up.";

// `reasoning_flag::DISPLAY` (`src-tauri/src/agent/reasoning_flag.rs`), by hand too.
const FLAGGED_REPLY = `Claude mistook that for a request to see its private reasoning, so it didn't answer. Start a new chat and ask again.

<NewChatButton label="Start new chat" primary />`;

const SCENES: Record<string, ChatMessage[]> = {
  // The first reply has moved on twice: the person answered in words, then
  // asked for something else and got a form. The buttons and the form from
  // the first exchange stay on the page and read as past; the newest form is
  // the one that is live.
  superseded: [
    user("What colour should I paint the living room?", 0),
    reply(COLOURS, 4),
    user("Slate. Set a reminder to buy the paint.", 30),
    reply(REMINDER, 34),
    user("Actually, make it a note instead.", 80),
    reply(REMINDER.replace("New reminder", "New note").replace("Create reminder", "Create note"), 84),
  ],
  // The recovery: the provider refused the conversation as too long, Juno
  // shed the history down to this question and asked again, and the retry
  // answered. The notice reads as a normal reply because nothing went wrong.
  overflow: [
    user("Which of those windows is the one I had open before lunch?", 0),
    reply(SHED_NOTICE, 2),
    reply("The second one, Preview, with last quarter's invoices in it.", 6),
  ],
  // The other outcome: still refused after shedding, so there is nothing
  // smaller left to send and the turn ends on the plain line.
  "overflow-exhausted": [
    user("Here are the twelve screenshots, compare them all.", 0),
    reply(SHED_NOTICE, 2),
    reply(TOO_LONG_REPLY, 8),
  ],
  // Claude read the turn as a request for its reasoning. The turn's own bubble
  // closes on the reply, so there is one message, not two.
  "reasoning-flagged": [
    user("Can you open Chrome and check my calendar?", 0),
    reply(FLAGGED_REPLY, 4),
  ],
  continuation: [
    user("Rename every screenshot on the Desktop by date.", 0),
    {
      role: "system",
      content: "Agent reached step 20/20. Stop or continue?",
      continuation_request_id: "req-a",
      continuation_state: "stopped",
      timestamp: at(40),
    },
    user("Try again, and keep going this time.", 100),
    {
      role: "system",
      content: "Agent reached step 20/20. Stop or continue?",
      continuation_request_id: "req-b",
      continuation_state: "continued",
      timestamp: at(140),
    },
    {
      role: "system",
      content: "Agent reached step 40/40. Stop or continue?",
      continuation_request_id: "req-c",
      continuation_state: "pending",
      timestamp: at(190),
    },
  ],
};

export default function TranscriptPreview() {
  installPreviewTauri();
  const params = useMemo(() => new URLSearchParams(window.location.search), []);
  const scene = SCENES[params.get("scene") ?? "superseded"] ?? SCENES.superseded;
  const dark = params.get("theme") === "dark";

  useEffect(() => {
    document.documentElement.classList.toggle("dark", dark);
    document.documentElement.style.background = dark ? "#1e1e1e" : "#ffffff";
  }, [dark]);

  return (
    <div className="flex h-screen flex-col bg-background text-foreground">
      <ChatContainerV2
        conversation={scene}
        copiedMessageId={null}
        onCopyResponse={() => {}}
        onShareResponse={() => {}}
        onExamplePromptSelect={() => {}}
      />
    </div>
  );
}
