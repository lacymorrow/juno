pub mod app_observation; // What macOS says is true about an app, after Juno acted on it
pub mod background_shell; // What a shell command may do to the screen in background mode
pub mod context_overflow; // A conversation the model can no longer read (LAC-10493)
pub mod core; // Core agent traits and types for orchestration
pub mod error_recovery; // Enhanced error recovery with checkpoint and rollback
pub mod implementations;
pub mod input_arbiter; // Physical input serialization across parallel agent sessions
pub mod local_intents; // Deterministic requests answered without a model round-trip
pub mod multi_agent; // Multi-agent orchestration system
pub mod prompts; // Centralized prompt management system
pub mod providers;
pub mod reasoning_flag; // Claude declining a turn it read as asking for its reasoning
pub mod router; // Smart routing beta: a model and a route per request
pub mod tool_logger;
pub mod tool_title; // The words for a tool call, one place for both providers
pub mod tools;
pub mod traits; // Tool choice intelligence system
pub mod tts_tags;
pub mod usage_limit; // A plan that ran out, and when it resets (LAC-9323)
pub mod voice_policy; // Whether the prompt asks for speech at all // Shared <TTS> extraction used by every provider

// Re-export commonly used items
pub use core::*;
