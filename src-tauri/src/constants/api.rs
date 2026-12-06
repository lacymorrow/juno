//! # API Constants
//!
//! API endpoints, headers, and content types.

// Core API endpoints
pub mod endpoints {
    pub const ANTHROPIC_API_URL: &str = "https://api.anthropic.com/v1/messages";
    /// Reached with a HEAD request to tell "offline" from "API down".
    pub const ANTHROPIC_API_ORIGIN: &str = "https://api.anthropic.com";
    pub const OPENAI_API_URL: &str = "https://api.openai.com/v1/chat/completions";
    pub const GEMINI_API_BASE: &str = "https://generativelanguage.googleapis.com/v1beta/models";

    // Cloud services
    pub const CLOUD_SERVER_URL: &str = "wss://juno-cloud-backend.fly.dev/ws";
    pub const CLOUD_API_URL: &str = "https://juno-cloud-backend.fly.dev/api";
    pub const CLOUD_HEALTH_URL: &str = "https://juno-cloud-backend.fly.dev/health";
    pub const CLOUD_METRICS_URL: &str = "https://juno-cloud-backend.fly.dev/metrics";

    // The project on GitHub: source, releases and the update feeds
    pub const GITHUB_URL: &str = "https://github.com/lacymorrow/juno";
    /// Juno's public site, opened by Help > Visit Website.
    pub const WEBSITE_URL: &str = "https://junebug.ai";
    /// The documentation, opened by Help > Juno Help.
    pub const DOCS_URL: &str = "https://junebug.ai/docs";
    /// Update manifest for the stable channel. Must match the endpoint in
    /// tauri.conf.json (a test checks).
    pub const UPDATE_FEED_STABLE: &str =
        "https://github.com/lacymorrow/juno/releases/latest/download/latest.json";
    /// Update manifest for the prerelease channel: a fixed tag every build
    /// overwrites, because releases/latest cannot see prereleases.
    pub const UPDATE_FEED_PRERELEASE: &str =
        "https://github.com/lacymorrow/juno/releases/download/canary/latest.json";

    // Local development. Ports live in constants::ports; join them onto this.
    pub const LOCALHOST_BASE: &str = "http://localhost";

    // Third-party services
    pub const ELEVENLABS_TTS_BASE: &str = "https://api.elevenlabs.io/v1/text-to-speech";
    pub const REPLICATE_API_BASE: &str = "https://api.replicate.com";
}

// Anthropic Computer Use API Type Definitions (Official Specification)
pub mod computer_use_api_types {
    /// Computer Use API Version 2025-01-24
    pub const COMPUTER_20250124: &str = "computer_20250124";

    /// Computer Use API Version 2025-11-24 (Opus 4.5+)
    pub const COMPUTER_20251124: &str = "computer_20251124";

    /// The computer-use *toolset*, GA on the Claude API since 2026-08-01.
    ///
    /// Unlike the entries above this is not a single `computer` tool with an
    /// `action` argument: it expands server-side into 17 member tools, and the
    /// request entry carries **no `name` field** — `{"type": "computer_toolset_20260801"}`
    /// and nothing else (plus optional `configs`). It also takes no
    /// `display_width_px`/`display_height_px`, so the client owns screenshot
    /// sizing and coordinate scaling.
    ///
    /// <https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool>
    pub const COMPUTER_TOOLSET_20260801: &str = "computer_toolset_20260801";

    /// The `toolset_name` every member tool of [`COMPUTER_TOOLSET_20260801`]
    /// carries, on the `tool_use` blocks Claude sends and on the `tool_result`
    /// blocks Juno sends back. Dispatch is on (`name`, `toolset_name`), so this
    /// string is load-bearing in both directions.
    pub const COMPUTER_TOOLSET_NAME: &str = "computer";

    /// Text Editor API Type. Current for every computer-use version Juno
    /// supports — the text editor docs list no per-model restriction on it.
    pub const EDIT_TOOL_20250728: &str = "text_editor_20250728";

    /// Bash Command Execution API Type
    pub const BASH_20250124: &str = "bash_20250124";
}

// Beta Flags for Tool Groups (Official Anthropic Specification)
pub mod beta_flags {
    /// Beta flag for computer use 2025-01-24
    pub const COMPUTER_USE_2025_01_24: &str = "computer-use-2025-01-24";

    /// Beta flag for computer use 2025-11-24 (Opus 4.5)
    pub const COMPUTER_USE_2025_11_24: &str = "computer-use-2025-11-24";

