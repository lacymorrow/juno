//! # Event Constants
//!
//! All event names used throughout the application.
//! These are shared between frontend and backend via Tauri events.

/// Agent and AI events
pub mod agent {
    pub const EVENT: &str = "agent-event";
    pub const PROCESSING_COMPLETE: &str = "agent-processing-complete";
    pub const PROCESSING_ERROR: &str = "agent-processing-error";
    pub const STATE_CHANGED: &str = "agent-state-changed";
    pub const TOOL_CALL: &str = "agent-tool-call";
    pub const THOUGHT_PROCESS: &str = "agent-thought-process";
    pub const STOPPING: &str = "agent-stopping";
    pub const STATUS_UPDATE: &str = "agent-status-update";
    pub const STOP_ALL: &str = "agent-stop-all";

    // Agent state events
    /// The agent is executing, or has stopped executing. Payload is a bool.
    ///
    /// This says nothing about the microphone. A typed run announces itself
    /// here with no capture at all, and a run started by voice keeps this true
    /// for as long as it works, which can be minutes after the microphone
    /// closed. Emitted only by the execution lifecycle, so a listener that
    /// wants "is the agent working" can trust the payload.
    pub const ACTIVE: &str = "agent-active";
    /// The microphone is open for an agent query, or it has closed.
    /// Payload is a bool.
    ///
    /// Capture is the short phase before a run, and it is over before
    /// execution begins. It used to be announced as `agent-active` too, so
    /// every listener had to guess which of the two phases an event carried
    /// and a capture teardown arriving mid-run read as "the agent stopped".
    /// Anything that wants to reason about the microphone listens here
    /// instead.
    pub const CAPTURE_ACTIVE: &str = "agent-capture-active";
    pub const ERROR: &str = "agent-error";
    pub const TRANSCRIPTION_START: &str = "agent-transcription-start";
    pub const TRANSCRIPTION_STOP: &str = "agent-transcription-stop";
    pub const CANCEL: &str = "agent-cancel";
    pub const COMMITTED: &str = "agent-committed";
    pub const FORCE_STOP: &str = "agent-force-stop";
    pub const FORCE_CLEANUP: &str = "agent-force-cleanup";
    /// Normalized agent submission event for any source (voice or UI)
    pub const QUERY_READY: &str = "agent-query-ready";
}

/// Parallel agent-session lifecycle events (LAC-1432).
///
/// The frontend session-switcher and status bar listen to these events
/// so the UI stays in sync with the backend `AgentSessionRegistry`
/// without polling. Every registry mutation that changes visible state
/// (create / focus / status / current action / remove) fires
/// `AGENT_SESSIONS_UPDATED` with the full snapshot; `AGENT_SESSION_FOCUSED`
/// fires additionally when the focused session changes so cursor
/// overlays can key off the focus change without diffing the list.
pub mod agent_sessions {
    /// Full snapshot of all live sessions. Payload is a list of
    /// AgentSessionInfo values. Also serves as the action-update channel:
    /// it fires whenever a session's current action or status changes.
    /// NOTE: no curly braces in doc comments here — generate-ts-constants.js
    /// silently drops constants that follow one.
    pub const UPDATED: &str = "agent-sessions-updated";
    /// Focus changed. Payload has a nullable `session_id` string field.
    pub const FOCUSED: &str = "agent-session-focused";
    /// A new session started. Payload: AgentSessionInfo snapshot.
    pub const STARTED: &str = "agent-session-started";
    /// A session finished successfully. Payload: AgentSessionInfo snapshot.
    pub const COMPLETED: &str = "agent-session-completed";
    /// A session was cancelled by the user. Payload: AgentSessionInfo snapshot.
    pub const CANCELLED: &str = "agent-session-cancelled";
    /// A session failed with an error. Payload: AgentSessionInfo snapshot.
    pub const FAILED: &str = "agent-session-failed";
    /// A session is blocked waiting on user input. Payload: AgentSessionInfo
    /// snapshot. Fired while a risky tool batch is pending user approval.
    pub const NEEDS_INPUT: &str = "agent-session-needs-input";
}

/// Suggested-reply chips under a locally served reply
pub mod chips {
    /// Payload: `{ chips: [{ id, label }] }`. An empty list clears the row.
    pub const REPLY_CHIPS: &str = "reply-chips";
}

