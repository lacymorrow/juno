import { useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { stopTTS } from "@/lib/ttsService";
import type { ChatMessage } from "@/types/chat";
import { EVENTS, COMMANDS } from "@/lib/constants.generated";
import { useEventListener } from "@/hooks/useEventListener";
import { hasMixedContent } from "@/lib/mixedContent";
import { shapeOf } from "@/lib/logShape";
import { stepResultLine } from "@/lib/stepActivity";

/** Index of the last element matching `predicate`, or -1. */
function findLastIndex<T>(items: T[], predicate: (item: T) => boolean): number {
	for (let i = items.length - 1; i >= 0; i--) {
		if (predicate(items[i])) return i;
	}
	return -1;
}

/**
 * Place a message ahead of an assistant bubble that is still streaming.
 *
 * The backend opens the assistant bubble the moment a turn starts, before the
 * model has produced a single token. Reasoning and tool calls arrive after that
 * but happened *before* the answer, so appending them put the model's thinking
 * underneath its conclusion. Anything that belongs to the work goes in front of
 * the bubble that will hold the result.
 */
function insertBeforeOpenAssistant(
	prev: ChatMessage[],
	message: ChatMessage
): ChatMessage[] {
	const openBubble = prev.findIndex(
		(msg) => msg.role === "assistant" && msg.isStreaming
	);
	if (openBubble === -1) return [...prev, message];
	return [...prev.slice(0, openBubble), message, ...prev.slice(openBubble)];
}

/**
 * Close every bubble still marked as streaming.
 *
 * Called when the backend says the run is over (`agent-active` false,
 * `agent-error`, `agent-stop-all`). A stream normally closes on its own
 * `agent-stream-end`, but a run that is aborted mid-sentence may never send
 * one, and a bubble left open has consequences: `insertBeforeOpenAssistant`
 * keeps filing later rows in front of it, and `isCurrentReply` keeps its
 * buttons inert for good (LAC-9617). The run has ended, so no more chunks can
 * arrive for it; settling is display catching up with what Rust said.
 */
function settleOpenStreams(prev: ChatMessage[]): ChatMessage[] {
	if (!prev.some((msg) => msg.isStreaming)) return prev;
	return prev.map((msg) => (msg.isStreaming ? { ...msg, isStreaming: false } : msg));
}

// AX grounding audit payload emitted before each computer use click
type AxGroundingAuditEvent = {
	action: string;
	ax_grounded: boolean;
	ax_role: string | null;
	ax_label: string | null;
	screen_coordinate: [number, number];
	timestamp: number;
};

// Type definitions for backend events
// No `screenshot_base64` here, and that is not an omission. Rust's
// `SubmitQueryResult` (src-tauri/src/anthropic.rs) carries `screenshot_data`,
// a serde_json::Value that both construction sites set to None, so the field
// this used to declare never arrived. It made the chat's screenshot renderer
// look wired up when nothing could ever reach it. Captures travel on the
// tool-call events below, which is where the UI now reads them.
type SubmitQueryResult = {
	text: string;
	spoken_text?: string;
	agent_state: string;
};

type BackendResponsePayload = {
	query: string;
	response: SubmitQueryResult;
};

type ServerStatus = {
	backend_running: boolean;
	desktop_available: boolean;
};

type StreamingTextEvent = {
	chunk: string;
	message_id?: string;
	tts_content?: string;
	metadata?: {
		has_spoken_content?: boolean;
		spoken_text?: string;
	};
};

type StreamStartEvent = {
	message_id: string;
	notice?: boolean; // app guidance rather than a reply; see ChatMessage.notice
};

type StreamEndEvent = {
	message_id: string;
	complete_text: string;
	agent_state?: string; // "Finished", "Failed", "Cancelled", "Offline"
	is_jsx?: boolean; // true if content contains JSX components to render
	notice?: boolean; // app guidance rather than a reply; see ChatMessage.notice
};

type DictationStateChangeEvent = {
	previous_state: string;
	new_state: string;
	timestamp: number;
	reason: string;
	component: string;
};

interface AgentEventTauri {
	type: string;
	payload: {
		content?: string;
		tool_name?: string;
		tool_args?: any;
		tool_output?: any;
		success?: boolean;
		screenshot_base64?: string;
		tool_category?: string;
		notification_level?: string;
		estimated_duration?: string;
		[key: string]: any;
	};
}

interface UseBackendEventsProps {
	// Conversation management
	addSystemMessage: (content: string) => void;
	addAssistantMessage: (content: string, metadata?: Partial<ChatMessage>) => void;
	setConversationWithPruning: (updateFn: React.SetStateAction<ChatMessage[]>) => void;

	// State management
	setIsProcessing: (processing: boolean) => void;
	setServerStatus: (status: "connected" | "error" | "connecting") => void;

	// A secondary window (the floating bar) mirrors the conversation but must
	// not announce "Connected…" or probe the backend: the main window owns that.
	skipServerCheck?: boolean;
}

// Simple debounce function
function debounce<F extends (...args: any[]) => any>(func: F, waitFor: number) {
	let timeoutId: ReturnType<typeof setTimeout> | null = null;

	return (...args: Parameters<F>): void => {
		if (timeoutId !== null) {
			clearTimeout(timeoutId);
		}
		timeoutId = setTimeout(() => func(...args), waitFor);
	};
}

export function useBackendEvents({
	addSystemMessage,
	setConversationWithPruning,
	setIsProcessing,
	setServerStatus,
	skipServerCheck = false,
}: UseBackendEventsProps) {
	const hasCheckedServer = useRef(false);
	// Single-slot buffer: ax-grounding-audit fires before tool_call_result, so we
	// store the latest unattached audit here and consume it when the result arrives.
	//
	// The two are joined by nothing but their order, so an audit left here when a
	// run ends would be attached to a later, unrelated action and label it with
	// the wrong element. Every path that ends a run therefore discards it —
	// agent-stopping, agent-error, agent-stop-all — synchronously, ahead of any
	// await in those handlers.
	const lastAxAudit = useRef<AxGroundingAuditEvent | null>(null);

	// Handle backend responses via event listener.
	// Use refs to keep the debounced function stable while always calling latest handler.
	const backendResponseHandlerRef = useRef<(payload: BackendResponsePayload) => void>(() => {});
	backendResponseHandlerRef.current = (payload: BackendResponsePayload) => {
		console.log(`Debounced handler executing for a ${payload.query.length}-char query`);
		const { response } = payload;

		setConversationWithPruning((prevConversation) => {
			const hasStreamingMessage = prevConversation.some(
				(msg: ChatMessage) => msg.isStreaming && msg.role === "assistant"
			);

			const now = Date.now();
			const isRecentlyStreamed = prevConversation.some(
				(msg: ChatMessage) =>
					msg.role === "assistant" &&
					msg.content === response.text &&
					msg.timestamp &&
					now - msg.timestamp < 2000
			);

			if (!hasStreamingMessage && !isRecentlyStreamed) {
				console.log("Adding assistant message from backend response");
				const assistantMessage: ChatMessage = {
					role: "assistant",
					content: response.text,
					timestamp: Date.now(),
				};

				return [...prevConversation, assistantMessage];
			} else {
				if (hasStreamingMessage) {
					console.log("Skipping assistant message addition - streaming in progress");
				} else if (isRecentlyStreamed) {
					console.log("Skipping assistant message addition - recently streamed duplicate");
				}
				return prevConversation;
			}
		});

		setIsProcessing(false);
	};

	// Stable debounced function — created once, always calls latest handler via ref
	const handleBackendResponse = useRef(
		debounce((payload: BackendResponsePayload) => {
			backendResponseHandlerRef.current(payload);
		}, 100)
	).current;

	// Server status check (with duplicate prevention for React Strict Mode)
	useEffect(() => {
		if (skipServerCheck) return;
		const checkServer = async () => {
			if (hasCheckedServer.current) return;
			hasCheckedServer.current = true;

			try {
				const status: ServerStatus = await invoke(COMMANDS.UTILS_CHECK_SERVER_STATUS);
				if (status.backend_running) {
					setServerStatus("connected");
					// The same greeting either way. Someone who has not granted
					// Accessibility chose that, and opening every session by
					// telling them to go to System Settings is the nagging the
					// just-in-time ask exists to replace. Juno asks when it
					// actually reaches for it, with the reason attached.
					addSystemMessage("Connected. Enter your query below.");
				} else {
					setServerStatus("error");
					addSystemMessage("Backend is not responding. Please check logs.");
				}
			} catch (error) {
				setServerStatus("error");
				addSystemMessage(`Error connecting to backend: ${error}. Check console logs.`);
			}
		};
		checkServer();
	}, [setServerStatus, addSystemMessage, skipServerCheck]);

	// Listen for responses broadcast from the backend
	useEventListener<BackendResponsePayload>(
		EVENTS.SYSTEM_BACKEND_RESPONSE,
		(payload) => {
			console.log(
				`Received backend-response event: ${payload.query.length}-char query, response ${shapeOf(payload.response)}`,
			);
			handleBackendResponse(payload);
		}
	);

	// Listen for system status updates for observability
	useEventListener(
		EVENTS.SYSTEM_STATUS_UPDATE,
		(payload) => {
			console.log("System status update:", shapeOf(payload));
		}
	);

	// Listen for agent stopping events
	useEventListener(
		EVENTS.AGENT_STOPPING,
		async () => {
			console.log("Agent stopping event received - stopping TTS");
			lastAxAudit.current = null; // see lastAxAudit
			try {
				await stopTTS((msg, level) =>
					console.log(`[TTS-${level || "info"}] ${msg}`)
				);
			} catch (error) {
				console.error("Error stopping TTS:", error);
			}
		}
	);

	// Listen for TTS stop requests
	useEventListener(
		EVENTS.TTS_STOP_REQUESTED,
		async () => {
			console.log("TTS stop requested event received - stopping TTS immediately");
			try {
				await stopTTS((msg, level) =>
					console.log(`[TTS-${level || "info"}] ${msg}`)
				);
			} catch (error) {
				console.error("Error stopping TTS:", error);
			}
		}
	);

	// Listen for agent events (thinking, tool calls, etc.)
	useEventListener<AgentEventTauri>(
		EVENTS.AGENT_EVENT,
		(agentEvent) => {
			const { type, payload } = agentEvent;
			const currentTime = Date.now();

			// Handle conversation messages
			setConversationWithPruning((prev) => {
				let newMessage: ChatMessage | null = null;

				if (type === "thinking" && payload.content) {
					newMessage = {
						role: "thinking",
						content: payload.content || "Thinking...",
						timestamp: currentTime,
					};
				} else if (type === "tool_call_request" && payload.tool_name) {
					newMessage = {
						role: "tool_call_request",
						tool_name: payload.tool_name,
						tool_args: payload.tool_args,
						content: payload.content || `Using tool: ${payload.tool_name}`,
						timestamp: currentTime,
						requested_at: currentTime,
						...(payload.title && { title: payload.title }),
						...(payload.tool_use_id && { tool_use_id: payload.tool_use_id }),
					};
					// A second request with the same id is a re-send (the title got
					// final): update the row in place, never append a twin.
					const existing = payload.tool_use_id
						? prev.findIndex(
								(msg) =>
									msg.role === "tool_call_request" &&
									msg.tool_use_id === payload.tool_use_id
							)
						: -1;
					if (existing !== -1) {
						const merged = [...prev];
						const fresh = { ...newMessage } as Partial<ChatMessage>;
						delete fresh.timestamp;
						delete fresh.requested_at;
						merged[existing] = { ...merged[existing], ...fresh };
						return merged;
					}
				} else if (type === "tool_call_result" && payload.tool_name) {
					// Consume the AX audit buffer for computer use tool results
					const axAudit = payload.tool_name === "computer" ? lastAxAudit.current : null;
					lastAxAudit.current = null;

					const resultFields = {
						tool_output: payload.tool_output,
						success: payload.success,
						result_content: stepResultLine({
							content: payload.content,
							tool_output: payload.tool_output,
							tool_name: payload.tool_name,
							success: payload.success,
						}),
						screenshot_base64: payload.screenshot_base64,
						...(payload.execution_time_ms !== undefined && {
							duration_ms: payload.execution_time_ms,
						}),
						...(payload.stopped && { stopped: true }),
						...(axAudit && {
							ax_grounded: axAudit.ax_grounded,
							ax_role: axAudit.ax_role,
							ax_label: axAudit.ax_label,
							ax_screen_coordinate: axAudit.screen_coordinate,
							ax_action: axAudit.action,
						}),
					};

					// Fold the result into the call that produced it rather than
					// adding a second row. One tool call is one thing that happened;
					// showing the request and the result as separate messages doubled
					// the height of every computer-use turn for no added information.
					// By id when the backend sent one (a batch of the same tool
					// would otherwise fold results into the wrong rows), else by
					// the older heuristic: the last open request of that tool.
					const byId = payload.tool_use_id
						? prev.findIndex(
								(msg) =>
									msg.role === "tool_call_request" &&
									msg.tool_use_id === payload.tool_use_id
							)
						: -1;
					const pendingIndex =
						byId !== -1
							? byId
							: payload.tool_use_id
								? -1
								: findLastIndex(
										prev,
										(msg) =>
											msg.role === "tool_call_request" &&
											msg.tool_name === payload.tool_name &&
											msg.success === undefined
									);

					if (pendingIndex !== -1) {
						const merged = [...prev];
						merged[pendingIndex] = { ...merged[pendingIndex], ...resultFields };
						return merged;
					}

					// No matching call (a result that arrived without its request, or
					// after a reload) — fall back to a standalone row so it is never lost.
					newMessage = {
						role: "tool_call_result",
						tool_name: payload.tool_name,
						content: resultFields.result_content,
						timestamp: currentTime,
						...(payload.tool_use_id && { tool_use_id: payload.tool_use_id }),
						...resultFields,
					};
				} else if (type === "generic_content" && payload.content) {
					newMessage = {
						role: "system",
						content: payload.content || "System message",
						timestamp: currentTime,
					};
				}

				if (newMessage) {
					return insertBeforeOpenAssistant(prev, newMessage);
				}
				return prev;
			});
		}
	);

	// Listen for tool-approval-request — add inline approval message to conversation
	useEventListener<{
		tool_name: string;
		tool_id: string;
		tool_input: any;
		description: string;
		timestamp: number;
		risk_level?: "low" | "medium" | "high" | "critical";
		target_app?: string;
		timeout_seconds?: number;
		/** What "Always allow" would cover. Null when it is not on offer. */
		always_allow_label?: string | null;
		/** Set for a send: the message card's data. */
		message?: ChatMessage["message"];
		/** Set for a permission ask: the line the card shows. */
		permission?: ChatMessage["permission"];
	}>(
		EVENTS.TOOLS_APPROVAL_REQUEST,
		(payload) => {
			// Names the ask, never `tool_input`: tool input is file content, a shell
			// command, or the MCP environment being set, and this line goes to disk
			// (LAC-9338).
			console.log(
				`Tool approval request received (inline): ${payload.tool_name} ${payload.tool_id} risk=${payload.risk_level}`,
			);
			setConversationWithPruning((prev) => insertBeforeOpenAssistant(prev, {
					role: "tool_call_request",
					content: payload.description,
					tool_name: payload.tool_name,
					tool_args: payload.tool_input,
					tool_id: payload.tool_id,
					approval_state: "pending",
					risk_level: payload.risk_level,
					target_app: payload.target_app,
					always_allow_label: payload.always_allow_label ?? null,
					message: payload.message ?? null,
					permission: payload.permission ?? null,
					approval_timeout_seconds: payload.timeout_seconds ?? 60,
					timestamp: payload.timestamp,
			}));
		}
	);

	// A request needed an app that is not connected (LAC-4210). The backend
	// already swapped the vendor error for one sentence of model guidance;
	// this renders the other half, a card with one Connect button. The last
	// user message is captured now so the card can retry it after consent.
	useEventListener<{ toolkit_slug: string; app_name: string }>(
		EVENTS.INTEGRATIONS_CONNECT_REQUIRED,
		(payload) => {
			if (!payload?.toolkit_slug) return;
			setConversationWithPruning((prev) => {
				// One card per app per ask: a batch that fails twice must not
				// stack two identical buttons.
				const alreadyShowing = prev.some(
					(msg) =>
						msg.connect_app?.toolkit_slug === payload.toolkit_slug &&
						!msg.success
				);
				if (alreadyShowing) return prev;
				const lastUser = findLastIndex(prev, (msg) => msg.role === "user");
				return insertBeforeOpenAssistant(prev, {
					role: "system",
					notice: true,
					content: `${payload.app_name} is not connected.`,
					connect_app: payload,
					retry_query: lastUser === -1 ? undefined : prev[lastUser].content,
					timestamp: Date.now(),
				});
			});
		}
	);

	// Listen for tool-approval-resolved: settle the row however the question ended.
	//
	// Before this event the backend denied a timed-out approval and told the
	// frontend nothing, so `approval_state` stayed "pending": the Allow and
	// Don't allow buttons stayed on screen and pressing either did nothing,
	// because the request they referred to was gone. The same hole swallowed a
	// cancelled run. Rust now reports every outcome and this is what lands it.
	useEventListener<{
		tool_id: string;
		resolution: "approved" | "denied";
		reason?: string;
	}>(
		EVENTS.TOOLS_APPROVAL_RESOLVED,
		(payload) => {
			if (!payload?.tool_id) return;
			setConversationWithPruning((prev) =>
				prev.map((msg) =>
					msg.tool_id === payload.tool_id && msg.approval_state === "pending"
						? { ...msg, approval_state: payload.resolution }
						: msg,
				),
			);
		}
	);

	// Buffer AX grounding audit events — consumed by the next tool_call_result for "computer" tool
	useEventListener<AxGroundingAuditEvent>(
		EVENTS.TOOLS_AX_GROUNDING_AUDIT,
		(payload) => {
			lastAxAudit.current = payload;
		}
	);

	// Listen for streaming start events
	useEventListener<StreamStartEvent>(
		EVENTS.STREAMING_STREAM_START,
		(payload) => {
			console.log(`Stream started: ${payload.message_id}, notice=${payload.notice ?? false}`);
			const { message_id, notice } = payload;

			const streamingMessage: ChatMessage = {
				role: "assistant",
				content: "",
				timestamp: Date.now(),
				isStreaming: true,
				messageId: message_id,
				notice,
			};

			setConversationWithPruning((prev) => [...prev, streamingMessage]);
		}
	);

	// Listen for streaming text chunks
	useEventListener<StreamingTextEvent>(
		EVENTS.STREAMING_TEXT_STREAM,
		(payload) => {
			const { chunk, message_id, tts_content } = payload;

			setConversationWithPruning((prev) =>
				prev.map((msg) => {
					if (msg.messageId === message_id && msg.isStreaming) {
						const existingTtsContent = msg.tts_metadata?.tts_parts || [];
						const newTtsContent = tts_content ? [...existingTtsContent, tts_content] : existingTtsContent;
						const updatedContent = msg.content + chunk;

						// Detect JSX during streaming so MixedContentRenderer kicks in immediately
						// Once detected, stays true for the rest of the stream
						const isJsx = msg.isJsx || hasMixedContent(updatedContent);

						return {
							...msg,
							content: updatedContent,
							isJsx,
							tts_metadata: {
								has_spoken_content: (msg.tts_metadata?.has_spoken_content || false) || !!tts_content,
								tts_parts: newTtsContent,
								total_spoken_text: newTtsContent.join(' ')
							}
						};
					}
					return msg;
				})
			);
		}
	);

	// Listen for streaming end events
	useEventListener<StreamEndEvent>(
		EVENTS.STREAMING_STREAM_END,
		(payload) => {
			console.log(
				`Stream ended: ${payload.message_id}, ${payload.complete_text.length} chars, agent_state=${payload.agent_state ?? "none"}, is_jsx=${payload.is_jsx ?? false}`,
			);
			const { message_id, complete_text, agent_state, is_jsx, notice } = payload;

			setConversationWithPruning((prev) =>
				prev.map((msg) => {
					if (msg.messageId === message_id && msg.isStreaming) {
						return {
							...msg,
							content: complete_text,
							isStreaming: false,
							agent_state,
							// Preserve frontend JSX detection. The backend can upgrade to
						// true but never downgrade (prevents a flash if the payload
						// omits is_jsx).
						isJsx: is_jsx || msg.isJsx || false,
						notice: notice || msg.notice,
						};
					}
					return msg;
				})
			);

			// A stream end closes one message, not the run. A tool-using turn
			// ends a stream before every tool call, and settling here showed the
			// chat idle (input open, no stop button) while the tools ran. Only a
			// reply that carries its final state also ends the run; every run
			// end is announced on `agent-active` below.
			if (agent_state) {
				setIsProcessing(false);
			}
		}
	);

	// Listen for thinking stream start
	useEventListener<{ message_id: string }>(
		EVENTS.STREAMING_THINKING_START,
		(payload) => {
			console.log(`Thinking stream started: ${payload.message_id}`);
			const { message_id } = payload;

			const thinkingMessage: ChatMessage = {
				role: "thinking",
				content: "",
				messageId: message_id,
				isStreaming: true,
				timestamp: Date.now(),
			};

			setConversationWithPruning((prev) => insertBeforeOpenAssistant(prev, thinkingMessage));
		}
	);

	// Listen for thinking stream chunks
	useEventListener<{ chunk: string; message_id: string | null }>(
		EVENTS.STREAMING_THINKING_STREAM,
		(payload) => {
			const { chunk, message_id } = payload;

			setConversationWithPruning((prev) =>
				prev.map((msg) => {
					if (msg.messageId === message_id && msg.isStreaming && msg.role === "thinking") {
						return {
							...msg,
							content: msg.content + chunk,
						};
					}
					return msg;
				})
			);
		}
	);

	// Listen for thinking stream end
	useEventListener<{ message_id: string; complete_text: string }>(
		EVENTS.STREAMING_THINKING_END,
		(payload) => {
			console.log(
				`Thinking stream ended: ${payload.message_id}, ${payload.complete_text.length} chars`,
			);
			const { message_id, complete_text } = payload;

			setConversationWithPruning((prev) => {
				const closed = prev.map((msg) => {
					if (msg.messageId === message_id && msg.isStreaming && msg.role === "thinking") {
						// Never let an empty end-payload erase text the chunks already
						// delivered. The Claude CLI emits a thinking block with no
						// `thinking_delta` at all, so `complete_text` arrives empty and
						// used to overwrite good content — or leave an accordion that
						// opens onto nothing.
						return {
							...msg,
							content: complete_text?.trim() ? complete_text : msg.content,
							isStreaming: false,
						};
					}
					return msg;
				});

				// A reasoning surface that finished with nothing in it is noise: the
				// trigger says "Thought for 3 seconds" and the panel is blank. Drop it
				// rather than render an empty box.
				return closed.filter(
					(msg) => !(msg.role === "thinking" && !msg.isStreaming && !msg.content.trim())
				);
			});
		}
	);

	// Listen for agent error events
	useEventListener<{
		agent_state: string;
		error_message: string;
		original_query: string;
	}>(
		EVENTS.AGENT_ERROR,
		(payload) => {
			// The error message is the diagnostic and is kept; `original_query` is
			// what the user said and is not (LAC-9338).
			console.log(
				`Agent error event received: ${payload.agent_state}: ${payload.error_message}`,
			);
			const { agent_state, error_message } = payload;

			lastAxAudit.current = null; // see lastAxAudit
			setConversationWithPruning(settleOpenStreams);
			setIsProcessing(false);
			addSystemMessage(`Agent ${agent_state.toLowerCase()}: ${error_message}`);
		}
	);

	// Listen for agent continuation requests — inline chat message with action buttons
	useEventListener<{
		request_id: string;
		execution_id: string;
		current_step: number;
		max_steps: number;
		message: string;
	}>(
		EVENTS.CONTINUATION_AGENT_REQUEST,
		(payload) => {
			console.log(
				`Agent continuation request received: ${payload.request_id}, step ${payload.current_step}/${payload.max_steps}`,
			);
			const { request_id, current_step, max_steps } = payload;

			setConversationWithPruning((prev) => [
				...prev,
				{
					role: "system",
					content: `Agent reached step ${current_step}/${max_steps}. Stop or continue?`,
					continuation_request_id: request_id,
					continuation_state: "pending",
					timestamp: Date.now(),
				},
			]);
		}
	);

	// Settle the Stop / Continue row however the question ended.
	//
	// Rust emits this for every outcome: an answer from this window or the
	// other one, Escape while the question was waiting, the timeout, and a
	// press on a question that had already ended. Before that it fired only
	// for an answer, so a row the person never answered kept its two live
	// buttons for the rest of the conversation and a press on them went
	// nowhere. The row itself is the feedback (Stopped, Continued); the
	// system lines this used to append said the same thing a second time.
	useEventListener<{
		request_id: string;
		approved: boolean;
		additional_steps?: number | null;
		reason?: string;
	}>(
		EVENTS.CONTINUATION_AGENT_RESPONSE,
		(payload) => {
			console.log(
				`Agent continuation resolved: ${payload.request_id}, approved=${payload.approved}, reason=${payload.reason ?? "answered"}`,
			);
			const { request_id, approved } = payload;
			if (!request_id) return;
			setConversationWithPruning((prev) =>
				prev.map((msg) =>
					msg.continuation_request_id === request_id &&
					(msg.continuation_state ?? "pending") === "pending"
						? { ...msg, continuation_state: approved ? "continued" : "stopped" }
						: msg,
				),
			);
		}
	);

	// Listen for comprehensive agent-stop-all events
	useEventListener(
		EVENTS.AGENT_STOP_ALL,
		async () => {
			console.log("Agent stop all event received - performing comprehensive UI cleanup");
			lastAxAudit.current = null; // see lastAxAudit
			setConversationWithPruning(settleOpenStreams);
			try {
				await stopTTS((msg, level) =>
					console.log(`[Agent Stop All TTS-${level || "info"}] ${msg}`)
				);
				setIsProcessing(false);
				console.log("Agent stop all: UI cleanup completed successfully");
			} catch (error) {
				console.error("Error during agent stop all cleanup:", error);
			}
		}
	);

	// Listen for dictation state changes (for synchronization/debugging)
	useEventListener<DictationStateChangeEvent>(
		EVENTS.DICTATION_STATE_CHANGED,
		(payload) => {
			console.log(
				`Dictation state changed: ${payload.previous_state} -> ${payload.new_state} (${payload.reason}, ${payload.component})`,
			);
		}
	);

	// The backend announces every accepted query here, whatever its source
	// (typed, voice, bar, rendered component, cloud, scheduled). This is the
	// only place a user message enters the conversation and the only place
	// processing switches on, so every source looks identical to the user.
	useEventListener<{ content: string; timestamp: number; images?: string[] | null }>(
		EVENTS.MESSAGES_USER_MESSAGE_SUBMITTED,
		(payload) => {
			// A length, not the message: this is what the user said, and images
			// arrive base64-encoded (LAC-9338).
			console.log(
				`User message submitted event received: ${payload.content.length} chars, ${payload.images?.length ?? 0} images`,
			);
			const { content, timestamp, images } = payload;

			setConversationWithPruning((prev) => [
				...prev,
				{
					role: "user",
					content,
					timestamp,
					...(images && images.length > 0 ? { images } : {}),
				}
			]);
			setIsProcessing(true);
		}
	);

	// Backend clears agent activity on every failure path that never reaches
	// a stream end or backend response (e.g. a submission rejected before the
	// agent runs), so processing can never get stuck on.
	//
	// Trusting the payload is only safe because `agent-active` means one thing:
	// the run. It used to carry the microphone as well, so a capture teardown
	// arriving mid-run switched the chat surface out of "working" while the
	// agent kept going. The microphone now announces itself on
	// `agent-capture-active`, which this hook deliberately does not listen to.
	//
	// The start counts too. A query sent while a run is going ends that run,
	// and its `false` lands after the new query switched processing on; the
	// new run's `true` is what puts the chat back to working.
	useEventListener<boolean>(EVENTS.AGENT_ACTIVE, (active) => {
		// Every run end is announced here, so this is where a stream the run
		// never closed gets closed (see settleOpenStreams).
		if (!active) setConversationWithPruning(settleOpenStreams);
		setIsProcessing(active);
	});
}

