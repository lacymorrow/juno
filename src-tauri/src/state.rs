use crate::constants::settings::defaults;
use computer_use_ai_sdk::Desktop;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::any::{Any, TypeId};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::sync::Weak;
use std::time::Duration;
use tauri::Emitter;
use tokio::sync::{watch, Mutex as TokioMutex, OwnedMutexGuard};
use tracing::{debug, error, info, warn};

pub mod desktop_wrapper;
pub mod voice_session;
use crate::commands::shell::ShellSessions;
pub use desktop_wrapper::DesktopWrapper;
pub use voice_session::{
    dictation_tap_means_stop, start_landing, ClaimRejection, SessionClaim, StartLanding,
    StartRefused, VoicePhase, VoiceSession, VoiceSessionId, VoiceSessionRegistry, VoiceStartMethod,
    VoiceTarget,
};

// Import the BrowserController for persistent storage
use crate::agent::tools::browser_controller::BrowserController;
// Import the memory manager for persistent conversation state
// Import permissions types
use crate::commands::permissions::PermissionsState;
// Import tool configuration manager
use crate::agent::tools::tool_config::ToolConfigManager;
// Import cloud client
use crate::cloud::{CloudClient, CloudConfig, ProductionCloudConnector};
// Import MCP manager for external MCP server support
use crate::agent::tools::mcp_integration::{MCPManager, MCPServerStatus};
// Import LocalToolProvider for tool provider registry
use crate::agent::implementations::tool_provider::LocalToolProvider;
// Physical-input arbiter + parallel session registry
use crate::agent::input_arbiter::InputArbiter;
use crate::agents::session::AgentSessionRegistry;
use crate::constants::{audio, errors::templates, events};
use crate::utils::rate_limiter::GlobalRateLimiters;
use crate::utils::string_cache::format_error_cached;

// Helper function for error formatting - uses cached templates for better performance
fn format_error(template: &'static str, context: &str, error: impl std::fmt::Display) -> String {
    format_error_cached(template, context, error)
}

/// Keyboard shortcut configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyboardShortcuts {
    pub agent_mode: String,      // Derived from the agent trigger
    pub dictation_input: String, // Derived from the dictation trigger
    /// Always `defaults::STOP_CURRENT_TASK`. Not configurable: Escape is the
    /// universal cancel key. Kept as a field only so the onboarding and modal
    /// screens can show the combo without a second lookup; the live
    /// registration and dispatch paths read the constant, not this.
    pub stop_current_task: String,
    /// Always `defaults::OPEN_SETTINGS`. Not configurable, for the same
    /// reason: Cmd+Comma is the macOS convention.
    pub open_settings: String,
}

/// Agent trigger mode configuration
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub enum AgentTriggerMode {
    #[default]
    Tap, // Press and release to toggle agent mode
    Hold, // Hold to activate agent mode, release to stop
}

/// Dictation trigger mode configuration
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub enum DictationTriggerMode {
    Tap, // Press and release to toggle dictation mode
    #[default]
    Hold, // Hold to activate dictation mode, release to stop
}

impl Default for KeyboardShortcuts {
    fn default() -> Self {
        Self {
            agent_mode: defaults::AGENT_MODE.to_string(),
            dictation_input: defaults::DICTATION_INPUT.to_string(),
            stop_current_task: defaults::STOP_CURRENT_TASK.to_string(),
            open_settings: defaults::OPEN_SETTINGS.to_string(),
        }
    }
}

/// Timestamp tracking for log grouping (Slack/Apple Messages style)
#[derive(Debug, Clone)]
pub struct TimestampTracker {
    pub last_timestamp_shown: Option<u64>,
    pub events_since_last_timestamp: usize,
}

#[allow(clippy::new_without_default)]
impl TimestampTracker {
    pub fn new() -> Self {
        Self {
            last_timestamp_shown: None,
            events_since_last_timestamp: 0,
        }
    }

    pub fn record_event(&mut self, timestamp: u64, should_show_timestamp: bool) {
        if should_show_timestamp {
            self.last_timestamp_shown = Some(timestamp);
            self.events_since_last_timestamp = 0;
        } else {
            self.events_since_last_timestamp += 1;
        }
    }
}

// Define a type alias for the cancellation sender for clarity
type CancelSender = watch::Sender<bool>;
// Define a type alias for the cancellation receiver for clarity
pub type CancelReceiver = watch::Receiver<bool>;

/// Per-agent cursor position for the desktop overlay (Phase 4 multi-agent cursors).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCursorState {
    pub agent_id: String,
    pub x: f64,
    pub y: f64,
    /// "idle" | "moving" | "clicking" | "thinking"
    pub state: String,
    /// CSS color string for this agent's cursor sprite
    pub color: String,
    /// True when the action moved the person's real cursor: the overlay draws
    /// a glow behind it. False when Juno worked in the background: the overlay
    /// draws a ghost cursor at the point instead.
    #[serde(default)]
    pub foreground: bool,
    /// Top left of the display the overlay window covers, in the same global
    /// points as `x` and `y`; the page subtracts it to draw.
    #[serde(default)]
    pub origin_x: f64,
    #[serde(default)]
    pub origin_y: f64,
}

/// Risk level for tool approval requests
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Default)]
#[serde(rename_all = "lowercase")]
pub enum RiskLevel {
    #[default]
    Low,
    Medium,
    High,
    Critical,
}

/// Tool approval request structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolApprovalRequest {
    pub tool_id: String,
    pub tool_name: String,
    pub tool_input: Value,
    pub description: String,
    pub timestamp: u64,
    pub approved: Option<bool>, // None = pending, Some(true) = approved, Some(false) = denied
    pub risk_level: RiskLevel,
    pub target_app: Option<String>,
    pub timeout_seconds: u64,
    /// Which conversation asked, so a "do not ask again" granted here is
    /// scoped to it and a new conversation starts clean.
    #[serde(default = "default_conversation_key")]
    pub conversation_key: String,
    /// For a send (a text or an email): the message as it will go out, with
    /// the recipient as Contacts resolved them. The approval is drawn as a
    /// message card from this and answered by "send it" or the Send button.
    /// `None` for every other kind of ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<Value>,
    /// For a permission ask (`mac_apps::preflight`): the one line the card
    /// shows and the prompt that is spoken. The approval is drawn as a
    /// PermissionAskCard and answered by "continue" or its Continue button.
    /// `None` for every other kind of ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<Value>,
    /// When the wait began, on the clock the waiter's timer runs on (it stops
    /// while the Mac sleeps, unlike `timestamp`).
    #[serde(skip, default = "std::time::Instant::now")]
    pub asked_at: std::time::Instant,
}

/// The conversation key for a runner with no session id of its own.
pub fn default_conversation_key() -> String {
    "default".to_string()
}

/// How often unattended work still held by a waiting approval says so.
pub const HELD_REPORT_EVERY: Duration = Duration::from_secs(300);

/// Whether held unattended work should say so now, from how long it has been
/// held and how many times it has already said it.
///
/// Both callers that wait on [`AppState::unattended_must_wait`] retry without
/// a cap, and neither cadence was readable in the log (LAC-10471). A timer's
/// `Deferred` loop said nothing at all between its start and its finish, so an
/// approval nobody answers made it spin invisibly. The scheduler's tick said it
/// every tick, which at 30 seconds is 120 identical lines an hour per
/// automation, in a log kept a week and pasted into public bug reports.
///
/// The first line goes out at once, so held work is never silent; after that
/// one every [`HELD_REPORT_EVERY`]. An hour then costs 13 lines rather than
/// 120 or 0. There is deliberately no cap on the waiting itself: the wait ends
/// when the person answers, and giving up on their behalf would drop the
/// automation they asked for. What was missing is the saying, not a limit.
pub fn held_wait_should_report(waited: Duration, already_said: u32) -> bool {
    if already_said == 0 {
        return true;
    }
    waited.as_secs() >= u64::from(already_said).saturating_mul(HELD_REPORT_EVERY.as_secs())
}

impl ToolApprovalRequest {
    pub fn new(tool_id: String, tool_name: String, tool_input: Value, description: String) -> Self {
        Self {
            tool_id,
            tool_name,
            tool_input,
            description,
            timestamp: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_else(|_| std::time::Duration::from_secs(0))
                .as_millis() as u64,
            approved: None,
            risk_level: RiskLevel::default(),
            target_app: None,
            timeout_seconds: 60,
            conversation_key: default_conversation_key(),
            message: None,
            permission: None,
            asked_at: std::time::Instant::now(),
        }
    }

    /// Whether something can still be waiting on this ask. A waiter removes its
    /// request when it ends; one whose future was dropped never does, so past
    /// its timeout (with room for the polling loop to run slow) it is dead.
    pub fn is_live(&self) -> bool {
        self.is_live_after(self.asked_at.elapsed())
    }

    /// How long an ask may sit before a waiter that never cleaned up is
    /// presumed dead: its own timeout, half as long again, and 30 seconds of
    /// room for a polling loop running slow.
    ///
    /// The 30 is a floor, not a scale, so even `timeout_seconds: 0` keeps the
    /// grace. A headless `--timeout 0` polls zero times
    /// (`agent_runner::poll_iterations`) but its request is still readable for
    /// half a minute, which is what stops a slow loop from treating an ask
    /// nobody has had a chance to answer as abandoned.
    pub fn abandon_after_secs(&self) -> u64 {
        let timeout = self.timeout_seconds;
        timeout.saturating_add(timeout / 2).saturating_add(30)
    }

    /// [`Self::is_live`] with the clock taken out of it, so the window can be
    /// checked by stating the age rather than by owning an `Instant` that old.
    ///
    /// A machine up for less than the window cannot represent one:
    /// `Instant::now().checked_sub(31s)` is `None` on a Mac booted half a
    /// minute ago, so a test that ages a request by subtraction fails there on
    /// the machine rather than on anything about Juno (LAC-10471).
    pub fn is_live_after(&self, waited: Duration) -> bool {
        waited.as_secs() < self.abandon_after_secs()
    }

    /// Scope a "do not ask again" granted on this request to one conversation.
    pub fn with_conversation(mut self, conversation_key: String) -> Self {
        self.conversation_key = conversation_key;
        self
    }

    pub fn with_risk(mut self, risk_level: RiskLevel) -> Self {
        self.risk_level = risk_level;
        self
    }

    pub fn with_target_app(mut self, app: String) -> Self {
        self.target_app = Some(app);
        self
    }

    /// Mark this ask as a send, carrying the message card's data.
    pub fn with_message(mut self, message: Value) -> Self {
        self.message = Some(message);
        self
    }

    /// Mark this ask as a permission ask, carrying the card's line and prompt.
    pub fn with_permission(mut self, permission: Value) -> Self {
        self.permission = Some(permission);
        self
    }

    /// Whether this ask is "I need X for that", answered by "continue" or the
    /// Continue button. It is about the tool's permissions, never the send.
    pub fn is_permission(&self) -> bool {
        self.permission.is_some()
    }

    /// Whether this ask is a send, answered only by "send it" or the button.
    pub fn is_send(&self) -> bool {
        !self.is_permission()
            && (self.message.is_some()
                || crate::agent::tools::risk_classifier::is_send_tool(&self.tool_name))
    }

    pub fn with_timeout(mut self, seconds: u64) -> Self {
        self.timeout_seconds = seconds;
        self
    }
}

// Consolidated state structures to reduce Arc<Mutex<T>> count

/// Audio-related settings grouped together
#[derive(Clone, Debug)]
pub struct AudioSettings {
    pub tts_provider: String,
    /// The speaker Juno's own voice plays through. `None` follows the system.
    /// See `settings::AudioSettings::output_device`.
    pub output_device: Option<tauri_plugin_voice_transcription::DeviceChoice>,
    /// Which macOS voice speaks as Juno, by `say -v` name. `None` means the
    /// voice the Mac is already set to use.
    pub system_voice: Option<String>,
    pub kokoro_voice: String,
    pub chatterbox_reference_audio_url: Option<String>,
    pub chatterbox_exaggeration: f32,
    pub chatterbox_use_hd: bool,
    pub supertonic_server_url: String,
    pub supertonic_voice: String,
    pub supertonic_speed: f64,
    /// How fast Juno speaks; see `tts::rate`.
    pub voice_rate: f64,
    /// Whether a dictation session is running right now.
    ///
    /// A liveness flag and nothing more: it goes false the moment the session
    /// stops, so it can drive the UI but must never be asked who owns a
    /// transcript. That question belongs to
    /// [`voice_session::VoiceSessionRegistry`], which records what the session
    /// was started for and keeps that answer past the stop.
    pub dictation_active: bool,
    /// Copy-to-clipboard toggle for dictation (post-insert copy). The name
    /// predates the insertion-mode split; it never gated the insert itself.
    pub dictation_clipboard_enabled: bool,
    /// "paste" or "clipboard_free"; see `constants::settings::dictation_insertion_modes`.
    pub dictation_insertion_mode: String,
    pub sound_enabled: bool,
    pub always_listening_active: bool,
    pub always_listening_sensitivity: f32,
    pub always_listening_wake_words: Vec<String>,
    pub was_always_listening_active_before_dictation: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            // One value in every build profile. This used to be "system" under
            // `debug_assertions` and "elevenlabs" otherwise, so no developer
            // ever ran the default a shipped build actually used: every
            // release defaulted to a cloud engine that cannot speak without
            // an API key the person may never have entered. A default that
            // needs credentials is not a default. The constant is shared with
            // the persisted default so the in-memory and on-disk notions of
            // "no choice yet" cannot drift apart.
            tts_provider: crate::demo::default_tts_engine().to_string(),
            output_device: None,
            system_voice: None,
            // af_bella's embedding is never downloaded, so it was an error on
            // every Kokoro utterance. See `voices::KOKORO_DEFAULT_VOICE`.
            kokoro_voice: crate::tts::voices::KOKORO_DEFAULT_VOICE.to_string(),
            chatterbox_reference_audio_url: None,
            chatterbox_exaggeration: 0.5,
            chatterbox_use_hd: false,
            supertonic_server_url: crate::tts::supertonic::DEFAULT_SERVER_URL.to_string(),
            supertonic_voice: crate::tts::supertonic::DEFAULT_VOICE.to_string(),
            supertonic_speed: crate::tts::supertonic::DEFAULT_SPEED,
            voice_rate: crate::tts::rate::DEFAULT_RATE,
            dictation_active: false,
            dictation_clipboard_enabled: true,
            dictation_insertion_mode:
                crate::constants::settings::defaults::dictation_insertion_mode(),
            sound_enabled: true,
            always_listening_active: false,
            always_listening_sensitivity: 0.5,
            always_listening_wake_words: audio::DEFAULT_WAKE_WORDS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            was_always_listening_active_before_dictation: false,
        }
    }
}