/// Streaming events
pub mod streaming {
    pub const TEXT_STREAM: &str = "agent-text-stream";
    pub const STREAM_START: &str = "agent-stream-start";
    pub const STREAM_END: &str = "agent-stream-end";
    // Thinking streaming events
    pub const THINKING_START: &str = "agent-thinking-start";
    pub const THINKING_STREAM: &str = "agent-thinking-stream";
    pub const THINKING_END: &str = "agent-thinking-end";

    /// A tool the model is about to run, announced from the provider's partial
    /// message stream while its arguments are still arriving — so the UI can
    /// say "Clicking 640, 60" before the pointer moves rather than after.
    /// Payload has `message_id`, `tool_use_id`, `tool_name` and `description`.
    /// Re-sent as the arguments sharpen, so treat it as a replace, not append.
    pub const TOOL_PENDING: &str = "agent-tool-pending";
    /// The pending tool is over — its result arrived, or the stream ended
    /// without one. Clear the indicator so no spinner is left hanging.
    /// Payload has `message_id`, `tool_use_id` and `tool_name`.
    pub const TOOL_PENDING_CLEARED: &str = "agent-tool-pending-cleared";
}

/// Dictation and voice events
pub mod dictation {
    pub const STARTED: &str = "app-dictation-started";
    pub const FINISHED: &str = "app-dictation-finished";
    pub const PARTIAL_RESULT: &str = "app-dictation-partial-result";
    pub const ERROR: &str = "app-dictation-error";

    // Dictation state events
    pub const ACTIVE: &str = "dictation-active";
    pub const CANCELLED: &str = "dictation-cancelled";
    pub const TRANSCRIPTION_START: &str = "dictation-transcription-start";
    pub const TRANSCRIPTION_STOP: &str = "dictation-transcription-stop";
    pub const STOP: &str = "dictation-stop";
    pub const TRANSCRIPTION_CANCEL: &str = "dictation-cancel";
    pub const TRANSCRIPTION_FORCE_STOP: &str = "dictation-transcription-force-stop";
}

/// Voice transcription events (from plugin)
pub mod voice_transcription {
    pub const FINAL_RESULT: &str = "voice-transcription:final-result";
    pub const DICTATION_STOPPED: &str = "voice-transcription:dictation-stopped";
    pub const ERROR: &str = "voice-transcription:error";
    // Plugin-specific events
    pub const DICTATION_STARTED: &str = "voice-transcription:dictation-started";
    pub const PARTIAL_RESULT: &str = "voice-transcription:partial-result";
    // Real-time audio level during active recording (0.0–1.0, emitted every ~70ms)
    pub const AUDIO_LEVEL: &str = "voice-transcription:audio-level";
}

/// Microphone capture failures, and the fallbacks that avoided one.
///
/// Emitted by the voice-transcription plugin, which keeps its own copy of
/// these names; the test at the bottom of this file asserts they agree.
pub mod voice_capture {
    /// The microphone never opened. Payload fields: code, message, device
    /// (may be null), listening (always false). Juno switches always-listening
    /// off on this and shows the message, rather than leaving a switch on over
    /// a thread that is gone.
    pub const FAILED: &str = "voice-capture:failed";
    /// The chosen microphone was not connected, so another one stood in.
    /// Payload fields: requested, used.
    pub const DEVICE_SUBSTITUTED: &str = "voice-capture:device-substituted";
}

/// The Mac's audio hardware, as it is now.
pub mod audio_devices {
    /// A device was plugged in or unplugged, or macOS picked a different
    /// default. The payload is the whole answer `list_audio_devices` gives,
    /// already re-read, so a window showing the pickers draws it rather than
    /// asking again. Emitted whatever the microphone permission is: listing
    /// devices never opens one.
    pub const CHANGED: &str = "audio-devices:changed";
}

/// Hearing Juno's voice before you choose it.
///
/// The sample is reported rather than awaited. Choosing a voice answers
/// immediately with the list Rust decided on; the sound that follows says what
/// it is doing on this event, so no surface has to guess and no surface has to
/// draw an optimistic selection it might have to take back.
pub mod juno_voice {
    /// How the sample is getting on. Payload fields: voice (the row this is
    /// about), engine, state (one of the four below) and message, which is
    /// set only on `failed` and is always a sentence.
    pub const AUDITION: &str = "juno-voice:audition";
    /// Emitted before anything slow starts. The Mac's own voice is speaking
    /// within a tenth of a second, but a local engine loads a model on its
    /// first sample, and several silent seconds with nothing on screen is the
    /// thing that reads as broken.
    pub const PREPARING: &str = "preparing";
    /// Sound is coming out now.
    pub const SPEAKING: &str = "speaking";
    pub const DONE: &str = "done";
    /// The engine could not speak it, and `message` says why.
    pub const FAILED: &str = "failed";
    /// A local engine finished loading in the background, or gave up.
    /// Payload: the engine id. Its voices are on disk now (or the list can say
    /// why not), so the pane reads them again.
    pub const ENGINE_READY: &str = "juno-voice:engine-ready";
}

