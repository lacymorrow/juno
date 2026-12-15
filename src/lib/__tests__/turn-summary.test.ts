import { describe, expect, it } from "vitest";
import { turnScreenshots } from "@/lib/turn-summary";
import type { ChatMessage } from "@/types/chat";

const user = (t: number): ChatMessage => ({ role: "user", content: "go", timestamp: t });
const reply = (t: number): ChatMessage => ({ role: "assistant", content: "done", timestamp: t });
const tool = (name: string, extra: Partial<ChatMessage> = {}): ChatMessage => ({
	role: "tool_call_request",
	content: name,
	tool_name: name,
	...extra,
});

describe("turnScreenshots", () => {
	it("returns the captures of this turn only", () => {
		const convo = [
			user(0), tool("computer", { screenshot_base64: "one" }), reply(100),
			user(200), tool("computer", { screenshot_base64: "two" }), reply(300),
		];
		expect(turnScreenshots(convo, 5).map((s) => s.base64)).toEqual(["two"]);
		expect(turnScreenshots(convo, 2).map((s) => s.base64)).toEqual(["one"]);
	});

	it("keeps them in capture order", () => {
		const convo = [
			user(0),
			tool("computer", { screenshot_base64: "a" }),
			tool("computer", { tool_args: { action: "left_click" } }),
			tool("computer", { screenshot_base64: "b" }),
			reply(100),
		];
		expect(turnScreenshots(convo, 4).map((s) => s.base64)).toEqual(["a", "b"]);
	});

	it("includes a capture that came back without an image", () => {
		// A denied screen-recording permission, a failed capture, or an image
		// pruned from visual context. The disclosure says so; dropping the entry
		// here would make it silent instead.
		const convo = [user(0), tool("capture_screenshot"), reply(100)];
		expect(turnScreenshots(convo, 2)).toEqual([
			{ base64: undefined, toolName: "capture_screenshot" },
		]);
	});

	it("includes a result whose request was lost", () => {
		const orphan: ChatMessage = {
			role: "tool_call_result",
			content: "done",
			tool_name: "capture_screenshot",
			screenshot_base64: "orphan",
		};
		expect(turnScreenshots([user(0), orphan, reply(100)], 2).map((s) => s.base64))
			.toEqual(["orphan"]);
	});

	it("reports captures while the reply is still streaming", () => {
		// A computer-use turn holds the bubble open for a minute and the person
		// watching it work wants the captures as they land.
		const open: ChatMessage = { ...reply(1000), isStreaming: true };
		const convo = [user(0), tool("computer", { screenshot_base64: "live" }), open];
		expect(turnScreenshots(convo, 2)).toHaveLength(1);
	});

	it("is empty for anything that is not an assistant reply", () => {
		expect(turnScreenshots([user(0), tool("computer", { screenshot_base64: "x" })], 1))
			.toEqual([]);
	});
});