/// Agent execution state grouped together
#[derive(Clone, Debug, Default)]
pub struct AgentExecutionState {
    pub execution_active: bool,
    pub execution_id: Option<String>,
    /// The conversation that owns the running turn, read when the turn
    /// started. Opening a different conversation mid-run must not treat
    /// that run's open steps as its own (LAC-9658).
    pub conversation_id: Option<String>,
    pub current_step: Option<u32>,
    pub max_steps: Option<u32>,
    /// Whether this run has asked the person to approve something.
    ///
    /// Only meaningful together with `execution_active`, and never read
    /// without it (see [`AppState::asking_run_in_progress`]). It is cleared
    /// both when a run starts and when one finishes, so between runs it reads
    /// `false` because there is no run rather than because the last one asked
    /// nothing. A reader that takes it alone cannot tell those apart.
    pub asked_approval: bool,
}

/// UI and display settings grouped together
#[derive(Clone, Debug)]
pub struct UISettings {
    pub bar_ui_state: String,
    pub performance_monitoring_enabled: bool,
    pub debug_mode: bool,
    /// Whether Juno shows system notifications at all.
    ///
    /// This replaces a pane of six: type, sound, duration, position, show
    /// icons, persist important. Every one of them was stored here, read back
    /// only by the screen that drew it, and consulted by nothing on the way to
    /// an actual notification. Four could never have worked: macOS owns the
    /// presentation of a user notification, so an app does not get to choose
    /// how long it stays or where it sits. The remaining choice is the one
    /// worth having, and it is now honoured at every send site.
    pub notifications_enabled: bool,
    pub smooth_mouse_movement: bool,
}

impl Default for UISettings {
    fn default() -> Self {
        Self {
            bar_ui_state: "default".to_string(),
            performance_monitoring_enabled: true,
            debug_mode: false,
            notifications_enabled: true,
            smooth_mouse_movement: true, // Default to smooth movement for better UX
        }
    }
}

/// Input configuration grouped together
#[derive(Clone, Debug, Default)]
pub struct InputSettings {
    pub keyboard_shortcuts: KeyboardShortcuts,
    pub agent_trigger_mode: AgentTriggerMode,
    pub dictation_trigger_mode: DictationTriggerMode,
    /// Unified activation triggers. Source of truth for registration and
    /// dispatch; hydrated from centralized settings at boot. Empty until then.
    pub triggers: Vec<crate::triggers::Trigger>,
}

/// Synchronized wrapper for backward compatibility
/// This provides Deref/DerefMut to the actual value while keeping state synchronized
///
/// Application state structure - Simplified with grouped settings
#[derive(Clone)] // AppState needs to be Clone
pub struct AppState {
    pub desktop: DesktopWrapper,
    pub shell_sessions: ShellSessions,
    cancel_tx: Arc<CancelSender>,  // Store Sender to signal cancellation
    pub cancel_rx: CancelReceiver, // Store Receiver to check for cancellation

    // Grouped settings structures (major simplification)
    pub audio_settings: Arc<StdMutex<AudioSettings>>,

    /// Who owns the microphone. One registry, one session, consulted by every
    /// start and every stop. See [`voice_session`] for why it exists.
    voice_sessions: Arc<StdMutex<VoiceSessionRegistry>>,

    pub agent_execution: Arc<StdMutex<AgentExecutionState>>,
    pub ui_settings: Arc<StdMutex<UISettings>>,
    pub input_settings: Arc<StdMutex<InputSettings>>,

    // Essential state that needs separate control
    pub last_edited_file: Arc<StdMutex<Option<PathBuf>>>,
    pub previous_content: Arc<StdMutex<Option<Option<String>>>>,
    pub timestamp_tracker: Arc<StdMutex<TimestampTracker>>,

    // Async state that needs TokioMutex
    pub browser_controller: Arc<TokioMutex<Option<BrowserController>>>,
    pub memory_manager:
        Arc<TokioMutex<crate::agent::implementations::memory_manager::AdvancedMemoryManager>>,
    /// The active conversation's id. Minted fresh on startup so every launch
    /// begins a new chat; rotated by `new_conversation`. History is keyed by it.
    pub current_conversation_id: Arc<TokioMutex<String>>,
    pub permissions_state: Arc<TokioMutex<Option<PermissionsState>>>,
    pub tool_config_manager: Arc<TokioMutex<ToolConfigManager>>,
    pub cloud_client: Arc<TokioMutex<Option<CloudClient>>>,
    pub cloud_config: Arc<TokioMutex<CloudConfig>>,
    pub production_cloud_connector: Arc<TokioMutex<Option<ProductionCloudConnector>>>,
    pub mcp_manager: Arc<TokioMutex<MCPManager>>,
    pub tool_provider_registry: Arc<TokioMutex<Vec<Weak<TokioMutex<LocalToolProvider>>>>>,
    pub pending_tool_approvals: Arc<TokioMutex<HashMap<String, ToolApprovalRequest>>>,
    /// Held while one piece of unattended work runs, so work released together
    /// does not replace itself. See [`AppState::wait_unattended_turn`].
    ///
    /// It does not serialise every unattended run, and the two callers differ.
    /// An automation takes it on every fire and gives up its tick if it is
    /// busy ([`AppState::try_unattended_lane`], held across `fire_automation`),
    /// so automations are ordered against each other. A timer takes it only
    /// when something is holding it up: `wait_unattended_turn` returns with
    /// `lane` empty when `unattended_must_wait` is already false, so a timer
    /// that nothing holds runs without the lane and is not ordered against
    /// anything. The lane earns its keep at the release, where everything that
    /// queued behind one approval would otherwise start at once and cut each
    /// other off.
    unattended_lane: Arc<TokioMutex<()>>,
    /// Standing "do not ask again" grants: conversation key to tool names.
    /// In memory only, so a restart forgets them. See
    /// [`AppState::grant_tool_for_conversation`].
    session_tool_grants: Arc<TokioMutex<HashMap<String, HashSet<String>>>>,

    // Pre-captured screenshot from PTT release (set during STT finalization, consumed on first agent screenshot call).
    // Tuple stores (screenshot, capture_time) so stale entries can be discarded.
    pub pending_ptt_screenshot:
        Arc<TokioMutex<Option<(crate::commands::core::ScreenshotResult, std::time::Instant)>>>,

    // Simple state fields
    pub permissions_checked: Arc<StdMutex<bool>>,
    pub cloud_enabled: Arc<StdMutex<bool>>,
    /// Runtime flag: true when the onboarding window is actively showing.
    /// Used to suppress agent/dictation actions while still providing visual shortcut feedback.
    onboarding_active: Arc<std::sync::atomic::AtomicBool>,

    /// Runtime flag: true while the microphone is open for an agent query.
    ///
    /// The capture phase used to have no flag at all, only an event, which is
    /// why nothing could recompute from state during it: the menu bar had to
    /// take a capture-phase event on faith because asking `AppState` what was
    /// happening could only answer about execution. It is written by
    /// `handle_agent_capture_state_transition` in the same breath as the
    /// `agent-capture-active` event, so the two cannot disagree.
    agent_capture_active: Arc<std::sync::atomic::AtomicBool>,

    // Rate limiting for command safety
    pub rate_limiters: Arc<GlobalRateLimiters>,

    // Parallel agent sessions (LAC-1432): each running agent gets its own
    // isolated cancellation, status, and cursor identity. The registry
    // also owns the shared input arbiter, so coordinate-based physical
    // input is serialized across sessions while AX-grounded actions
    // continue to run in parallel.
    agent_sessions: Arc<AgentSessionRegistry>,

    /// Messages the person sent while Juno was working.
    pub message_queue: Arc<crate::message_queue::MessageQueue>,

    // Per-agent cursor positions for multi-agent overlay (Phase 4)
    pub agent_cursors: Arc<StdMutex<HashMap<String, AgentCursorState>>>,
    // Dynamic storage for other state components
    state_components: Arc<StdMutex<HashMap<TypeId, Box<dyn Any + Send + Sync>>>>,
}