/// Timer events
pub mod timer {
    pub const EXPIRED: &str = "timer-expired";
    pub const QUEUED: &str = "timer-queued";
    pub const PROCESSED: &str = "timer-processed";
    pub const STATUS_UPDATE: &str = "timer-status-update";
}

/// UI and window events
pub mod ui {
    pub const BAR_STATE_CHANGED: &str = "bar-state-changed";
    pub const REQUEST_AUDIO_PLAYBACK_TEST: &str = "request-audio-playback-test";
    pub const KEY_PRESS_VISUALIZATION: &str = "key-press-visualization";
    pub const CLICK_VISUALIZATION: &str = "click-visualization";
    pub const UI_CURSOR_HIGHLIGHT_START: &str = "ui-cursor-highlight-start";
    pub const UI_CURSOR_HIGHLIGHT_MOVE: &str = "ui-cursor-highlight-move";
    pub const UI_CURSOR_HIGHLIGHT_STOP: &str = "ui-cursor-highlight-stop";
    /// Emitted when the agent uses [POINT:x,y:label:screenN] to guide attention.
    /// Payload fields: x, y (f64), label (Option<String>), screen (Option<u32>)
    pub const CURSOR_POINT: &str = "ui-cursor-point";

    // Multi-agent cursor events (Phase 4)
    /// Payload: { agent_id, x, y, state, color }
    pub const AGENT_CURSOR_UPDATE: &str = "agent-cursor-update";
    /// Payload: { agent_id }
    pub const AGENT_CURSOR_REMOVE: &str = "agent-cursor-remove";
    /// The shape of the system cursor, sent only when it changes, so the
    /// overlay can draw a glow in the cursor's own outline.
    /// Payload: { image, hotspot_x, hotspot_y, width, height }
    pub const AGENT_CURSOR_SHAPE: &str = "agent-cursor-shape";

    // Element management events
    pub const ELEMENT_CREATED: &str = "ui-element-created";
    pub const ELEMENT_UPDATED: &str = "ui-element-updated";
    pub const ELEMENT_DELETED: &str = "ui-element-deleted";
}

/// Menu and navigation events
pub mod menu {
    pub const SETTINGS_REQUESTED: &str = "settings-requested";
    pub const DEVTOOLS_REQUESTED: &str = "devtools-requested";
    pub const FEEDBACK_REQUESTED: &str = "feedback-requested";
    pub const HELP_REQUESTED: &str = "help-requested";
    pub const NEW_CHAT_REQUESTED: &str = "new-chat-requested";
    pub const TOGGLE_FLOATING_BAR_REQUESTED: &str = "toggle-floating-bar-requested";
    pub const CENTER_FLOATING_BAR_REQUESTED: &str = "center-floating-bar-requested";
    pub const TOGGLE_DEV_PANEL_REQUESTED: &str = "toggle-dev-panel-requested";
    pub const ABOUT_REQUESTED: &str = "about-requested";

    // View menu events
    pub const VIEW_CHAT: &str = "menu-view-chat";
    pub const VIEW_DEVTOOLS: &str = "menu-view-devtools";

    // Chat menu events
    pub const CLEAR_CHAT: &str = "menu-clear-chat";
    pub const OPEN_SETTINGS: &str = "menu-open-settings";

    // Reload events
    pub const RELOAD_APP: &str = "menu-reload-app";
    pub const FORCE_RELOAD: &str = "menu-force-reload";

    // Zoom events
    pub const ZOOM_IN: &str = "menu-zoom-in";
    pub const ZOOM_OUT: &str = "menu-zoom-out";
    pub const RESET_ZOOM: &str = "menu-reset-zoom";

    // Edit menu events
    pub const EDIT_UNDO: &str = "menu-edit-undo";
    pub const EDIT_REDO: &str = "menu-edit-redo";
    pub const EDIT_CUT: &str = "menu-edit-cut";
    pub const EDIT_COPY: &str = "menu-edit-copy";
    pub const EDIT_PASTE: &str = "menu-edit-paste";
    pub const EDIT_SELECT_ALL: &str = "menu-edit-select-all";
}

