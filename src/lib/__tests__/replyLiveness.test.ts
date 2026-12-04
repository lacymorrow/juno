import { describe, expect, it } from "vitest";
import { isCurrentReply } from "@/lib/replyLiveness";
import type { ChatMessage } from "@/types/chat";

const user = (content: string): ChatMessage => ({ role: "user", content, timestamp: 1 });
const reply = (content: string, extra: Partial<ChatMessage> = {}): ChatMessage => ({
  role: "assistant",
  content,
  timestamp: 2,
  ...extra,
});
const toolRow = (): ChatMessage => ({
  role: "tool_call_request",
  content: "Using tool: computer",
  tool_name: "computer",
  timestamp: 3,
});
const system = (content: string): ChatMessage => ({ role: "system", content, timestamp: 4 });

describe("isCurrentReply", () => {
  it("is true for the latest finished reply", () => {
    const c = [user("Paint the walls"), reply("Pick a colour.")];
    expect(isCurrentReply(c, 1)).toBe(true);
  });

  it("is false once the person has said something after it", () => {
    const c = [user("Paint the walls"), reply("Pick a colour."), user("Slate, please")];
    expect(isCurrentReply(c, 1)).toBe(false);
  });

  it("is false once Juno has answered again", () => {
    const c = [user("a"), reply("first"), user("b"), reply("second")];
    expect(isCurrentReply(c, 1)).toBe(false);
    expect(isCurrentReply(c, 3)).toBe(true);
  });

  it("is false while the reply is still streaming", () => {
    const c = [user("a"), reply("<Actions>", { isStreaming: true })];
    expect(isCurrentReply(c, 1)).toBe(false);
  });

  it("is not superseded by rows that are not turns", () => {
    const c = [user("a"), reply("done"), toolRow(), system("Connected."), { ...reply("..."), role: "thinking" as const }];
    expect(isCurrentReply(c, 1)).toBe(true);
  });

  it("is false for anything that is not a reply", () => {
    const c = [user("a"), reply("b")];
    expect(isCurrentReply(c, 0)).toBe(false);
    expect(isCurrentReply(c, 7)).toBe(false);
  });
});