impl AppState {
    pub fn new(desktop: Option<Arc<Desktop>>) -> Self {
        let (cancel_tx, cancel_rx) = watch::channel(false); // Initial state: not cancelled
        info!("Initializing AppState with simplified grouped structure");

        // Create rate limiters (cleanup task will be started later in async context)
        let rate_limiters = Arc::new(GlobalRateLimiters::new());

        Self {
            desktop: DesktopWrapper::new(desktop),
            shell_sessions: ShellSessions::default(),
            cancel_tx: Arc::new(cancel_tx),
            cancel_rx,

            // Initialize grouped settings
            audio_settings: Arc::new(StdMutex::new(AudioSettings::default())),
            voice_sessions: Arc::new(StdMutex::new(VoiceSessionRegistry::new())),
            agent_execution: Arc::new(StdMutex::new(AgentExecutionState::default())),
            ui_settings: Arc::new(StdMutex::new(UISettings::default())),
            input_settings: Arc::new(StdMutex::new(InputSettings::default())),

            // Initialize essential state
            last_edited_file: Arc::new(StdMutex::new(None)),
            previous_content: Arc::new(StdMutex::new(None)),
            timestamp_tracker: Arc::new(StdMutex::new(TimestampTracker::new())),

            // Initialize async state
            browser_controller: Arc::new(TokioMutex::new(None)),
            memory_manager: Arc::new(TokioMutex::new({
                // Use AdvancedMemoryManager but with reduced features to prevent deadlocks
                use crate::agent::implementations::memory_manager::{
                    AdvancedMemoryManager, MemoryConfig, VisualContextConfig,
                };

                let memory_config = MemoryConfig {
                    max_messages: 200,            // INCREASED: Maximum memory capacity (was 150)
                    max_tokens: 120000, // INCREASED: Higher token limit for complex conversations (was 80000)
                    min_messages_to_keep: 30, // INCREASED: Keep even more context (was 20)
                    auto_prune: true,   // RE-ENABLED: Safe auto-pruning with higher limits
                    enable_summarization: true, // RE-ENABLED: Summarization for better memory management
                    summarization_batch_size: 15, // INCREASED: More efficient batching (was 12)
                    enable_metrics: true,       // ENABLED: Enhanced tracking with error handling
                    enable_summary_cache: true, // RE-ENABLED: Cache for better performance
                };

                let visual_config = VisualContextConfig {
                    enable_screenshot_compression: true, // RE-ENABLED: Visual compression for memory efficiency
                    screenshot_retention_seconds: 1800, // INCREASED: Even longer retention (30 minutes, was 15)
                    immediate_compression: true,        // RE-ENABLED: With safer async handling
                    max_base64_screenshots: 12,         // INCREASED: More visual context (was 8)
                    fallback_to_generic_description: true,
                };

                AdvancedMemoryManager::with_config(memory_config).with_visual_config(visual_config)
            })),
            current_conversation_id: Arc::new(TokioMutex::new(
                crate::conversation_history::new_id(),
            )),
            permissions_state: Arc::new(TokioMutex::new(None)),
            tool_config_manager: Arc::new(TokioMutex::new(ToolConfigManager::new())),
            cloud_client: Arc::new(TokioMutex::new(None)),
            cloud_config: Arc::new(TokioMutex::new(CloudConfig::default())),
            production_cloud_connector: Arc::new(TokioMutex::new(None)),
            mcp_manager: Arc::new(TokioMutex::new(MCPManager::new())),
            tool_provider_registry: Arc::new(TokioMutex::new(Vec::new())),
            pending_tool_approvals: Arc::new(TokioMutex::new(HashMap::new())),
            unattended_lane: Arc::new(TokioMutex::new(())),
            session_tool_grants: Arc::new(TokioMutex::new(HashMap::new())),
            pending_ptt_screenshot: Arc::new(TokioMutex::new(None)),

            // Initialize simple state
            permissions_checked: Arc::new(StdMutex::new(false)),
            cloud_enabled: Arc::new(StdMutex::new(false)),
            onboarding_active: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            agent_capture_active: Arc::new(std::sync::atomic::AtomicBool::new(false)),

            // Use the rate limiters created above
            rate_limiters,

            // Initialize parallel-agent session registry. DEFAULT_COOLDOWN
            // matches the existing UI-action cooldown used by
            // anthropic_computer_use.rs; the parallel cap of 12 mirrors the
            // orchestrator's max_parallel_tasks so we don't outrun the
            // higher-level scheduler. Note the cap exceeds the 8-slot
            // SESSION_COLOR_SLOTS identity palette — sessions 9-12 reuse
            // colors of sessions 1-4, an accepted visual collision per the
            // LAC-2830 spec (ColorAllocator wraps mod palette size).
            agent_sessions: Arc::new(AgentSessionRegistry::new(
                12,
                Arc::new(InputArbiter::new(
                    crate::agent::input_arbiter::DEFAULT_COOLDOWN,
                )),
            )),

            message_queue: Arc::default(),

            // Initialize per-agent cursor tracking
            agent_cursors: Arc::new(StdMutex::new(HashMap::new())),
            // Initialize dynamic storage
            state_components: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    /// Registry of parallel agent sessions (LAC-1432).
    pub fn agent_sessions(&self) -> Arc<AgentSessionRegistry> {
        self.agent_sessions.clone()
    }

    /// Shared physical-input arbiter. Callers that emit CGEvent-based
    /// clicks, drags, or typing must acquire a guard from this arbiter
    /// so parallel agents cannot fight over the single hardware pointer.
    pub fn input_arbiter(&self) -> Arc<InputArbiter> {
        self.agent_sessions.input_arbiter()
    }

    /// Initialize rate limiter cleanup task (must be called after Tokio runtime is ready)
    pub async fn initialize_rate_limiter_cleanup(&self) {
        info!("Starting rate limiter cleanup task");
        self.rate_limiters.clone().start_cleanup_task();
    }

    /// Maximum age for a cached PTT screenshot before it is considered stale.
    const PTT_SCREENSHOT_TTL_SECS: u64 = 10;

    /// Store a screenshot captured concurrently with PTT STT finalization.
    /// Consumed on the agent's first `computer/screenshot` tool call.
    pub async fn set_pending_ptt_screenshot(
        &self,
        screenshot: crate::commands::core::ScreenshotResult,
    ) {
        let mut guard = self.pending_ptt_screenshot.lock().await;
        *guard = Some((screenshot, std::time::Instant::now()));
    }

    /// Take (and clear) the pre-captured PTT screenshot if one exists and is not stale.
    /// Discards (and returns `None`) if the screenshot is older than `PTT_SCREENSHOT_TTL_SECS`.
    pub async fn take_pending_ptt_screenshot(
        &self,
    ) -> Option<crate::commands::core::ScreenshotResult> {
        let mut guard = self.pending_ptt_screenshot.lock().await;
        match guard.take() {
            Some((screenshot, captured_at))
                if captured_at.elapsed().as_secs() < Self::PTT_SCREENSHOT_TTL_SECS =>
            {
                Some(screenshot)
            }
            Some(_) => {
                warn!(
                    "[PTT] Discarding stale pre-captured screenshot (older than {}s)",
                    Self::PTT_SCREENSHOT_TTL_SECS
                );
                None
            }
            None => None,
        }
    }

    // Audio Settings - Getter/Setter methods that operate on actual shared state
    pub fn get_tts_provider(&self) -> Result<String, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.tts_provider.clone())
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "TTS provider", e))
    }

    pub fn set_tts_provider(&self, provider: String) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.tts_provider = provider)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "TTS provider", e))
    }

    /// The speaker Juno's voice plays through, or `None` for the system's.
    pub fn get_output_device(
        &self,
    ) -> Result<Option<tauri_plugin_voice_transcription::DeviceChoice>, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.output_device.clone())
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "output device", e))
    }

    pub fn set_output_device(
        &self,
        device: Option<tauri_plugin_voice_transcription::DeviceChoice>,
    ) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.output_device = device)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "output device", e))
    }

    /// Which macOS voice speaks as Juno, or `None` for the Mac's own choice.
    pub fn get_system_voice(&self) -> Result<Option<String>, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.system_voice.clone())
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "Juno's voice", e))
    }

    pub fn set_system_voice(&self, voice: Option<String>) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.system_voice = voice)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "Juno's voice", e))
    }

    pub fn get_kokoro_voice(&self) -> Result<String, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.kokoro_voice.clone())
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "Kokoro voice", e))
    }

    pub fn set_kokoro_voice(&self, voice: String) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.kokoro_voice = voice)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "Kokoro voice", e))
    }

    pub fn get_chatterbox_reference_audio_url(&self) -> Result<Option<String>, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.chatterbox_reference_audio_url.clone())
            .map_err(|e| {
                format_error(
                    templates::FAILED_TO_RETRIEVE,
                    "Chatterbox reference audio URL",
                    e,
                )
            })
    }

    pub fn set_chatterbox_reference_audio_url(&self, url: Option<String>) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.chatterbox_reference_audio_url = url)
            .map_err(|e| {
                format_error(
                    templates::FAILED_TO_SET,
                    "Chatterbox reference audio URL",
                    e,
                )
            })
    }

    pub fn get_chatterbox_exaggeration(&self) -> Result<f32, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.chatterbox_exaggeration)
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "Chatterbox exaggeration", e))
    }

    pub fn set_chatterbox_exaggeration(&self, exaggeration: f32) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.chatterbox_exaggeration = exaggeration)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "Chatterbox exaggeration", e))
    }

    pub fn get_chatterbox_use_hd(&self) -> Result<bool, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.chatterbox_use_hd)
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "Chatterbox HD mode", e))
    }

    pub fn set_chatterbox_use_hd(&self, use_hd: bool) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.chatterbox_use_hd = use_hd)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "Chatterbox HD mode", e))
    }

    pub fn get_supertonic_server_url(&self) -> Result<String, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.supertonic_server_url.clone())
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "Supertonic server URL", e))
    }

    pub fn set_supertonic_server_url(&self, url: String) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.supertonic_server_url = url)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "Supertonic server URL", e))
    }

    pub fn get_supertonic_voice(&self) -> Result<String, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.supertonic_voice.clone())
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "Supertonic voice", e))
    }

    pub fn set_supertonic_voice(&self, voice: String) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.supertonic_voice = voice)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "Supertonic voice", e))
    }

    pub fn get_supertonic_speed(&self) -> Result<f64, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.supertonic_speed)
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "Supertonic speed", e))
    }

    pub fn set_supertonic_speed(&self, speed: f64) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.supertonic_speed = speed)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "Supertonic speed", e))
    }

    pub fn get_voice_rate(&self) -> Result<f64, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.voice_rate)
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "voice rate", e))
    }

    pub fn set_voice_rate(&self, rate: f64) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.voice_rate = crate::tts::rate::sanitize(rate))
            .map_err(|e| format_error(templates::FAILED_TO_SET, "voice rate", e))
    }

    pub fn get_dictation_active(&self) -> Result<bool, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.dictation_active)
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "dictation active status", e))
    }

    // -- Voice session identity -------------------------------------------
    //
    // Thin wrappers over the one registry. A poisoned lock is recovered rather
    // than propagated: refusing to answer "whose session is this" would leave
    // every stop path back where it started, guessing.

    fn voice_sessions(&self) -> std::sync::MutexGuard<'_, VoiceSessionRegistry> {
        self.voice_sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Open a voice session and record what it is for and how it was started.
    /// Called once by each start path, before the microphone opens.
    ///
    /// Refused while a session is already open: there is one microphone, and a
    /// start that clobbers the session holding it leaves a live recording with
    /// nobody to stop it. The caller treats a refusal as "already listening"
    /// and does nothing at all.
    ///
    /// An opened session also holds Juno's speech silent until it ends, so
    /// her own voice is not recorded into what the person is saying (see
    /// [`crate::tts::hold_for_capture`]). Tied to the registry rather than to
    /// each start and stop path because every session ends through a claim
    /// or a transcript below, and so every ending releases her.
    pub fn begin_voice_session(
        &self,
        target: VoiceTarget,
        method: VoiceStartMethod,
    ) -> Result<VoiceSession, StartRefused> {
        let opened = self.voice_sessions().begin(target, method);
        if opened.is_ok() {
            crate::tts::hold_for_capture();
        }
        opened
    }

    /// The session that is open now, if any.
    pub fn current_voice_session(&self) -> Option<VoiceSession> {
        self.voice_sessions().current()
    }

    /// Claim a session in order to finalise it. The transcript that follows
    /// belongs to the returned session.
    ///
    /// Juno stays held through the commit: the microphone is still taking
    /// the last of the audio until the engine stops, and resuming here would
    /// put her first words onto the end of the transcript. She is released
    /// when the transcript arrives, or by the discard a failed finalise ends in.
    pub fn claim_voice_commit(&self, claim: SessionClaim) -> Result<VoiceSession, ClaimRejection> {
        self.voice_sessions().claim_commit(claim)
    }

    /// Claim a session in order to throw it away. Nothing is typed or sent.
    pub fn claim_voice_discard(&self, claim: SessionClaim) -> Result<VoiceSession, ClaimRejection> {
        let claimed = self.voice_sessions().claim_discard(claim);
        if claimed.is_ok() {
            crate::tts::release_after_capture();
        }
        claimed
    }

    /// Hand the arriving transcript to the session that owns it.
    pub fn take_voice_transcript_owner(&self) -> Option<VoiceSession> {
        let owner = self.voice_sessions().take_transcript_owner();
        if owner.is_some() {
            crate::tts::release_after_capture();
        }
        owner
    }

    pub fn set_dictation_active(&self, active: bool) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.dictation_active = active)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "dictation active status", e))
    }

    pub fn get_dictation_clipboard_enabled(&self) -> Result<bool, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.dictation_clipboard_enabled)
            .map_err(|e| {
                format_error(
                    templates::FAILED_TO_RETRIEVE,
                    "dictation clipboard enabled",
                    e,
                )
            })
    }

    pub fn set_dictation_clipboard_enabled(&self, enabled: bool) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.dictation_clipboard_enabled = enabled)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "dictation clipboard enabled", e))
    }

    pub fn get_dictation_insertion_mode(&self) -> Result<String, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.dictation_insertion_mode.clone())
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "dictation insertion mode", e))
    }

    pub fn set_dictation_insertion_mode(&self, mode: String) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.dictation_insertion_mode = mode)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "dictation insertion mode", e))
    }

    pub fn get_sound_enabled(&self) -> Result<bool, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.sound_enabled)
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "sound enabled", e))
    }

    pub fn set_sound_enabled(&self, enabled: bool) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.sound_enabled = enabled)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "sound enabled", e))
    }

    pub fn get_always_listening_active(&self) -> Result<bool, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.always_listening_active)
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "always listening active", e))
    }

    pub fn set_always_listening_active(&self, active: bool) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.always_listening_active = active)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "always listening active", e))
    }

    pub fn get_always_listening_sensitivity(&self) -> Result<f32, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.always_listening_sensitivity)
            .map_err(|e| {
                format_error(
                    templates::FAILED_TO_RETRIEVE,
                    "always listening sensitivity",
                    e,
                )
            })
    }

    pub fn set_always_listening_sensitivity(&self, sensitivity: f32) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.always_listening_sensitivity = sensitivity)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "always listening sensitivity", e))
    }

    pub fn get_always_listening_wake_words(&self) -> Result<Vec<String>, String> {
        self.audio_settings
            .lock()
            .map(|settings| settings.always_listening_wake_words.clone())
            .map_err(|e| {
                format_error(
                    templates::FAILED_TO_RETRIEVE,
                    "always listening wake words",
                    e,
                )
            })
    }

    pub fn set_always_listening_wake_words(&self, wake_words: Vec<String>) -> Result<(), String> {
        self.audio_settings
            .lock()
            .map(|mut settings| settings.always_listening_wake_words = wake_words)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "always listening wake words", e))
    }

    // UI Settings - Getter/Setter methods
    pub fn get_bar_ui_state(&self) -> Result<String, String> {
        self.ui_settings
            .lock()
            .map(|settings| settings.bar_ui_state.clone())
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "bar UI state", e))
    }

    pub fn set_bar_ui_state(&self, state: String) -> Result<(), String> {
        self.ui_settings
            .lock()
            .map(|mut settings| settings.bar_ui_state = state)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "bar UI state", e))
    }

    pub fn get_performance_monitoring_enabled(&self) -> Result<bool, String> {
        self.ui_settings
            .lock()
            .map(|settings| settings.performance_monitoring_enabled)
            .map_err(|e| {
                format_error(
                    templates::FAILED_TO_RETRIEVE,
                    "performance monitoring enabled",
                    e,
                )
            })
    }

    pub fn set_performance_monitoring_enabled_internal(&self, enabled: bool) -> Result<(), String> {
        self.ui_settings
            .lock()
            .map(|mut settings| settings.performance_monitoring_enabled = enabled)
            .map_err(|e| {
                format_error(
                    templates::FAILED_TO_SET,
                    "performance monitoring enabled",
                    e,
                )
            })
    }

    pub fn get_debug_mode(&self) -> Result<bool, String> {
        self.ui_settings
            .lock()
            .map(|settings| settings.debug_mode)
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "debug mode", e))
    }

    pub fn set_debug_mode_internal(&self, enabled: bool) -> Result<(), String> {
        self.ui_settings
            .lock()
            .map(|mut settings| settings.debug_mode = enabled)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "debug mode", e))
    }

    /// Does the person want Juno's notifications at all?
    pub fn get_notifications_enabled(&self) -> Result<bool, String> {
        self.ui_settings
            .lock()
            .map(|settings| settings.notifications_enabled)
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "notifications enabled", e))
    }

    pub fn set_notifications_enabled(&self, enabled: bool) -> Result<(), String> {
        self.ui_settings
            .lock()
            .map(|mut settings| settings.notifications_enabled = enabled)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "notifications enabled", e))
    }

    pub fn get_smooth_mouse_movement(&self) -> Result<bool, String> {
        self.ui_settings
            .lock()
            .map(|settings| settings.smooth_mouse_movement)
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "smooth mouse movement", e))
    }

    pub fn set_smooth_mouse_movement(&self, enabled: bool) -> Result<(), String> {
        self.ui_settings
            .lock()
            .map(|mut settings| settings.smooth_mouse_movement = enabled)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "smooth mouse movement", e))
    }

    // Input Settings - Getter/Setter methods
    pub fn get_keyboard_shortcuts(&self) -> Result<KeyboardShortcuts, String> {
        self.input_settings
            .lock()
            .map(|settings| settings.keyboard_shortcuts.clone())
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "keyboard shortcuts", e))
    }

    pub fn set_keyboard_shortcuts(&self, shortcuts: KeyboardShortcuts) -> Result<(), String> {
        self.input_settings
            .lock()
            .map(|mut settings| settings.keyboard_shortcuts = shortcuts)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "keyboard shortcuts", e))
    }

    pub fn get_agent_trigger_mode(&self) -> Result<AgentTriggerMode, String> {
        self.input_settings
            .lock()
            .map(|settings| settings.agent_trigger_mode.clone())
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "agent trigger mode", e))
    }

    pub fn set_agent_trigger_mode(&self, mode: AgentTriggerMode) -> Result<(), String> {
        self.input_settings
            .lock()
            .map(|mut settings| settings.agent_trigger_mode = mode)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "agent trigger mode", e))
    }

    pub fn get_dictation_trigger_mode(&self) -> Result<DictationTriggerMode, String> {
        self.input_settings
            .lock()
            .map(|settings| settings.dictation_trigger_mode.clone())
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "dictation trigger mode", e))
    }

    pub fn set_dictation_trigger_mode(&self, mode: DictationTriggerMode) -> Result<(), String> {
        self.input_settings
            .lock()
            .map(|mut settings| settings.dictation_trigger_mode = mode)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "dictation trigger mode", e))
    }

    /// Get the unified activation triggers (source of truth for registration).
    pub fn get_triggers(&self) -> Result<Vec<crate::triggers::Trigger>, String> {
        self.input_settings
            .lock()
            .map(|settings| settings.triggers.clone())
            .map_err(|e| format_error(templates::FAILED_TO_RETRIEVE, "triggers", e))
    }

    /// Replace the unified activation triggers in memory. Callers persist and
    /// re-register separately (see `commands::triggers::set_triggers`).
    pub fn set_triggers(&self, triggers: Vec<crate::triggers::Trigger>) -> Result<(), String> {
        self.input_settings
            .lock()
            .map(|mut settings| settings.triggers = triggers)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "triggers", e))
    }

    // Method to trigger cancellation
    pub fn signal_cancel(&self) {
        // Send `true` to indicate cancellation is requested.
        // Ignore result as we don't care if there are no active receivers.
        let _ = self.cancel_tx.send(true);
    }

    // Method to reset the cancellation signal
    pub fn reset_cancel(&self) {
        // Send `false` to indicate cancellation is no longer requested.
        // Check if the current value is true before sending false to avoid unnecessary updates.
        let is_currently_cancelled = *self.cancel_rx.borrow();
        info!(
            "[AppState] Attempting reset_cancel. Current state (is_cancelled): {}",
            is_currently_cancelled
        );
        if is_currently_cancelled {
            let send_result = self.cancel_tx.send(false);
            info!(
                "[AppState] reset_cancel: Sent 'false'. Result: {:?}",
                send_result.is_ok()
            );
        } else {
            info!("[AppState] reset_cancel: No reset needed (already false).");
        }
    }

    // Method to mark agent execution started
    pub fn mark_agent_execution_started(&self, execution_id: String) -> Result<(), String> {
        let mut execution_state = self
            .agent_execution
            .lock()
            .map_err(|e| format_error(templates::FAILED_TO_ACCESS, "agent_execution lock", e))?;
        execution_state.execution_active = true;
        execution_state.asked_approval = false;
        execution_state.execution_id = Some(execution_id.clone());
        info!(
            "[AppState] Agent execution started with ID: {}",
            execution_id
        );
        Ok(())
    }

    // Method to mark agent execution started with iteration info
    pub fn mark_agent_execution_started_with_steps(
        &self,
        execution_id: String,
        max_steps: u32,
    ) -> Result<(), String> {
        let mut execution_state = self
            .agent_execution
            .lock()
            .map_err(|e| format_error(templates::FAILED_TO_ACCESS, "agent_execution lock", e))?;
        execution_state.execution_active = true;
        execution_state.asked_approval = false;
        execution_state.execution_id = Some(execution_id.clone());
        execution_state.max_steps = Some(max_steps);
        execution_state.current_step = Some(0); // Start at step 0
        info!(
            "[AppState] Agent execution started with ID: {} (max steps: {})",
            execution_id, max_steps
        );
        Ok(())
    }

    // Method to mark agent execution as finished
    pub fn mark_agent_execution_finished(&self) {
        let result = (|| -> Result<(), String> {
            let mut execution_state = self.agent_execution.lock().map_err(|e| {
                format_error(templates::FAILED_TO_ACCESS, "agent_execution lock", e)
            })?;
            let execution_id = execution_state.execution_id.take();
            execution_state.execution_active = false;
            execution_state.conversation_id = None;
            execution_state.asked_approval = false;
            execution_state.current_step = None;
            execution_state.max_steps = None;
            info!(
                "[AppState] Agent execution finished for ID: {:?}",
                execution_id
            );
            Ok(())
        })();

        if let Err(e) = result {
            error!("Error marking agent execution as finished: {}", e);
        }
    }

    // Method to check if an agent is currently executing
    pub fn is_agent_executing(&self) -> bool {
        self.agent_execution
            .lock()
            .map(|guard| guard.execution_active)
            .unwrap_or_else(|e| {
                error!("Failed to check agent execution status: {}", e);
                false // Safe fallback
            })
    }

    /// Record which conversation owns the running turn.
    pub fn set_executing_conversation_id(&self, conversation_id: String) {
        match self.agent_execution.lock() {
            Ok(mut guard) => guard.conversation_id = Some(conversation_id),
            Err(e) => error!("Failed to record executing conversation: {}", e),
        }
    }

    /// The conversation that owns the running turn, if one is running.
    pub fn executing_conversation_id(&self) -> Option<String> {
        self.agent_execution
            .lock()
            .ok()
            .and_then(|guard| guard.conversation_id.clone())
    }

    // Method to get the current agent execution ID
    pub fn get_current_agent_execution_id(&self) -> Option<String> {
        self.agent_execution
            .lock()
            .map(|guard| guard.execution_id.clone())
            .unwrap_or_else(|e| {
                error!("Failed to get current agent execution ID: {}", e);
                None // Safe fallback
            })
    }

    // Method to update the current agent step
    pub fn update_agent_current_step(&self, step: u32) -> Result<(), String> {
        let mut execution_state = self
            .agent_execution
            .lock()
            .map_err(|e| format_error(templates::FAILED_TO_ACCESS, "agent_execution lock", e))?;
        execution_state.current_step = Some(step);
        debug!("[AppState] Agent current step updated to: {}", step);
        Ok(())
    }

    // Method to get the current agent step
    pub fn get_agent_current_step(&self) -> Option<u32> {
        self.agent_execution
            .lock()
            .map(|guard| guard.current_step)
            .unwrap_or_else(|e| {
                error!("Failed to get current agent step: {}", e);
                None // Safe fallback
            })
    }

    // Method to get the agent max steps
    pub fn get_agent_max_steps(&self) -> Option<u32> {
        self.agent_execution
            .lock()
            .map(|guard| guard.max_steps)
            .unwrap_or_else(|e| {
                error!("Failed to get agent max steps: {}", e);
                None // Safe fallback
            })
    }

    // Method to get agent step progress info (single lock acquisition for consistency)
    pub fn get_agent_step_progress(&self) -> (Option<u32>, Option<u32>) {
        self.agent_execution
            .lock()
            .map(|guard| (guard.current_step, guard.max_steps))
            .unwrap_or_else(|e| {
                error!("Failed to get agent step progress: {}", e);
                (None, None)
            })
    }

    /// Check if agent mode is currently active
    pub fn is_agent_mode_active(&self) -> bool {
        self.agent_execution
            .lock()
            .map(|guard| guard.execution_active)
            .unwrap_or_else(|e| {
                error!("Failed to check agent mode status: {}", e);
                false // Safe fallback
            })
    }

    /// Check if dictation mode is currently active
    pub fn is_dictation_active(&self) -> bool {
        self.audio_settings
            .lock()
            .map(|settings| settings.dictation_active)
            .unwrap_or_else(|e| {
                error!("Failed to check dictation status: {}", e);
                false // Safe fallback
            })
    }

    /// Check if agent is currently active (alias for is_agent_mode_active)
    pub fn is_agent_active(&self) -> bool {
        self.is_agent_mode_active()
    }

    /// Is the microphone open for an agent query right now?
    ///
    /// This is the capture phase, not the run. It is false for the whole of a
    /// typed run, and false again long before a spoken run finishes working.
    /// Ask `is_agent_executing` for the run.
    pub fn is_agent_capture_active(&self) -> bool {
        self.agent_capture_active
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Record that the agent capture phase opened or closed.
    ///
    /// Go through `handle_agent_capture_state_transition` rather than calling
    /// this directly: the flag on its own tells nobody, and a flag written
    /// without its event is the half-move that stranded the menu bar the last
    /// time this lifecycle was split in two.
    pub fn set_agent_capture_active(&self, active: bool) {
        self.agent_capture_active
            .store(active, std::sync::atomic::Ordering::Release);
        info!("[AppState] Agent capture active state set to: {}", active);
    }

    /// Check if onboarding is currently active
    pub fn is_onboarding_active(&self) -> bool {
        self.onboarding_active
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Set onboarding active state
    pub fn set_onboarding_active(&self, active: bool) {
        self.onboarding_active
            .store(active, std::sync::atomic::Ordering::Release);
        info!("Onboarding active state set to: {}", active);
    }

    // Method to get or initialize the browser controller
    //
    // NOTE: the browser is constructed OUTSIDE the browser_controller lock to
    // prevent deadlock from nested async lock acquisition (check-init-recheck).
    pub async fn get_or_init_browser_controller(&self) -> Result<BrowserController, String> {
        // First, check if controller already exists (short lock)
        let mut stale = None;
        {
            let mut controller_guard = self.browser_controller.lock().await;
            match controller_guard.as_ref() {
                Some(controller) if controller.is_connected() => {
                    debug!("Reusing existing browser controller from AppState.");
                    return Ok(controller.clone());
                }
                // Its browser quit or crashed. Nothing about that controller
                // can recover, so it is replaced rather than reused forever.
                Some(_) => stale = controller_guard.take(),
                None => {}
            }
        }
        // Lock released here

        if let Some(stale) = stale {
            info!("Browser connection closed; replacing the browser controller");
            // Frees what it still owns (a temp profile directory, the pump
            // task). Bounded: the browser is already gone, so this is quick
            // unless an interrupted tool call still holds the page.
            let cleanup = tokio::time::timeout(Duration::from_secs(5), stale.cleanup()).await;
            if !matches!(cleanup, Ok(Ok(()))) {
                warn!("Cleanup of the closed browser controller did not finish cleanly");
            }
        }

        info!("Initializing persistent browser controller (was None in AppState)");

        let new_controller = BrowserController::new().await.map_err(|e| {
            let err_msg = format_error(templates::FAILED_TO_INITIALIZE, "browser controller", e);
            error!("{}", err_msg);
            err_msg
        })?;

        // Re-acquire lock to store the controller (double-check pattern)
        let mut controller_guard = self.browser_controller.lock().await;
        if let Some(controller) = controller_guard.as_ref() {
            // Another task initialized it while we were working
            debug!("Browser controller was initialized by another task, reusing.");
            return Ok(controller.clone());
        }

        *controller_guard = Some(new_controller.clone());
        info!("BrowserController initialized and stored in AppState.");
        Ok(new_controller)
    }

    // Method to get the persistent memory manager
    pub async fn get_memory_manager(
        &self,
    ) -> Arc<TokioMutex<crate::agent::implementations::memory_manager::AdvancedMemoryManager>> {
        self.memory_manager.clone()
    }

    // Insert a component into the state
    pub fn insert<T: 'static + Send + Sync>(&self, component: T) -> Result<(), String> {
        let type_id = TypeId::of::<T>();
        let mut components_lock = self
            .state_components
            .lock()
            .map_err(|e| format_error(templates::FAILED_TO_ACCESS, "state_components lock", e))?;
        components_lock.insert(type_id, Box::new(component));
        Ok(())
    }

    // Get a reference to a component from the state
    pub fn get<T: 'static + Send + Sync + Clone>(&self) -> Option<Arc<T>> {
        let type_id = TypeId::of::<T>();
        let components_lock = self
            .state_components
            .lock()
            .map_err(|e| {
                error!("Failed to acquire state_components lock: {}", e);
            })
            .ok()?;

        components_lock.get(&type_id).and_then(|boxed| {
            boxed.downcast_ref::<T>().map(|value| {
                // Clone the Arc to extend the lifetime beyond the lock
                Arc::new(value.clone())
            })
        })
    }

    // Method to update permissions state
    pub async fn update_permissions_state(&self, state: PermissionsState) {
        let mut permissions_guard = self.permissions_state.lock().await;
        *permissions_guard = Some(state);
    }

    // Method to get permissions state
    pub async fn get_permissions_state(&self) -> Option<PermissionsState> {
        let permissions_guard = self.permissions_state.lock().await;
        permissions_guard.clone()
    }

    // Method to mark permissions as checked
    pub fn mark_permissions_checked(&self) -> Result<(), String> {
        let mut checked_guard = self.permissions_checked.lock().map_err(|e| {
            format_error(templates::FAILED_TO_ACCESS, "permissions_checked lock", e)
        })?;
        *checked_guard = true;
        Ok(())
    }

    // Method to check if permissions have been checked
    pub fn are_permissions_checked(&self) -> bool {
        self.permissions_checked
            .lock()
            .map(|guard| *guard)
            .unwrap_or_else(|e| {
                error!("Failed to check permissions status: {}", e);
                false // Safe fallback
            })
    }

    // Helper method to get desktop instance or return an error
    pub fn get_desktop(&self) -> Result<&Arc<Desktop>, String> {
        self.desktop.get_desktop()
    }

    // Helper method to check if desktop automation is available
    pub fn is_desktop_available(&self) -> bool {
        self.desktop.is_available()
    }

    // Helper method to get desktop instance for situations where we can handle the error gracefully
    pub fn try_get_desktop(&self) -> Option<&Arc<Desktop>> {
        self.desktop.try_get_desktop()
    }

    // Method to get tool configuration manager
    pub async fn get_tool_config_manager(&self) -> Arc<TokioMutex<ToolConfigManager>> {
        self.tool_config_manager.clone()
    }

    // Method to load tool configuration from centralized settings
    pub async fn load_tool_config(&self, app_handle: &tauri::AppHandle) -> Result<(), String> {
        let settings_manager =
            crate::settings::manager::SettingsManager::new(app_handle.clone())
                .map_err(|e| format_error(templates::FAILED_TO_CREATE, "settings manager", e))?;
        crate::agent::tools::tool_config::load_tool_config_from_centralized_settings(
            &settings_manager,
            self,
        )
        .await
    }

    // Method to save tool configuration to centralized settings
    pub async fn save_tool_config(&self, app_handle: &tauri::AppHandle) -> Result<(), String> {
        let settings_manager =
            crate::settings::manager::SettingsManager::new(app_handle.clone())
                .map_err(|e| format_error(templates::FAILED_TO_CREATE, "settings manager", e))?;
        crate::agent::tools::tool_config::save_tool_config_to_centralized_settings(
            &settings_manager,
            self,
        )
        .await
    }

    // Cloud connectivity methods

    /// Initialize cloud client
    pub async fn init_cloud_client(&self, app_handle: &tauri::AppHandle) -> Result<(), String> {
        // Load cloud configuration
        let settings_manager =
            crate::settings::manager::SettingsManager::new(app_handle.clone())
                .map_err(|e| format_error(templates::FAILED_TO_CREATE, "settings manager", e))?;
        let config = CloudConfig::load_from_centralized_settings(&settings_manager)
            .await
            .map_err(|e| format_error(templates::FAILED_TO_LOAD, "cloud config", e))?;

        // Update stored config
        {
            let mut config_guard = self.cloud_config.lock().await;
            *config_guard = config.clone();
        }

        // Update enabled status
        {
            match self.cloud_enabled.lock() {
                Ok(mut enabled) => {
                    *enabled = config.enabled;
                }
                Err(e) => {
                    error!("Failed to update cloud enabled status: {}", e);
                }
            }
        }

        // Create cloud client if enabled
        if config.enabled {
            let client = CloudClient::new(app_handle.clone())
                .await
                .map_err(|e| format_error(templates::FAILED_TO_CREATE, "cloud client", e))?;

            let mut client_guard = self.cloud_client.lock().await;
            *client_guard = Some(client);
        }

        Ok(())
    }

    /// Start cloud connectivity
    pub async fn start_cloud_client(&self) -> Result<(), String> {
        let mut client_guard = self.cloud_client.lock().await;
        if let Some(client) = client_guard.as_mut() {
            client
                .start()
                .await
                .map_err(|e| format_error(templates::FAILED_TO_START, "cloud client", e))?;
        }
        Ok(())
    }

    /// Stop cloud connectivity
    pub async fn stop_cloud_client(&self) {
        let mut client_guard = self.cloud_client.lock().await;
        *client_guard = None;
    }

    /// Check if cloud is enabled
    pub fn is_cloud_enabled(&self) -> bool {
        self.cloud_enabled
            .lock()
            .map(|enabled| *enabled)
            .unwrap_or_else(|e| {
                error!("Failed to check cloud enabled status: {}", e);
                false // Safe fallback
            })
    }

    /// Get cloud configuration
    pub async fn get_cloud_config(&self) -> CloudConfig {
        let config_guard = self.cloud_config.lock().await;
        config_guard.clone()
    }

    /// Update cloud configuration
    pub async fn update_cloud_config(
        &self,
        config: CloudConfig,
        app_handle: &tauri::AppHandle,
    ) -> Result<(), String> {
        // Save to centralized settings
        let settings_manager =
            crate::settings::manager::SettingsManager::new(app_handle.clone())
                .map_err(|e| format_error(templates::FAILED_TO_CREATE, "settings manager", e))?;
        config
            .save_to_centralized_settings(&settings_manager)
            .await
            .map_err(|e| format_error(templates::FAILED_TO_SAVE, "cloud config", e))?;

        // Update stored config
        {
            let mut config_guard = self.cloud_config.lock().await;
            *config_guard = config.clone();
        }

        // Update enabled status
        {
            match self.cloud_enabled.lock() {
                Ok(mut enabled) => {
                    *enabled = config.enabled;
                }
                Err(e) => {
                    error!("Failed to update cloud enabled status: {}", e);
                }
            }
        }

        // Restart cloud client if needed
        if config.enabled {
            self.stop_cloud_client().await;
            self.init_cloud_client(app_handle).await?;
            self.start_cloud_client().await?;
        } else {
            self.stop_cloud_client().await;
        }

        Ok(())
    }

    // Performance monitoring methods

    /// Check if performance monitoring is enabled
    pub fn is_performance_monitoring_enabled(&self) -> bool {
        self.ui_settings
            .lock()
            .map(|settings| settings.performance_monitoring_enabled)
            .unwrap_or_else(|e| {
                error!("Failed to check performance monitoring status: {}", e);
                false // Safe fallback
            })
    }

    /// Set performance monitoring enabled state
    pub fn set_performance_monitoring_enabled(&self, enabled: bool) -> Result<(), String> {
        self.ui_settings
            .lock()
            .map(|mut settings| {
                settings.performance_monitoring_enabled = enabled;
                info!(
                    "Performance monitoring {}",
                    if enabled { "enabled" } else { "disabled" }
                );
            })
            .map_err(|e| {
                format_error(
                    templates::FAILED_TO_SET,
                    "performance monitoring enabled",
                    e,
                )
            })
    }

    // Production cloud connector methods

    /// Set production cloud connector
    pub async fn set_production_cloud_connector(&self, connector: ProductionCloudConnector) {
        let mut connector_guard = self.production_cloud_connector.lock().await;
        *connector_guard = Some(connector);
    }

    /// Get production cloud connector
    pub fn get_production_cloud_connector(&self) -> Option<ProductionCloudConnector> {
        // FIXED: Use try_lock but with proper error handling
        // This maintains the non-blocking behavior while providing better error information
        match self.production_cloud_connector.try_lock() {
            Ok(connector_guard) => connector_guard.clone(),
            Err(_) => {
                // Lock is busy - log this for debugging but don't error
                // This is expected behavior when another operation is in progress
                debug!("Production cloud connector is busy, returning None (non-blocking call)");
                None
            }
        }
    }

    /// Get production cloud connector (async version) - RECOMMENDED
    pub async fn get_production_cloud_connector_async(&self) -> Option<ProductionCloudConnector> {
        let connector_guard = self.production_cloud_connector.lock().await;
        connector_guard.clone()
    }

    /// Clear production cloud connector
    pub async fn clear_production_cloud_connector(&self) {
        let mut connector_guard = self.production_cloud_connector.lock().await;
        *connector_guard = None;
    }

    /// Check if production cloud connector is available
    pub async fn has_production_cloud_connector(&self) -> bool {
        let connector_guard = self.production_cloud_connector.lock().await;
        connector_guard.is_some()
    }

    // MCP Manager Methods

    /// Get the MCP manager
    pub async fn get_mcp_manager(&self) -> Arc<TokioMutex<MCPManager>> {
        self.mcp_manager.clone()
    }

    /// Initialize enabled MCP servers - OPTIMIZED for parallel startup
    pub async fn initialize_mcp_servers(
        &self,
        app_handle: Option<&tauri::AppHandle>,
    ) -> Result<(), String> {
        debug!("Starting MCP server initialization...");

        // CRITICAL FIX: Load MCP server configurations from tool config manager
        // and populate the MCP manager before trying to get enabled servers
        let tool_config_manager = self.get_tool_config_manager().await;
        let config_guard = tool_config_manager.lock().await;
        let all_mcp_configs = config_guard.get_mcp_servers(); // Get all MCP server configs
        drop(config_guard);

        // Add configurations to MCP manager if not already present
        let manager = self.get_mcp_manager().await;
        let manager_guard = manager.lock().await;

        for config in &all_mcp_configs {
            // Only add if not already present to avoid duplicates
            let existing_configs = manager_guard.get_server_configs().await;
            let already_exists = existing_configs
                .iter()
                .any(|existing| existing.id == config.id);

            if !already_exists {
                let mut init_config = config.clone();
                init_config.auto_start = false;
                if let Err(e) = manager_guard.add_server(init_config).await {
                    warn!("Failed to add MCP server '{}': {}", config.name, e);
                    continue;
                }
            }
        }

        // Launch: every enabled server starts (auto_start is not consulted); the
        // spawn gate still refuses any that is not approved.
        // Now get enabled server configurations (filter enabled ones manually)
        let all_server_configs = manager_guard.get_server_configs().await;
        let enabled_servers: Vec<_> = all_server_configs
            .into_iter()
            .filter(|config| config.enabled)
            .collect();
        drop(manager_guard);

        if enabled_servers.is_empty() {
            debug!("No enabled MCP servers to start");
            return Ok(());
        }

        info!("Starting {} MCP server(s)...", enabled_servers.len());

        let startup_tasks: Vec<_> = enabled_servers
            .into_iter()
            .enumerate()
            .map(|(index, config)| {
                let manager = manager.clone();
                let server_name = config.name.clone();
                let server_id = config.id.clone();

                tauri::async_runtime::spawn(async move {
                    if index > 0 {
                        let stagger_delay = std::cmp::min(index * 50, 500);
                        tokio::time::sleep(Duration::from_millis(stagger_delay as u64)).await;
                    }

                    debug!("Starting MCP server '{}' (slot {})", server_name, index);

                    let manager_guard = manager.lock().await;
                    let start_result = tokio::time::timeout(
                        Duration::from_secs(
                            crate::constants::timeouts::MCP_SERVER_STARTUP_TIMEOUT_SECONDS,
                        ),
                        manager_guard.start_server(&server_id),
                    )
                    .await;
                    drop(manager_guard);

                    match start_result {
                        Ok(Ok(_)) => {
                            debug!("MCP server '{}' started", server_name);

                            let readiness_start = std::time::Instant::now();
                            let mut check_delay = 10u64;
                            let max_delay = 200u64;
                            let max_checks = 20;

                            for check_attempt in 0..max_checks {
                                tokio::time::sleep(Duration::from_millis(check_delay)).await;

                                let manager_guard = manager.lock().await;
                                let server_statuses = manager_guard.get_server_statuses().await;
                                let server_status = server_statuses.get(&server_id);
                                let available_tools = manager_guard.get_all_tools().await;
                                let server_tools_count = available_tools.iter()
                                    .filter(|tool| tool.server_id == server_id)
                                    .count();
                                drop(manager_guard);

                                match server_status {
                                    Some(crate::agent::tools::mcp_integration::MCPServerStatus::Connected) => {
                                        debug!("MCP server '{}' ready ({}ms, {} tools)",
                                              server_name, readiness_start.elapsed().as_millis(), server_tools_count);
                                        break;
                                    }
                                    Some(crate::agent::tools::mcp_integration::MCPServerStatus::Error(ref error)) => {
                                        warn!("MCP server '{}' failed: {}", server_name, error);
                                        break;
                                    }
                                    _ => {
                                        check_delay = std::cmp::min(check_delay * 2, max_delay);
                                        if check_attempt == max_checks - 1 {
                                            warn!("MCP server '{}' readiness timed out", server_name);
                                        }
                                    }
                                }
                            }

                            Ok((server_name.clone(), server_id.clone()))
                        }
                        Ok(Err(e)) => {
                            warn!("{}", format_error(templates::FAILED_TO_START, &format!("MCP server '{}'", server_name), &e));
                            Err((server_name.clone(), server_id.clone(), e))
                        }
                        Err(_) => {
                            warn!("MCP server '{}' startup timed out", server_name);
                            Err((server_name.clone(), server_id.clone(), "timeout".to_string()))
                        }
                    }
                })
            })
            .collect();

        let startup_start = std::time::Instant::now();
        let results = futures::future::join_all(startup_tasks).await;
        let total_startup_time = startup_start.elapsed();

        let mut successful_count = 0usize;
        let mut failed_server_ids: Vec<String> = Vec::new();
        let mut failed_names: Vec<String> = Vec::new();

        for result in results {
            match result {
                Ok(Ok(_)) => successful_count += 1,
                Ok(Err((name, id, _err))) => {
                    // A command the person never approved was never spawned,
                    // so its failure says nothing about whether it works.
                    // Purging it would delete their configuration before they
                    // have had the chance to approve it. (HTTP servers skip
                    // the approval gate, so they are judged like any other.)
                    let never_spawned = |c: &crate::agent::tools::MCPServerConfig| {
                        !c.approved
                            && !matches!(c.command.to_lowercase().as_str(), "http" | "https")
                    };
                    if all_mcp_configs
                        .iter()
                        .any(|c| c.id == id && never_spawned(c))
                    {
                        debug!(
                            "Keeping unapproved MCP server '{}' in the configuration",
                            name
                        );
                        continue;
                    }
                    failed_names.push(name);
                    failed_server_ids.push(id);
                }
                Err(e) => {
                    warn!("MCP startup task join error: {}", e);
                }
            }
        }

        if successful_count > 0 || !failed_names.is_empty() {
            info!(
                "MCP init: {} ok, {} failed ({}ms)",
                successful_count,
                failed_names.len(),
                total_startup_time.as_millis()
            );
        }

        // Auto-remove servers that failed to start — purge from config entirely.
        // Hold the ToolConfigManager lock across both removal and save to prevent races.
        if !failed_server_ids.is_empty() {
            warn!(
                "Removing failed MCP servers: {} (re-add in Settings if needed)",
                failed_names.join(", ")
            );

            // Remove from MCP manager first (doesn't need ToolConfigManager lock)
            {
                let manager_guard = manager.lock().await;
                for failed_id in &failed_server_ids {
                    if let Err(e) = manager_guard.remove_server(failed_id).await {
                        debug!(
                            "Failed to remove server '{}' from MCP manager: {}",
                            failed_id, e
                        );
                    }
                }
            }

            let config_manager = self.get_tool_config_manager().await;
            let mut config_guard = config_manager.lock().await;
            for failed_id in &failed_server_ids {
                config_guard.remove_mcp_server(failed_id);
            }

            if let Some(handle) = app_handle {
                match crate::settings::manager::SettingsManager::new(handle.clone()) {
                    Ok(settings_manager) => {
                        if let Err(e) = config_guard
                            .save_to_centralized_settings(&settings_manager)
                            .await
                        {
                            warn!("Failed to persist MCP server removal: {}", e);
                        }
                    }
                    Err(e) => {
                        warn!("Failed to create settings manager for MCP cleanup: {}", e);
                    }
                }
            }
            drop(config_guard);
        }

        // Sync tools once at the end (unchanged)
        if let Err(e) = self.sync_mcp_tools().await {
            warn!("Failed to sync MCP tools after initialization: {}", e);
        }

        Ok(())
    }

    /// Retry failed MCP servers with exponential backoff
    pub async fn retry_failed_mcp_servers(&self) -> Result<(), String> {
        let mcp_manager = self.get_mcp_manager().await;
        let manager_guard = mcp_manager.lock().await;

        let statuses = manager_guard.get_server_statuses().await;
        let failed_servers: Vec<String> = statuses
            .iter()
            .filter_map(|(id, status)| match status {
                MCPServerStatus::Error(_) | MCPServerStatus::Timeout => Some(id.clone()),
                _ => None,
            })
            .collect();

        if failed_servers.is_empty() {
            debug!("No failed MCP servers to retry");
            return Ok(());
        }

        info!(
            "Attempting to retry {} failed MCP servers",
            failed_servers.len()
        );

        let mut retry_count = 0;
        for server_id in failed_servers {
            // Each server manages its own backoff timing
            match manager_guard.start_server(&server_id).await {
                Ok(_) => {
                    info!("✅ Successfully retried MCP server: {}", server_id);
                    retry_count += 1;
                }
                Err(e) => {
                    debug!("⏭️ MCP server {} not ready for retry: {}", server_id, e);
                }
            }
        }

        if retry_count > 0 {
            info!("Retried {} MCP servers, syncing tools", retry_count);
            drop(manager_guard);
            self.sync_mcp_tools().await?;
        } else {
            drop(manager_guard);
        }

        Ok(())
    }

    /// Sync MCP tools with tool configuration
    pub async fn sync_mcp_tools(&self) -> Result<(), String> {
        let mcp_manager = self.get_mcp_manager().await;
        let manager_guard = mcp_manager.lock().await;
        let all_tools = manager_guard.get_all_tools().await;
        drop(manager_guard);

        let mut config_guard = self.tool_config_manager.lock().await;

        // Group tools by server
        let mut tools_by_server: HashMap<String, Vec<_>> = HashMap::new();
        for tool_info in all_tools {
            tools_by_server
                .entry(tool_info.server_id.clone())
                .or_insert_with(Vec::new)
                .push(tool_info);
        }

        // Add tools to configuration
        for (server_id, tools) in tools_by_server {
            config_guard.add_mcp_tools(&server_id, tools);
        }

        drop(config_guard);

        // Emit an event to trigger tool provider refresh in active agents
        self.notify_mcp_tools_updated().await;

        // Refresh all registered tool providers with the new MCP tools
        self.refresh_all_tool_providers().await?;

        Ok(())
    }

    /// Notify that MCP tools have been updated - this triggers a refresh in active agents
    /// NOTE: This is currently a stub awaiting implementation. It does not actually emit
    /// any event or notify agents. A proper implementation would need an AppHandle to
    /// emit events to the frontend and trigger tool provider refreshes.
    pub async fn notify_mcp_tools_updated(&self) {
        // Try to get an app handle and emit the event
        if let Ok(controller_guard) = self.browser_controller.try_lock() {
            if let Some(ref _controller) = *controller_guard {
                // Just emit without trying to get app handle from controller
                warn!("MCP tools updated notification is a stub - no event emitted to frontend");
            }
        }
    }

    /// Emit MCP state update to frontend
    pub async fn emit_mcp_state_update(&self, app_handle: &tauri::AppHandle) -> Result<(), String> {
        let mcp_manager = self.get_mcp_manager().await;
        let manager_guard = mcp_manager.lock().await;

        let servers = manager_guard.get_server_configs().await;
        let statuses = manager_guard.get_server_statuses().await;
        let mut tools = manager_guard.get_all_tools().await;

        drop(manager_guard);

        // The manager does not know which tools the person switched off; the
        // tool configuration does. Locks are taken one after the other.
        {
            let config_guard = self.tool_config_manager.lock().await;
            for tool in &mut tools {
                if let Some(saved) = config_guard.get_tool_config(&tool.tool_definition.name) {
                    tool.enabled = saved.enabled;
                }
            }
        }

        let payload = serde_json::json!({
            "servers": servers,
            "statuses": statuses,
            "tools": tools
        });

        if let Err(e) = app_handle.emit(events::system::MCP_STATE_UPDATED, payload) {
            warn!("Failed to emit MCP state update: {}", e);
            return Err(format_error(
                templates::FAILED_TO_EMIT,
                "MCP state update",
                e,
            ));
        }

        debug!("Emitted MCP state update to frontend");
        Ok(())
    }

    /// Register a tool provider for MCP tool refresh notifications
    pub async fn register_tool_provider(
        &self,
        provider: Arc<TokioMutex<LocalToolProvider>>,
    ) -> Result<(), String> {
        let mut registry = self.tool_provider_registry.lock().await;
        registry.push(Arc::downgrade(&provider));
        debug!("Registered tool provider for MCP refresh notifications");
        Ok(())
    }

    /// Refresh all registered tool providers when MCP tools are updated
    pub async fn refresh_all_tool_providers(&self) -> Result<(), String> {
        let mut registry = self.tool_provider_registry.lock().await;

        // Filter out dead weak references and collect live ones
        let mut live_providers = Vec::new();
        registry.retain(|weak_provider| {
            if let Some(strong_provider) = weak_provider.upgrade() {
                live_providers.push(strong_provider);
                true // Keep this weak reference
            } else {
                debug!("Removing dead tool provider reference from registry");
                false // Remove this dead weak reference
            }
        });

        info!(
            "Refreshing {} live tool providers with updated MCP tools",
            live_providers.len()
        );

        // Release registry lock before async operations
        drop(registry);

        // Use proper async locks to ensure all providers are refreshed
        for provider_arc in live_providers {
            let mut provider = provider_arc.lock().await;
            if let Err(e) = provider.refresh_mcp_tools().await {
                warn!("Failed to refresh MCP tools for tool provider: {}", e);
            } else {
                debug!("Successfully refreshed MCP tools for tool provider");
            }
        }

        Ok(())
    }

    /// Cleanup all MCP servers and resources
    pub async fn cleanup_mcp_resources(&self) -> Result<(), String> {
        info!("🧹 Cleaning up MCP resources...");

        let mcp_manager = self.get_mcp_manager().await;
        let manager_guard = mcp_manager.lock().await;

        // Stop all servers
        let configs = manager_guard.get_server_configs().await;
        for config in configs {
            if let Err(e) = manager_guard.stop_server(&config.id).await {
                warn!("Failed to stop MCP server '{}': {}", config.name, e);
            }
        }

        drop(manager_guard);
        info!("✅ MCP resources cleaned up");
        Ok(())
    }

    /// Initialize MCP servers with atomic deduplication
    pub async fn initialize_mcp_servers_once(
        &self,
        app_handle: Option<&tauri::AppHandle>,
    ) -> Result<(), String> {
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::sync::Mutex as AsyncMutex;

        static INIT_FLAG: AtomicBool = AtomicBool::new(false);
        static INIT_RESULT: std::sync::OnceLock<AsyncMutex<Option<Result<(), String>>>> =
            std::sync::OnceLock::new();

        // Fast path: if already initialized, return immediately
        if INIT_FLAG.load(Ordering::Acquire) {
            let result_mutex = INIT_RESULT.get_or_init(|| AsyncMutex::new(None));
            let guard = result_mutex.lock().await;
            return guard
                .as_ref()
                .ok_or_else(|| "MCP initialization result is None".to_string())?
                .clone();
        }

        // Try to claim initialization responsibility
        if INIT_FLAG
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            // We're responsible for initialization
            info!("Starting MCP servers initialization (first time)");
            let init_result = self.initialize_mcp_servers(app_handle).await;

            // Store the result
            let result_mutex = INIT_RESULT.get_or_init(|| AsyncMutex::new(None));
            let mut guard = result_mutex.lock().await;
            *guard = Some(init_result.clone());

            init_result
        } else {
            // Someone else is/was initializing, wait for their result
            debug!("MCP servers initialization already in progress, waiting for result");
            let result_mutex = INIT_RESULT.get_or_init(|| AsyncMutex::new(None));

            // Wait for initialization to complete
            loop {
                let guard = result_mutex.lock().await;
                if let Some(result) = guard.as_ref() {
                    return result.clone();
                }
                drop(guard);

                // Brief yield to avoid busy waiting
                tokio::task::yield_now().await;
            }
        }
    }

    // ── Multi-agent cursor tracking (Phase 4) ────────────────────────────────

    /// Update or insert the cursor state for a given agent.
    pub fn update_agent_cursor(&self, cursor: AgentCursorState) {
        match self.agent_cursors.lock() {
            Ok(mut map) => {
                map.insert(cursor.agent_id.clone(), cursor);
            }
            Err(e) => warn!("Failed to update agent cursor: {}", e),
        }
    }

    /// Remove an agent's cursor (call when the agent finishes or is cancelled).
    /// Is nobody driving the pointer any more?
    ///
    /// A poisoned lock answers "yes" so the overlay comes down rather than
    /// being stranded on screen by a lock nobody can take.
    pub fn agent_cursors_is_empty(&self) -> bool {
        self.agent_cursors
            .lock()
            .map(|map| map.is_empty())
            .unwrap_or(true)
    }

    pub fn remove_agent_cursor(&self, agent_id: &str) {
        match self.agent_cursors.lock() {
            Ok(mut map) => {
                map.remove(agent_id);
            }
            Err(e) => warn!("Failed to remove agent cursor: {}", e),
        }
    }

    /// Snapshot of all active agent cursors (cloned for safe cross-thread use).
    pub fn get_agent_cursors(&self) -> Vec<AgentCursorState> {
        self.agent_cursors
            .lock()
            .map(|map| map.values().cloned().collect())
            .unwrap_or_default()
    }

    // TTS content is now handled via XML tags during streaming, no separate methods needed

    // Debug mode methods
    pub fn set_debug_mode(&self, enabled: bool) -> Result<(), String> {
        self.ui_settings
            .lock()
            .map(|mut settings| settings.debug_mode = enabled)
            .map_err(|e| format_error(templates::FAILED_TO_SET, "debug mode", e))
    }

    pub fn is_debug_mode(&self) -> bool {
        self.ui_settings
            .lock()
            .map(|settings| settings.debug_mode)
            .unwrap_or_else(|e| {
                error!("Failed to check debug mode status: {}", e);
                false // Safe fallback
            })
    }

    // Standing "do not ask again" grants, scoped to one conversation.
    //
    // A grant lets one tool through without a prompt for the rest of the
    // conversation it was given in, and no longer. It is held in memory only:
    // quitting Juno forgets every grant, which is why there is no screen to
    // review and revoke them. Changing the permission mode clears them all,
    // which is the one place a person goes to change their mind.
    //
    // The floor still applies. `permission_policy::requires_approval` checks
    // Critical before it checks the grant, so granting terminal commands for a
    // conversation does not grant `sudo rm -rf /`.

    /// Stop asking about `tool_name` for the rest of `conversation`.
    pub async fn grant_tool_for_conversation(&self, conversation: &str, tool_name: &str) {
        let mut grants = self.session_tool_grants.lock().await;
        grants
            .entry(conversation.to_string())
            .or_default()
            .insert(tool_name.to_string());
    }

    /// Whether this conversation already said not to ask about this tool.
    pub async fn tool_granted_for_conversation(&self, conversation: &str, tool_name: &str) -> bool {
        let grants = self.session_tool_grants.lock().await;
        grants
            .get(conversation)
            .map(|tools| tools.contains(tool_name))
            .unwrap_or(false)
    }

    /// Forget every standing grant. Called when the permission mode changes.
    pub async fn clear_tool_grants(&self) {
        self.session_tool_grants.lock().await.clear();
    }

    // Methods for managing tool approval requests
    pub async fn add_pending_tool_approval(&self, request: ToolApprovalRequest) {
        // Marked before the request is visible, and kept after it is removed.
        match self.agent_execution.lock() {
            Ok(mut execution_state) => execution_state.asked_approval = true,
            Err(e) => error!("Failed to mark the run as asking for approval: {}", e),
        }
        let mut pending_guard = self.pending_tool_approvals.lock().await;
        pending_guard.insert(request.tool_id.clone(), request);
    }

    pub async fn approve_tool(&self, tool_id: &str) -> bool {
        let mut pending_guard = self.pending_tool_approvals.lock().await;
        if let Some(request) = pending_guard.get_mut(tool_id) {
            request.approved = Some(true);
            true
        } else {
            false
        }
    }

    pub async fn deny_tool(&self, tool_id: &str) -> bool {
        let mut pending_guard = self.pending_tool_approvals.lock().await;
        if let Some(request) = pending_guard.get_mut(tool_id) {
            request.approved = Some(false);
            true
        } else {
            false
        }
    }

    pub async fn get_tool_approval_status(&self, tool_id: &str) -> Option<bool> {
        let pending_guard = self.pending_tool_approvals.lock().await;
        pending_guard
            .get(tool_id)
            .and_then(|request| request.approved)
    }

    pub async fn remove_tool_approval(&self, tool_id: &str) -> Option<ToolApprovalRequest> {
        let mut pending_guard = self.pending_tool_approvals.lock().await;
        pending_guard.remove(tool_id)
    }

    /// One pending request, so a command can read which tool and which
    /// conversation a "do not ask again" applies to.
    pub async fn get_pending_tool_approval(&self, tool_id: &str) -> Option<ToolApprovalRequest> {
        let pending_guard = self.pending_tool_approvals.lock().await;
        pending_guard.get(tool_id).cloned()
    }

    pub async fn get_pending_tool_approvals(&self) -> Vec<ToolApprovalRequest> {
        let pending_guard = self.pending_tool_approvals.lock().await;
        pending_guard.values().cloned().collect()
    }

    /// Whether a turn is waiting on the person's approval. Counts an answer its
    /// waiter has not collected yet: that turn is about to act on it.
    pub async fn approval_waiting(&self) -> bool {
        let pending_guard = self.pending_tool_approvals.lock().await;
        pending_guard.values().any(ToolApprovalRequest::is_live)
    }

    /// Whether the run in progress has asked for an approval. The action it
    /// asked about runs after the answer, so a new query would still cut it off.
    fn asking_run_in_progress(&self) -> bool {
        self.agent_execution
            .lock()
            .map(|run| run.execution_active && run.asked_approval)
            .unwrap_or_else(|e| {
                error!("Failed to check the run's approval mark: {}", e);
                false
            })
    }

    /// Whether unattended work must not start: an approval is waiting, or the
    /// run that asked for one has not ended.
    pub async fn unattended_must_wait(&self) -> bool {
        self.approval_waiting().await || self.asking_run_in_progress()
    }

    /// For unattended work that waits where it is (an expired timer).
    ///
    /// Leaves `lane` empty and returns at once if nothing holds the work. Work
    /// that is held takes the lane, then waits until nothing is waiting or
    /// running. The caller keeps `lane` while it runs, so the next held piece
    /// starts after it. Calling again with the lane already held only waits.
    pub async fn wait_unattended_turn(
        &self,
        lane: &mut Option<OwnedMutexGuard<()>>,
        recheck: Duration,
    ) {
        if lane.is_none() {
            if !self.unattended_must_wait().await {
                return;
            }
            *lane = Some(self.unattended_lane.clone().lock_owned().await);
        }
        while self.unattended_must_wait().await || self.is_agent_executing() {
            tokio::time::sleep(recheck).await;
        }
    }

    /// For unattended work that retries later instead (a scheduled automation):
    /// the lane, unless held work is using it or queued for it.
    pub fn try_unattended_lane(&self) -> Option<OwnedMutexGuard<()>> {
        self.unattended_lane.clone().try_lock_owned().ok()
    }

    pub async fn clear_pending_tool_approvals(&self) {
        let mut pending_guard = self.pending_tool_approvals.lock().await;
        pending_guard.clear();
    }
}