/// Text-to-speech events
pub mod tts {
    pub const STOP_REQUESTED: &str = "tts-stop-requested";
    /// Juno's voice became audible: the first loud frame of an utterance, not
    /// the start of synthesis. Payload fields: session (number).
    pub const SPEECH_STARTED: &str = "tts-speech-started";
    /// How loud Juno's voice is now, about 60 times a second while it plays.
    /// Payload fields: session (number), level (0 to 1, smoothed). Silence
    /// is sent once, not repeated.
    pub const SPEECH_LEVEL: &str = "tts-speech-level";
    /// The utterance stopped: finished, failed or stopped by Escape. Sent
    /// only for a session that started. Payload fields: session (number).
    pub const SPEECH_ENDED: &str = "tts-speech-ended";
}

/// The voice trigger: the one signal pair the bar renders.
/// NOTE: no curly braces in doc comments inside these modules. The TS constant
/// generator matches a module body with a negated-brace class, so a brace in a
/// comment cuts the module short and silently drops the constants after it.
pub mod voice_trigger {
    /// The wake-phrase engine is armed, or is not. Payload fields: listening
    /// (bool), phrases (array of string). Emitted every time the voice triggers
    /// are applied, which is on save and at startup, and again if the speech
    /// engine finishes loading late. It reports what actually happened, so a
    /// failed start reports listening false rather than lying to the bar.
    pub const LISTENING: &str = "voice-trigger-listening";
    /// The speech engine finished loading in the background. Emitted by the
    /// voice-transcription plugin, not by Juno. No payload worth reading here.
    pub const ENGINE_READY: &str = "voice-engine-ready";
}

/// Speech-to-text model downloads and switches. Payload fields are the same
/// for every engine.
pub mod stt_models {
    /// Fields: model_id, bytes_downloaded, total_bytes, percent (0-100),
    /// activate_when_done. One aggregate stream per download, even for a
    /// multi-file model.
    pub const DOWNLOAD_PROGRESS: &str = "stt-model-download-progress";
    /// Fields: model_id, activated (bool: the engine switched to it).
    pub const DOWNLOAD_COMPLETE: &str = "stt-model-download-complete";
    /// Fields: model_id, error (string), cancelled (bool).
    pub const DOWNLOAD_ERROR: &str = "stt-model-download-error";
    /// The active model changed. Fields: model_id, automatic (bool: it was a
    /// download finishing, not a tap on Use).
    pub const CHANGED: &str = "stt-model-changed";
}

/// Whether model weights can be fetched from Hugging Face on this network.
/// One answer for every download Juno makes.
pub mod model_host {
    /// The answer changed. Payload: one of "unknown", "reachable", "offline",
    /// "blocked".
    pub const CHANGED: &str = "model-host-changed";
}

/// Always listening events
pub mod always_listening {
    pub const MODE_CHANGED: &str = "always-listening-mode-changed";
    /// A wake phrase was just heard. Payload fields: phrase (the matched
    /// phrase, lowercase), target ("agent" or "dictation").
    pub const WAKE_WORD_DETECTED: &str = "always-listening:wake-word-detected";
    pub const TOGGLE_DICTATION_REQUEST: &str = "toggle-dictation-request";
    pub const STARTED: &str = "always-listening:started";
    pub const STOPPED: &str = "always-listening:stopped";
    pub const ACTIVATED: &str = "always-listening:activated";
    pub const DEACTIVATED: &str = "always-listening:deactivated";
    pub const STOP_REQUESTED: &str = "always-listening:stop-requested";
    pub const TRANSCRIPTION: &str = "always-listening:transcription";
    pub const COMMAND_PROCESSED: &str = "always-listening:command-processed";
    pub const EVENT: &str = "always-listening-event";
    pub const STOPPED_BY_COMMAND: &str = "always-listening:stopped-by-command";
    pub const RETURN_TO_WAKE_WORD: &str = "always-listening:return-to-wake-word";
}

/// Permission events
/// Background operation: when Juno must drive the physical mouse or keyboard,
/// it asks first, says while it is happening, and offers to stop asking.
/// NOTE: no curly braces in doc comments inside these modules. The TS constant
/// generator matches a module body with `[^}]+`, so a brace in a comment cuts
/// the module short and silently drops the constants after it.
pub mod input_control {
    /// Juno needs the physical cursor for a step it cannot do in the
    /// background. Payload fields: request_id, tool, reason, target_app.
    pub const REQUEST: &str = "input-control-request";
    /// Juno is, or is no longer, driving the physical cursor.
    /// Payload fields: active, tool, target_app.
    pub const STATE: &str = "input-control-state";
    /// After a granted takeover finishes, offer to stop asking every time.
    /// No payload.
    pub const OFFER: &str = "input-control-offer";
}