    /// Beta flag for prompt caching
    pub const PROMPT_CACHING: &str = "prompt-caching-2024-07-31";

    /// Beta flag for the server-side `fallbacks: "default"` refusal retry
    /// (Fable / Opus 5 tier). The `"default"` scalar form requires exactly this date.
    pub const SERVER_SIDE_FALLBACK: &str = "server-side-fallback-2026-07-01";

    /// Beta flag that permits `thinking.block_binding` on the request, and makes the
    /// response carry `input_transformations`. The field is **only** accepted with this
    /// header: sending `block_binding` without it is a 400 ending in
    /// `block_binding: Extra inputs are not permitted`, so the two move together.
    pub const THINKING_BINDING_CONTROLS: &str = "thinking-binding-controls-2026-08-01";
}

// Tool Version Groups (Mapping API versions to tool sets)
pub mod tool_version_groups {
    use super::computer_use_api_types::*;

    /// Tools available in computer use 2025-01-24
    pub const COMPUTER_USE_2025_01_24_TOOLS: &[&str] =
        &[COMPUTER_20250124, EDIT_TOOL_20250728, BASH_20250124];

    /// Tools available in computer use 2025-11-24 (Opus 4.5+)
    pub const COMPUTER_USE_2025_11_24_TOOLS: &[&str] =
        &[COMPUTER_20251124, EDIT_TOOL_20250728, BASH_20250124];

    /// Tools sent alongside the `computer_toolset_20260801` toolset.
    ///
    /// The toolset replaces only the `computer` tool. The text editor and bash
    /// tools are unchanged and still go in the same `tools` array as their own
    /// named entries, exactly as they do on the earlier versions.
    pub const COMPUTER_TOOLSET_20260801_TOOLS: &[&str] =
        &[COMPUTER_TOOLSET_20260801, EDIT_TOOL_20250728, BASH_20250124];
}

// HTTP headers
pub mod http_headers {
    pub const CONTENT_TYPE: &str = "Content-Type";
    pub const X_API_KEY: &str = "x-api-key";
    pub const APPLICATION_JSON: &str = "application/json";
    pub const AUTHORIZATION: &str = "Authorization";
    pub const USER_AGENT: &str = "User-Agent";
    pub const ANTHROPIC_BETA: &str = "anthropic-beta";
}

// Anthropic content types
pub mod anthropic_content_types {
    pub const MESSAGE_START: &str = "message_start";
    pub const CONTENT_BLOCK_START: &str = "content_block_start";
    pub const CONTENT_BLOCK_DELTA: &str = "content_block_delta";
    pub const CONTENT_BLOCK_STOP: &str = "content_block_stop";
    pub const TEXT_DELTA: &str = "text_delta";
    pub const INPUT_JSON_DELTA: &str = "input_json_delta";
    pub const TOOL_USE: &str = "tool_use";
    pub const TOOL_RESULT: &str = "tool_result";
    pub const TEXT: &str = "text";
}

// Provider names
pub mod provider_names {
    pub const ANTHROPIC: &str = "anthropic";
    pub const OPENAI: &str = "openai";
    pub const GEMINI: &str = "gemini";
    pub const ELEVENLABS: &str = "elevenlabs";
    pub const REPLICATE: &str = "replicate";
    pub const SYSTEM: &str = "system";
}

// Cloud networking constants
pub mod cloud_networking {
    pub const MAX_CONNECTION_RETRIES: u32 = 10;
    pub const BASE_RETRY_DELAY_MS: u64 = 2000;
    pub const BACKOFF_MULTIPLIER: u32 = 2;
    pub const MAX_BACKOFF_EXPONENT: u32 = 5;
    pub const CONNECTION_CHECK_INTERVAL_MS: u64 = 5000;
    pub const WATCHDOG_TIMEOUT_MS: u64 = 60000;
    /// Ceiling on a single reconnection backoff, in milliseconds (5 minutes).
    /// Enforced by `cloud::connector::backoff_delay`; the exponent limit above
    /// keeps the real delay well under it, and this is the bound that holds if
    /// either of the two values feeding it is ever raised.
    pub const MAX_RETRY_INTERVAL_MS: u64 = 300000;

    // Heartbeat and status configuration
    pub const HEARTBEAT_SEND_INTERVAL_MS: u64 = 30000;
    pub const STATUS_CHECK_INTERVAL_MS: u64 = 30000;
    pub const RECONNECTION_DELAY_MS: u64 = 5000;
}