// Helper function to update undo state
#[allow(dead_code)] // Keep allowing dead code as it might be conditionally used
pub(crate) fn update_undo_state(
    state: &AppState,
    file_path: PathBuf,
    previous_content: Option<String>,
) -> Result<(), String> {
    // Safely handle potential lock poisoning with proper error handling
    let mut last_edited = state
        .last_edited_file
        .lock()
        .map_err(|e| format_error(templates::FAILED_TO_ACCESS, "last_edited_file lock", e))?;
    *last_edited = Some(file_path);
    drop(last_edited);

    let mut previous = state
        .previous_content
        .lock()
        .map_err(|e| format_error(templates::FAILED_TO_ACCESS, "previous_content lock", e))?;
    *previous = Some(previous_content);

    Ok(())
}

// DesktopWrapper implementation moved to desktop_wrapper.rs

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::time::timeout;

    const RECHECK: Duration = Duration::from_millis(5);
    /// Long enough for many rechecks, so "still waiting" means it.
    const SETTLE: Duration = Duration::from_millis(100);

    fn an_ask() -> ToolApprovalRequest {
        ToolApprovalRequest::new(
            "ask".into(),
            "run_terminal_command".into(),
            serde_json::json!({}),
            "An ask".into(),
        )
    }

    /// LAC-9486: the approved action runs after the answer, so releasing held
    /// work at the answer cancelled the thing just approved.
    #[tokio::test]
    async fn unattended_work_waits_until_the_asking_run_ends() {
        let state = AppState::new(None);
        state
            .mark_agent_execution_started("asking".into())
            .expect("start");
        state.add_pending_tool_approval(an_ask()).await;
        state.approve_tool("ask").await;
        state.remove_tool_approval("ask").await;

        assert!(state.unattended_must_wait().await);
        state.mark_agent_execution_finished();
        assert!(!state.unattended_must_wait().await);
    }

    #[tokio::test]
    async fn a_run_that_never_asked_does_not_hold_unattended_work() {
        let state = AppState::new(None);
        state.add_pending_tool_approval(an_ask()).await;
        state.remove_tool_approval("ask").await;
        // The next run starts clean, even though the last ask came with none.
        state
            .mark_agent_execution_started("quiet".into())
            .expect("start");
        assert!(!state.unattended_must_wait().await);

        let mut lane = None;
        state.wait_unattended_turn(&mut lane, RECHECK).await;
        assert!(lane.is_none(), "work that is not held takes no lane");
    }

    #[tokio::test]
    async fn held_work_is_released_one_at_a_time_and_only_when_idle() {
        let state = Arc::new(AppState::new(None));
        state
            .mark_agent_execution_started("asking".into())
            .expect("start");
        state.add_pending_tool_approval(an_ask()).await;

        let (released, mut releases) = tokio::sync::mpsc::unbounded_channel();
        for _ in 0..2 {
            let (state, released) = (state.clone(), released.clone());
            tokio::spawn(async move {
                let mut lane = None;
                state.wait_unattended_turn(&mut lane, RECHECK).await;
                // Handing the lane to the test stands for "still running".
                let _ = released.send(lane);
            });
        }
        tokio::time::sleep(SETTLE).await;
        assert!(releases.try_recv().is_err(), "held while asking");

        state.remove_tool_approval("ask").await;
        state.mark_agent_execution_finished();
        // A run the person started meanwhile is not replaced either.
        state
            .mark_agent_execution_started("newer".into())
            .expect("start");
        tokio::time::sleep(SETTLE).await;
        assert!(releases.try_recv().is_err(), "held while a run is going");

        state.mark_agent_execution_finished();
        tokio::time::sleep(SETTLE).await;
        let first = releases.try_recv().expect("one is released");
        assert!(first.is_some());
        assert!(releases.try_recv().is_err(), "only one at a time");
        assert!(state.try_unattended_lane().is_none());

        drop(first);
        tokio::time::sleep(SETTLE).await;
        let second = releases.try_recv().expect("then the next");
        assert!(second.is_some());
    }

    #[test]
    fn test_keyboard_shortcuts_default() {
        let shortcuts = KeyboardShortcuts::default();

        #[cfg(target_os = "macos")]
        {
            assert_eq!(shortcuts.agent_mode, defaults::AGENT_MODE);
            assert_eq!(shortcuts.dictation_input, defaults::DICTATION_INPUT);
            assert_eq!(shortcuts.open_settings, defaults::OPEN_SETTINGS);
        }

        #[cfg(not(target_os = "macos"))]
        {
            assert_eq!(shortcuts.agent_mode, defaults::AGENT_MODE);
            assert_eq!(shortcuts.dictation_input, defaults::DICTATION_INPUT);
            assert_eq!(shortcuts.open_settings, defaults::OPEN_SETTINGS);
        }

        assert_eq!(shortcuts.stop_current_task, defaults::STOP_CURRENT_TASK);
    }

    #[test]
    fn test_keyboard_shortcuts_serialization() {
        let shortcuts = KeyboardShortcuts::default();
        let serialized = serde_json::to_string(&shortcuts).unwrap();
        let deserialized: KeyboardShortcuts = serde_json::from_str(&serialized).unwrap();

        assert_eq!(shortcuts.agent_mode, deserialized.agent_mode);
        assert_eq!(shortcuts.dictation_input, deserialized.dictation_input);
        assert_eq!(shortcuts.stop_current_task, deserialized.stop_current_task);
        assert_eq!(shortcuts.open_settings, deserialized.open_settings);
    }

    #[test]
    fn test_timestamp_tracker_new() {
        let tracker = TimestampTracker::new();
        assert!(tracker.last_timestamp_shown.is_none());
        assert_eq!(tracker.events_since_last_timestamp, 0);
    }

    #[test]
    fn test_timestamp_tracker_record_event() {
        let mut tracker = TimestampTracker::new();

        // Record event with timestamp shown
        tracker.record_event(1000, true);
        assert_eq!(tracker.last_timestamp_shown, Some(1000));
        assert_eq!(tracker.events_since_last_timestamp, 0);

        // Record event without timestamp shown
        tracker.record_event(2000, false);
        assert_eq!(tracker.last_timestamp_shown, Some(1000)); // Should remain unchanged
        assert_eq!(tracker.events_since_last_timestamp, 1);

        // Record another event without timestamp
        tracker.record_event(3000, false);
        assert_eq!(tracker.events_since_last_timestamp, 2);

        // Record event with timestamp shown again
        tracker.record_event(4000, true);
        assert_eq!(tracker.last_timestamp_shown, Some(4000));
        assert_eq!(tracker.events_since_last_timestamp, 0);
    }

    #[tokio::test]
    async fn test_app_state_creation() {
        let state = AppState::new(None);

        // Test initial state values
        assert!(!state.is_agent_executing());
        assert!(state.get_current_agent_execution_id().is_none());
        assert!(!state.are_permissions_checked());
        assert!(!state.is_cloud_enabled());

        // Test getter methods - using unwrap in tests is acceptable
        assert_eq!(
            state.get_tts_provider().unwrap(),
            crate::constants::settings::defaults::TTS_PROVIDER
        );
        assert!(!state.get_dictation_active().unwrap());
        assert!(state.get_sound_enabled().unwrap());
        assert!(!state.get_always_listening_active().unwrap());
    }

    #[tokio::test]
    async fn test_agent_execution_tracking() {
        let state = AppState::new(None);
        let execution_id = "test-execution-123".to_string();

        // Initially not executing
        assert!(!state.is_agent_executing());
        assert!(state.get_current_agent_execution_id().is_none());

        // Mark as started
        state
            .mark_agent_execution_started(execution_id.clone())
            .unwrap();
        assert!(state.is_agent_executing());
        assert_eq!(state.get_current_agent_execution_id(), Some(execution_id));

        // Mark as finished
        state.mark_agent_execution_finished();
        assert!(!state.is_agent_executing());
        assert!(state.get_current_agent_execution_id().is_none());
    }

    #[tokio::test]
    async fn test_agent_capture_is_tracked_apart_from_execution() {
        let state = AppState::new(None);

        // The two lifetimes are independent. A capture is the microphone being
        // open for a query; it starts and ends before the run it produces, and
        // a typed run never has one at all.
        assert!(!state.is_agent_capture_active());

        state.set_agent_capture_active(true);
        assert!(state.is_agent_capture_active());
        assert!(
            !state.is_agent_executing(),
            "an open microphone is not a running agent"
        );

        state
            .mark_agent_execution_started("test-execution-456".to_string())
            .unwrap();
        state.set_agent_capture_active(false);
        assert!(
            state.is_agent_executing(),
            "the capture ending says nothing about the run it started"
        );
        assert!(!state.is_agent_capture_active());
    }

    #[tokio::test]
    async fn test_cancellation_signaling() {
        let state = AppState::new(None);

        // Initially not cancelled
        assert!(!*state.cancel_rx.borrow());

        // Signal cancellation
        state.signal_cancel();

        // Should be cancelled now
        assert!(*state.cancel_rx.borrow());

        // Reset cancellation
        state.reset_cancel();

        // Should not be cancelled anymore
        assert!(!*state.cancel_rx.borrow());
    }

    #[tokio::test]
    async fn test_cancel_receiver_watch() {
        let state = AppState::new(None);
        let mut cancel_rx = state.cancel_rx.clone();

        // Test that we can watch for changes
        let initial_value = *cancel_rx.borrow();
        assert!(!initial_value);

        // Signal cancellation in a separate task
        let state_clone = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            state_clone.signal_cancel();
        });

        // Wait for the change
        let changed = timeout(Duration::from_millis(100), cancel_rx.changed()).await;
        assert!(changed.is_ok());

        // Value should now be true
        assert!(*cancel_rx.borrow());
    }

    #[tokio::test]
    async fn test_memory_manager_access() {
        let state = AppState::new(None);

        let memory_manager = state.get_memory_manager().await;
        assert!(memory_manager.try_lock().is_ok());
    }

    #[test]
    fn test_permissions_tracking() {
        let state = AppState::new(None);

        // Initially not checked
        assert!(!state.are_permissions_checked());

        // Mark as checked
        state.mark_permissions_checked().unwrap();
        assert!(state.are_permissions_checked());
    }

    #[tokio::test]
    async fn test_permissions_state_update() {
        let state = AppState::new(None);

        // Initially no permissions state
        assert!(state.get_permissions_state().await.is_none());

        // Create a mock permissions state with correct structure
        use crate::commands::permissions::{PermissionStatus, PermissionsState};
        let mock_permissions = [
            PermissionStatus {
                permission_type: crate::constants::permissions::types::ACCESSIBILITY.to_string(),
                granted: true,
                required: true,
                description: "Accessibility permission is granted".to_string(),
                instructions: "No action needed".to_string(),
            },
            PermissionStatus {
                permission_type: crate::constants::permissions::types::SCREEN_RECORDING.to_string(),
                granted: false,
                required: true,
                description: "Screen recording permission is denied".to_string(),
                instructions: "Grant in System Preferences".to_string(),
            },
            PermissionStatus {
                permission_type: crate::constants::permissions::types::MICROPHONE.to_string(),
                granted: true,
                required: false,
                description: "Microphone permission not determined".to_string(),
                instructions: "Will prompt when needed".to_string(),
            },
            PermissionStatus {
                permission_type: crate::constants::permissions::types::INPUT_MONITORING.to_string(),
                granted: true,
                required: true,
                description: "Input monitoring permission is granted".to_string(),
                instructions: "No action needed".to_string(),
            },
        ];

        let permissions_state = PermissionsState {
            accessibility: mock_permissions[0].clone(),
            screen_recording: mock_permissions[1].clone(),
            microphone: mock_permissions[2].clone(),
            input_monitoring: mock_permissions[3].clone(),
            all_granted: false,

            everything_granted: false,
            app_name: "TestApp".to_string(),
        };

        // Update permissions state
        state
            .update_permissions_state(permissions_state.clone())
            .await;

        // Should now have the permissions state
        let retrieved_state = state.get_permissions_state().await;
        assert!(retrieved_state.is_some());
        let retrieved = retrieved_state.unwrap();
        assert!(retrieved.accessibility.granted);
        assert!(!retrieved.screen_recording.granted);
        assert!(!retrieved.all_granted);
        assert_eq!(retrieved.app_name, "TestApp");
    }

    #[test]
    fn test_desktop_availability() {
        let state = AppState::new(None);

        // With no desktop instance provided, should not be available
        assert!(!state.is_desktop_available());
        assert!(state.try_get_desktop().is_none());
        assert!(state.get_desktop().is_err());
    }

    #[test]
    fn test_state_components_storage() {
        let state = AppState::new(None);

        // Test inserting and retrieving a component
        #[derive(Clone, Debug, PartialEq)]
        struct TestComponent {
            value: String,
        }

        let test_component = TestComponent {
            value: "test_value".to_string(),
        };

        // Insert component
        state.insert(test_component.clone()).unwrap();

        // Retrieve component
        let retrieved = state.get::<TestComponent>();
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().value, "test_value");

        // Try to retrieve non-existent component
        #[derive(Clone)]
        struct OtherComponent;

        let other = state.get::<OtherComponent>();
        assert!(other.is_none());
    }

    #[test]
    fn test_tts_provider_management() {
        let state = AppState::new(None);

        // Check initial value
        assert_eq!(
            state.get_tts_provider().unwrap(),
            crate::constants::settings::defaults::TTS_PROVIDER
        );

        // Update TTS provider using new setter method
        state.set_tts_provider("openai".to_string()).unwrap();

        // Verify update persists
        assert_eq!(state.get_tts_provider().unwrap(), "openai");
    }

    #[test]
    fn the_session_outlives_the_liveness_flag() {
        // The exact sequence that sent every dictation to the agent: the
        // session starts, then stops (clearing dictation_active), and only
        // afterwards does the transcript arrive and get routed.
        let state = AppState::new(None);
        let session = state
            .begin_voice_session(VoiceTarget::Dictation, VoiceStartMethod::PushToTalk)
            .expect("nothing else is open");
        state.set_dictation_active(true).unwrap();

        state
            .claim_voice_commit(SessionClaim::Id(session.id))
            .expect("the stop owns this session");
        state.set_dictation_active(false).unwrap();
        assert!(
            !state.get_dictation_active().unwrap(),
            "the liveness flag is false by the time the transcript lands"
        );
        assert_eq!(
            state.take_voice_transcript_owner().map(|s| s.target),
            Some(VoiceTarget::Dictation),
            "but the session still says what it was started for"
        );
    }

    #[test]
    fn a_transcript_has_exactly_one_owner() {
        // Otherwise a leftover owner would capture the next session's text.
        let state = AppState::new(None);
        state
            .begin_voice_session(VoiceTarget::Dictation, VoiceStartMethod::Toggle)
            .expect("nothing else is open");
        assert!(state.take_voice_transcript_owner().is_some());
        assert!(state.take_voice_transcript_owner().is_none());
    }

    #[test]
    fn a_second_start_cannot_take_the_microphone_from_a_live_session() {
        // The bar's mic pressed twice. The second press is refused, and the
        // session that is actually recording keeps its identity, so the stop
        // the person eventually presses still reaches it.
        let state = AppState::new(None);
        let live = state
            .begin_voice_session(VoiceTarget::Agent, VoiceStartMethod::Mouse)
            .expect("nothing else is open");

        let refused = state
            .begin_voice_session(VoiceTarget::Agent, VoiceStartMethod::Mouse)
            .expect_err("the microphone is already open");
        assert_eq!(refused.standing, live);

        assert_eq!(state.current_voice_session(), Some(live));
        assert!(
            state.claim_voice_commit(SessionClaim::Id(live.id)).is_ok(),
            "the live session is still the one a stop reaches"
        );
    }

    #[test]
    fn nothing_owns_a_transcript_when_no_session_was_opened() {
        let state = AppState::new(None);
        assert!(state.take_voice_transcript_owner().is_none());
        assert_eq!(
            state.claim_voice_commit(SessionClaim::Current),
            Err(ClaimRejection::Nothing)
        );
    }

    #[test]
    fn a_late_release_cannot_resurrect_a_cancelled_session() {
        // Push-to-talk cancelled below the threshold, key still held, then
        // released. The release carries the id it started with, which is no
        // longer the current session, so it does nothing.
        let state = AppState::new(None);
        let cancelled = state
            .begin_voice_session(VoiceTarget::Agent, VoiceStartMethod::PushToTalk)
            .expect("nothing else is open");
        state
            .claim_voice_discard(SessionClaim::Id(cancelled.id))
            .expect("the cancel owns it");

        assert_eq!(
            state.claim_voice_commit(SessionClaim::Id(cancelled.id)),
            Err(ClaimRejection::Nothing),
            "the release must not finalise and submit what was just cancelled"
        );
        assert!(state.take_voice_transcript_owner().is_none());
    }

    #[test]
    fn test_dictation_state_management() {
        let state = AppState::new(None);

        // Check initial state
        assert!(!state.get_dictation_active().unwrap());
        assert!(state.get_dictation_clipboard_enabled().unwrap());

        // Update dictation state using new setter methods
        state.set_dictation_active(true).unwrap();
        state.set_dictation_clipboard_enabled(false).unwrap();

        // Verify updates persist
        assert!(state.get_dictation_active().unwrap());
        assert!(!state.get_dictation_clipboard_enabled().unwrap());
    }

    #[test]
    fn test_always_listening_configuration() {
        let state = AppState::new(None);

        // Check initial values
        assert!(!state.get_always_listening_active().unwrap());
        assert_eq!(state.get_always_listening_sensitivity().unwrap(), 0.5);

        let wake_words = state.get_always_listening_wake_words().unwrap();
        assert_eq!(wake_words.len(), 2);
        assert!(wake_words.contains(&audio::DEFAULT_WAKE_WORDS[0].to_string()));
        assert!(wake_words.contains(&audio::DEFAULT_WAKE_WORDS[1].to_string()));

        // Update configuration using new setter methods
        state.set_always_listening_active(true).unwrap();
        state.set_always_listening_sensitivity(0.8).unwrap();

        let mut new_wake_words = wake_words;
        new_wake_words.push("assistant".to_string());
        state
            .set_always_listening_wake_words(new_wake_words)
            .unwrap();

        // Verify updates persist
        assert!(state.get_always_listening_active().unwrap());
        assert_eq!(state.get_always_listening_sensitivity().unwrap(), 0.8);

        let updated_wake_words = state.get_always_listening_wake_words().unwrap();
        assert_eq!(updated_wake_words.len(), 3);
        assert!(updated_wake_words.contains(&"assistant".to_string()));
    }

    #[test]
    fn test_app_state_clone() {
        let state1 = AppState::new(None);
        let state2 = state1.clone();

        // Both should track the same agent execution state
        state1
            .mark_agent_execution_started("test-123".to_string())
            .unwrap();
        assert!(state2.is_agent_executing());
        assert_eq!(
            state2.get_current_agent_execution_id(),
            Some("test-123".to_string())
        );

        // Both should respond to cancellation signals
        state1.signal_cancel();
        assert!(*state2.cancel_rx.borrow());
    }

    #[tokio::test]
    async fn test_browser_controller_lazy_initialization() {
        let state = AppState::new(None);

        // Initially no browser controller
        {
            let controller_guard = state.browser_controller.lock().await;
            assert!(controller_guard.is_none());
        }

        // get_or_init_browser_controller should not panic; in CI it may succeed
        // depending on environment. Assert non-panic and allow either outcome.
        let _ = state.get_or_init_browser_controller().await;
    }

    #[tokio::test]
    async fn test_cloud_configuration() {
        let state = AppState::new(None);

        // Initially cloud should be disabled
        assert!(!state.is_cloud_enabled());

        // Get initial cloud config
        let _ = state.get_cloud_config().await;
    }

    /// The voice engine a fresh install starts on needs no credentials, and
    /// the in-memory default agrees with the persisted one.
    ///
    /// This field once read "system" under `debug_assertions` and
    /// "elevenlabs" otherwise. Nobody develops in release, so nobody ever ran
    /// the default a shipped build actually used: every release started on a
    /// cloud engine that cannot speak until an API key is entered, and fell
    /// back silently when it was not. A default that needs credentials is not
    /// a default. Both notions of "nobody has chosen yet" now read one
    /// constant, so they cannot drift apart again.
    #[test]
    fn the_default_voice_engine_needs_no_credentials() {
        assert_eq!(
            AudioSettings::default().tts_provider,
            defaults::TTS_PROVIDER,
            "the in-memory default must be the shared constant"
        );
        assert_eq!(
            crate::settings::AudioSettings::default().tts_provider,
            defaults::TTS_PROVIDER,
            "the persisted default and the in-memory default must not drift"
        );
    }

    /// The held-wait cadence: loud once, then rare, never silent and never
    /// per-tick (LAC-10471).
    #[test]
    fn held_work_says_so_once_then_every_five_minutes() {
        let every = HELD_REPORT_EVERY.as_secs();
        assert_eq!(every, 300);

        // The first line goes out before any time has passed, so work that is
        // held is never silent even if it is released a second later.
        assert!(held_wait_should_report(Duration::ZERO, 0));

        // Having said it once, it stays quiet until the next window. This is
        // the assert that reddens if the cadence goes back to per-tick.
        assert!(!held_wait_should_report(Duration::from_secs(1), 1));
        assert!(!held_wait_should_report(Duration::from_secs(every - 1), 1));
        assert!(held_wait_should_report(Duration::from_secs(every), 1));

        // And it keeps going rather than falling silent: a wait nobody ever
        // answers is still visible at the third window and the twelfth.
        assert!(!held_wait_should_report(
            Duration::from_secs(every * 2 - 1),
            2
        ));
        assert!(held_wait_should_report(Duration::from_secs(every * 2), 2));
        assert!(held_wait_should_report(Duration::from_secs(every * 12), 12));

        // An hour of 30-second ticks costs 13 lines, not the 120 a per-tick
        // line costs. This is the number the change is actually for.
        let mut said = 0;
        for tick in 0..=120 {
            if held_wait_should_report(Duration::from_secs(tick * 30), said) {
                said += 1;
            }
        }
        assert_eq!(said, 13);

        // Having just spoken, it does not speak again on the same window: the
        // count is what moves the bar, so a caller that increments after every
        // line cannot be made to double-report by a slow loop.
        assert!(!held_wait_should_report(
            Duration::from_secs(every * 12),
            13
        ));
    }

    /// Every Tauri builder must manage `AppState`, which is the invariant the
    /// bare `app_handle.state::<AppState>()` reads rest on (LAC-10471).
    ///
    /// There are 150 bare reads against 46 `try_state` ones, which reads as an
    /// inconsistency and is not: `.manage(app_state)` runs on the *builder*, so
    /// the state is in place before any plugin hook, command or event handler
    /// can run, and a bare read cannot fail. The `try_state` ones are a
    /// graceful default where one exists (`commands/sound.rs` plays the sound
    /// anyway), not a fix for a panic that could fire. State managed inside
    /// `setup()` instead (the `VoiceController`) genuinely can be missing,
    /// which is why `handle_voice_error` hedges on that one and not on
    /// `AppState`. See `src-tauri/CLAUDE.md` for the three postures.
    ///
    /// The one way to break it is a new builder that forgets the line, so this
    /// finds builders rather than taking a list of the three that exist today.
    /// A list would be an allowlist, and the fourth builder is exactly the case
    /// it would not cover.
    #[test]
    fn every_tauri_builder_manages_app_state() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut builders = Vec::new();
        let mut offenders = Vec::new();

        for entry in walkdir::WalkDir::new(&src).into_iter().flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(path) else {
                continue;
            };
            // Spelled in two pieces so this test does not match itself.
            let builds = text.contains(&["tauri::Builder", "::default()"].concat());
            if !builds {
                continue;
            }
            let name = path
                .strip_prefix(&src)
                .unwrap_or(path)
                .display()
                .to_string();
            builders.push(name.clone());
            // `init_app_state` is the only constructor, so either spelling of
            // the argument counts; what must not happen is no `.manage` of it.
            //
            // This matches the file, not the builder expression, so a comment
            // or an unrelated `.manage(app_state)` elsewhere in the same file
            // satisfies it. Deliberate: the failure this guards is a new
            // builder that never manages AppState at all, and a parse of the
            // builder chain would cost more than that is worth.
            let manages = text.contains(".manage(app_state)")
                || text.contains("manage(startup::init_app_state")
                || text.contains("manage(init_app_state");
            if !manages {
                offenders.push(name);
            }
        }

        assert!(
            !builders.is_empty(),
            "no file under src/ contains `tauri::Builder` followed by \
             `::default()`, which is how this test finds a builder at all. \
             Either the builder moved out of src/ or it is now built through a \
             helper; update the search. It must never pass by finding nothing"
        );
        assert!(
            offenders.is_empty(),
            "these build a Tauri app without managing AppState, which makes \
             every bare state::<AppState>() read a panic: {offenders:?}"
        );
    }
}