/// The user tried to open Juno while it was already running (menu-bar mode).
/// Payload field: count.
pub mod app_lifecycle {
    pub const REOPEN_ATTEMPT: &str = "app-reopen-attempt";
}

pub mod permissions {
    pub const CHANGED: &str = "permissions-changed";
    pub const GUIDANCE_NEEDED: &str = "permission-guidance-needed";
    /// Emitted when a specific permission flips from denied → granted during polling
    pub const GRANTED: &str = "permission-granted";
    /// Emitted the moment Juno actually reaches for a permission it does not
    /// have, so the ask arrives with a reason attached instead of during setup
    pub const NEEDED: &str = "permission-needed";
    /// Streamed progress of the post-Accessibility auto-grant run (auto_grant_permissions)
    pub const AUTO_GRANT_PROGRESS: &str = "permissions-auto-grant-progress";
}

/// Development tool events
pub mod dev {
    pub const TOOL_NOTIFICATION: &str = "dev-tool-notification";
}

/// User message events
pub mod messages {
    pub const USER_MESSAGE_SUBMITTED: &str = "user-message-submitted";
    /// A past conversation was reloaded; payload carries a `messages` array of
    /// ChatMessage for the frontend to drop straight into the chat.
    pub const CONVERSATION_LOADED: &str = "conversation-loaded";
    /// A message box should show a different draft: another conversation is
    /// on screen, or another window typed. Payload: `drafts::Draft`.
    pub const DRAFT_CHANGED: &str = "draft-changed";
    /// The queue of messages sent while Juno works changed. Payload:
    /// `message_queue::Snapshot` (`revision`, `items`, `returnedTo`).
    pub const QUEUE_CHANGED: &str = "message-queue-changed";
}

/// Cloud and connection events
pub mod cloud {
    pub const WEBSOCKET_CONNECT: &str = "websocket-connect";
    pub const WEBSOCKET_SEND: &str = "websocket-send";
    pub const WEBSOCKET_DISCONNECT: &str = "websocket-disconnect";
    pub const CONNECTOR_STATE: &str = "cloud-connector-state";
    pub const CONNECTION_STATE: &str = "cloud-connection-state";
    pub const COMMAND_RECEIVED: &str = "cloud-command-received";
}

/// System and application events
pub mod system {
    pub const ERROR_OCCURRED: &str = "error-occurred";
    pub const STATUS_UPDATE: &str = "system-status-update";
    pub const MCP_STATE_UPDATED: &str = "mcp_state_updated";
    pub const MOUSE_ENTERED_WINDOW: &str = "mouse-entered-window";
    pub const MOUSE_LEFT_WINDOW: &str = "mouse-left-window";
    pub const MOUSE_MOVED_WINDOW: &str = "mouse-moved-window";
    /// The left button went down somewhere other than what the bar is
    /// drawing: another app, the desktop, another Juno window. Sent to the
    /// bar only, so a composer nobody is using can get out of the way even
    /// when no focus change reaches the page.
    pub const MOUSE_PRESSED_OUTSIDE: &str = "mouse-pressed-outside";
    pub const BACKEND_RESPONSE: &str = "backend-response";
    pub const PROVIDER_SETTINGS_CHANGED: &str = "provider_settings_changed";
    /// Network or provider health changed. Payload: `connectivity::Snapshot`
    /// (`status`, `label`, `provider`).
    pub const CONNECTIVITY_CHANGED: &str = "connectivity-changed";
    /// What is still loading after launch changed. Payload:
    /// `readiness::Snapshot` (`loading`, `pending`).
    pub const STARTUP_READINESS_CHANGED: &str = "startup-readiness-changed";

    // Application lifecycle events
    pub const APP_READY: &str = "app-ready";
    pub const APP_FOCUS: &str = "app-focus";
    pub const APP_BLUR: &str = "app-blur";

    // Window events
    pub const WINDOW_MINIMIZE: &str = "window-minimize";
    pub const WINDOW_MAXIMIZE: &str = "window-maximize";
    pub const WINDOW_CLOSE: &str = "window-close";

    /// Emitted by Tauri itself when a window is destroyed.
    pub const TAURI_DESTROYED: &str = "tauri://destroyed";
}

/// Onboarding events
pub mod onboarding {
    pub const COMPLETE: &str = "onboarding-complete";
    pub const SKIPPED: &str = "onboarding-skipped";
    pub const STATE_CHANGED: &str = "onboarding-state-changed";
}

/// Notification events
pub mod notifications {
    pub const TOAST: &str = "toast-notification";
}

/// Bar and UI state events
pub mod bar {
    pub const STATE_UPDATE: &str = "bar-state-update";
    pub const COMPLETE_TRANSITION: &str = "floating-bar-complete-transition";
    pub const CLEAR_ERROR: &str = "floating-bar-clear-error";
    pub const CONFIG_CHANGED: &str = "floating-bar-config-changed";
    /// Debug mode was toggled in settings. Payload: the new bool. The bar
    /// window outlines itself while it is on, to make resizes visible.
    pub const DEBUG_MODE_CHANGED: &str = "bar-debug-mode-changed";
    /// The hidden gravity wells switch changed. Payload: the new bool. The bar
    /// reads it on its next drop, so no restart is needed.
    pub const GRAVITY_WELLS_CHANGED: &str = "bar-gravity-wells-changed";
    /// Reopen the chat pane if a conversation is retained, or close it if it is
    /// already open (tray "Show/Hide Chat"). Frontend flips its dismissed state.
    pub const TOGGLE_PANE: &str = "bar-toggle-pane";
    /// The bar has just come onto the screen on Juno's own account: at launch
    /// or when setup ends (`intro::show_bar_plainly`, the end of every reveal).
    /// For a moment after, an Escape is taken as aimed at her, so it puts her
    /// away even though the bar was never focused.
    pub const PRESENTED: &str = "bar-presented";
    /// Close the chat pane. Emitted by the global Escape monitor when nothing is
    /// running, so Escape dismisses the pane even when the bar is not focused.
    pub const DISMISS_PANE: &str = "bar-dismiss-pane";
    /// Climb the visibility ladder. Payload: `{ to }`, one of
    /// `ui::ladder_steps`. Sent by the Dock and tray icons, and by Escape in
    /// the big chat, which steps down to the floating chat.
    pub const LADDER: &str = "bar-ladder";
    /// The cursor moved to a different display; payload carries the cursor's
    /// `x`/`y` in global points so the bar re-homes to the same drag-well slot there.
    pub const CURSOR_DISPLAY_CHANGED: &str = "bar-cursor-display-changed";
    /// The set of displays changed (one plugged in, unplugged, rearranged, or
    /// its resolution changed) and has held still since. Payload: the cursor's
    /// `x`/`y` in global points and `follow`, whether the bar follows the
    /// cursor between displays. The bar puts itself back in its well on a
    /// display that exists.
    pub const DISPLAYS_CHANGED: &str = "bar-displays-changed";
    /// The full-size chat window is now on screen. The bar shows the same
    /// conversation, so it collapses to the idle pill and stays out of the way.
    pub const MAIN_WINDOW_OPENED: &str = "bar-main-window-opened";
    /// The full-size chat window went away. The bar takes the conversation back.
    pub const MAIN_WINDOW_CLOSED: &str = "bar-main-window-closed";
    /// Claude started a turn on its own in a conversation that is not on
    /// screen. Payload has a nullable `conversation_id` string field; while
    /// it is set, clicking the bar opens that conversation. Null once it has
    /// been opened.
    pub const CONVERSATION_ELSEWHERE: &str = "bar-conversation-elsewhere";
}

/// Snap-well overlay. Window to window: the bar emits these while it is being
/// dragged and the overlay window draws the wells. The backend never sends them.
pub mod snap_wells {
    /// Payload: the logical frame the overlay should draw the wells in.
    pub const SHOW: &str = "snap-wells-show";
    /// No payload.
    pub const HIDE: &str = "snap-wells-hide";
    /// An overlay window has mounted and is listening. The bar answers with the
    /// current show payload when a drag is in flight. No payload.
    pub const READY: &str = "snap-wells-overlay-ready";
}

/// Trigger binding events
pub mod triggers {
    /// A bare modifier key was pressed while setup was listening for one, so
    /// the person can choose it by pressing it rather than being told whether
    /// their keyboard has it. Payload carries the key name.
    pub const KEY_CAPTURED: &str = "trigger-key-captured";
    /// The backend changed the trigger list on its own, because a keyboard
    /// with or without a globe key came or went. Screens showing the list
    /// read it again. No payload.
    pub const CHANGED: &str = "triggers-changed";
}

/// Connected-app integration events (LAC-4210)
pub mod integrations {
    /// A request needed an app that is not connected. The reply card in the
    /// conversation renders one button from this. Payload fields:
    /// toolkit_slug, app_name. No curly braces in this comment on purpose,
    /// see COMPUTER_USE_PREVIEW below.
    pub const CONNECT_REQUIRED: &str = "integration-connect-required";
    /// The set of connected apps changed: one connected, one disconnected, or
    /// the integration was turned off. Settings re-reads the list. No payload.
    pub const CONNECTIONS_CHANGED: &str = "integration-connections-changed";
}

/// Tool and command execution events
pub mod tools {
    pub const USAGE: &str = "tool-usage";
    pub const APPROVAL_REQUEST: &str = "tool-approval-request";
    /// An approval question is over, however it ended.
    ///
    /// Payload fields: tool_id, resolution ("approved" or "denied"), reason.
    /// Without this the backend denied a timed-out tool and told the frontend
    /// nothing, so the row kept its Allow and Don't allow buttons and pressing
    /// either did nothing. A person pressing Allow is the one case the frontend
    /// already knows about, and this still fires for it, because the handler is
    /// idempotent and a control that only reports some of its outcomes is how
    /// the last one rotted.
    pub const APPROVAL_RESOLVED: &str = "tool-approval-resolved";
    pub const COMMAND_EXECUTION_START: &str = "command-execution-start";
    pub const COMMAND_EXECUTION_END: &str = "command-execution-end";
    /// Emitted for every computer use action with target app, sensitivity, and timing.
    /// Frontend can collect these to display a reviewable action audit trail.
    pub const COMPUTER_USE_AUDIT: &str = "computer-use-audit";
    /// Emitted BEFORE a coordinate-based computer use action executes.
    /// Payload fields: action, coordinate (screen_x, screen_y), timestamp.
    /// Frontend overlay uses this to show a targeting highlight at the click position.
    /// NOTE: Do not use curly braces anywhere in this doc comment — the TS
    /// constants codegen regex in scripts/generate-ts-constants.js stops at the
    /// first closing curly and would drop every constant after it in this module.
    pub const COMPUTER_USE_PREVIEW: &str = "computer-use-preview";
    /// Emitted when AX (accessibility) grounding is attempted on a click action.
    /// Includes element role/label and whether AXPress was used vs coordinate fallback.
    pub const AX_GROUNDING_AUDIT: &str = "ax-grounding-audit";
}

/// Continuation events
pub mod continuation {
    pub const AGENT_REQUEST: &str = "agent-continuation-request";
    pub const AGENT_RESPONSE: &str = "agent-continuation-response";
}

/// Dictation state events
pub mod dictation_state {
    pub const CHANGED: &str = "dictation-state-changed";
    pub const FORCE_RESET: &str = "dictation-state-force-reset";
    pub const INPUT_CHANGED: &str = "dictation-input-state-changed";
}

/// Shortcut events
pub mod shortcuts {
    pub const AGENT_MODE: &str = "shortcut-agent-mode";
    pub const DICTATION_INPUT: &str = "shortcut-dictation-input";
    pub const ESCAPE_KEY: &str = "shortcut-escape-key";
}

/// Scheduled automation events (user-facing cron schedules)
pub mod scheduler {
    /// Emitted whenever the automation list changes (create/update/delete/run)
    pub const AUTOMATIONS_CHANGED: &str = "scheduled-automations-changed";
    /// Emitted when a scheduled automation fires, with id/name/query/success payload
    pub const AUTOMATION_FIRED: &str = "scheduled-automation-fired";
}

/// What Juno remembers about the person (`persistent_memory.rs`)
pub mod memory {
    /// Emitted whenever a remembered line is added, changed or deleted
    pub const CHANGED: &str = "persistent-memory-changed";
}

/// Plugin events (namespaced with plugin:)
pub mod plugin {
    pub const VOICE_TRANSCRIPTION_DICTATION_STARTED: &str =
        "plugin:voice-transcription:dictation-started";
    pub const VOICE_TRANSCRIPTION_DICTATION_STOPPED: &str =
        "plugin:voice-transcription:dictation-stopped";
    pub const ALWAYS_LISTENING_STARTED: &str = "plugin:always-listening:started";
    pub const ALWAYS_LISTENING_STOPPED: &str = "plugin:always-listening:stopped";
}

/// Auto-update events. One event carries the whole `UpdateStatus`, so the UI
/// never has to combine flags to work out what to show.
pub mod updates {
    /// The update flow moved. Payload is `crate::updater::UpdateStatus`.
    pub const STATUS: &str = "update-status";
}

#[cfg(test)]
mod tests {
    use tauri_plugin_voice_transcription::constants as plugin;

    /// The voice plugin is its own crate and cannot import these constants,
    /// so it keeps a copy. The app listens by these names and the plugin
    /// emits by its copy: a rename on one side only is a listener that never
    /// fires. This pins every name both sides use.
    #[test]
    fn plugin_event_names_match_the_app() {
        use super::{always_listening as al, voice_transcription as vt};
        let pairs = [
            (plugin::always_listening::STARTED, al::STARTED),
            (plugin::always_listening::ACTIVATED, al::ACTIVATED),
            (plugin::always_listening::DEACTIVATED, al::DEACTIVATED),
            (plugin::always_listening::STOP_REQUESTED, al::STOP_REQUESTED),
            (plugin::always_listening::TRANSCRIPTION, al::TRANSCRIPTION),
            (
                plugin::always_listening::COMMAND_PROCESSED,
                al::COMMAND_PROCESSED,
            ),
            (plugin::always_listening::EVENT, al::EVENT),
            (plugin::engine::READY, super::voice_trigger::ENGINE_READY),
            (plugin::voice_transcription::FINAL_RESULT, vt::FINAL_RESULT),
            (
                plugin::voice_transcription::DICTATION_STOPPED,
                vt::DICTATION_STOPPED,
            ),
            (plugin::voice_transcription::ERROR, vt::ERROR),
            (
                plugin::voice_transcription::DICTATION_STARTED,
                vt::DICTATION_STARTED,
            ),
            (
                plugin::voice_transcription::PARTIAL_RESULT,
                vt::PARTIAL_RESULT,
            ),
            (plugin::voice_transcription::AUDIO_LEVEL, vt::AUDIO_LEVEL),
            (plugin::voice_capture::FAILED, super::voice_capture::FAILED),
            (
                plugin::voice_capture::DEVICE_SUBSTITUTED,
                super::voice_capture::DEVICE_SUBSTITUTED,
            ),
            (
                plugin::plugin::VOICE_TRANSCRIPTION_DICTATION_STARTED,
                super::plugin::VOICE_TRANSCRIPTION_DICTATION_STARTED,
            ),
            (
                plugin::plugin::VOICE_TRANSCRIPTION_DICTATION_STOPPED,
                super::plugin::VOICE_TRANSCRIPTION_DICTATION_STOPPED,
            ),
            (
                plugin::plugin::ALWAYS_LISTENING_STARTED,
                super::plugin::ALWAYS_LISTENING_STARTED,
            ),
            (
                plugin::plugin::ALWAYS_LISTENING_STOPPED,
                super::plugin::ALWAYS_LISTENING_STOPPED,
            ),
        ];
        for (in_plugin, in_app) in pairs {
            assert_eq!(in_plugin, in_app);
        }
    }

    /// Every event name in src-tauri/src goes through a constant, so a rename
    /// cannot leave a stale copy behind. Fails on an emit or listen call whose
    /// event name is a string literal, including when rustfmt moved the
    /// literal to the next line.
    #[test]
    fn no_raw_event_names_in_src() {
        const CALLS: [&str; 6] = [
            ".emit(",
            ".emit_to(",
            ".listen(",
            ".listen_any(",
            ".once(",
            ".once_any(",
        ];
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders = Vec::new();
        for entry in walkdir::WalkDir::new(&src).into_iter().flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(path) else {
                continue;
            };
            let lines: Vec<&str> = text.lines().collect();
            for (i, line) in lines.iter().enumerate() {
                let code = line.trim_start();
                if code.starts_with("//") {
                    continue;
                }
                for call in CALLS {
                    let Some(at) = code.find(call) else {
                        continue;
                    };
                    // The call spelled inside a string (like the list above).
                    if code[..at].ends_with('"') {
                        continue;
                    }
                    let rest = code[at + call.len()..].trim_start();
                    // emit_to's first argument is the target window, not the event.
                    let rest = if call == ".emit_to(" {
                        rest.split_once(',').map_or("", |(_, r)| r.trim_start())
                    } else {
                        rest
                    };
                    // A literal on the next line is the event name, except for
                    // emit_to, where it would be the window label.
                    let next = lines.get(i + 1).map_or("", |l| l.trim_start());
                    let wrapped = call != ".emit_to(" && rest.is_empty() && next.starts_with('"');
                    if rest.starts_with('"') || wrapped {
                        offenders.push(format!("{}:{}", path.display(), i + 1));
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "raw event names, use constants::events: {offenders:#?}"
        );
    }
}
