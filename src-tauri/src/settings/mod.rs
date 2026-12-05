//! # Centralized Settings Module
//!
//! Unified settings schema and types for the entire Juno application.
//! Replaces 12+ scattered JSON configuration files with a single, type-safe structure.

use crate::agent::providers::config::{default_provider_entries, DEFAULT_PROVIDER};
use crate::constants::settings::defaults;
use crate::constants::ui;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub mod island_default;
pub mod manager;
pub mod persist;
pub mod registry;
pub mod reset;

/// Whether beta features are on. The one answer for the Settings window, the
/// agent's `settings` tool and any feature gated as beta. Off when the store
/// cannot be read.
pub fn beta_features_active(app: &tauri::AppHandle) -> bool {
    manager::SettingsManager::read_beta_features(app)
}

/// Main application settings structure
/// This replaces all individual JSON config files with a single, centralized structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    /// Keyboard shortcuts configuration
    pub keyboard_shortcuts: KeyboardShortcuts,
    /// Floating bar UI settings
    pub floating_bar: FloatingBarSettings,
    /// Agent behavior and execution settings
    pub agent: AgentSettings,
    /// AI provider configurations
    pub providers: ProviderSettings,
    /// Cloud connectivity settings
    pub cloud: CloudSettings,
    /// Audio and voice settings
    pub audio: AudioSettings,
    /// Tool enable/disable configurations
    pub tools: ToolSettings,
    /// Prompt configuration and templates
    pub prompts: PromptSettings,
    /// Onboarding completion status
    pub onboarding: OnboardingSettings,
    /// Application autostart setting
    pub autostart_enabled: bool,
    /// Whether the settings window shows every setting (true) or only the
    /// trimmed basic set (false). Older stores lack the key, so it defaults off.
    #[serde(default = "defaults::advanced_settings_enabled")]
    pub advanced_settings_enabled: bool,
    /// Whether features still being finished (speaking speed today) are shown.
    /// Older stores lack the key, so it defaults off. Ask [`beta_features_active`],
    /// not this field, so the answer stays in one place.
    #[serde(default = "defaults::beta_features_enabled")]
    pub beta_features_enabled: bool,
    /// Whether Juno posts notifications at all. The switch in General. It is
    /// kept here, not in memory, so it survives a relaunch and a reset puts it
    /// back. Older stores lack the key, so it defaults on.
    #[serde(default = "defaults::notifications_enabled")]
    pub notifications_enabled: bool,
    /// CLI configuration settings
    pub cli: CLISettings,
    /// Voice transcription configuration
    pub voice_transcription: VoiceTranscriptionSettings,
    /// Unified activation triggers (methods x targets). Source of truth for the
    /// Triggers settings UI and for shortcut/voice registration. Older stores
    /// lack the key and are migrated from the legacy shortcut fields on load.
    #[serde(default, deserialize_with = "crate::triggers::deserialize_stored")]
    pub triggers: Vec<crate::triggers::Trigger>,
    /// Auto-update behaviour. Older stores lack the key and get the defaults,
    /// which is how an install from before this shipped starts updating.
    #[serde(default)]
    pub updates: UpdateSettings,
}

/// Auto-update configuration.
///
/// The policy that reads this lives in `crate::updater`; this is only where
/// the two answers are kept.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateSettings {
    /// Look for a new version without being asked.
    #[serde(default = "defaults::auto_update_check_enabled")]
    pub auto_check_enabled: bool,
    /// "stable" or "prerelease". Parsed leniently by
    /// `crate::updater::UpdateChannel::from_stored`, so an unknown value costs
    /// the default rather than the feature.
    #[serde(default = "defaults::update_channel")]
    pub channel: String,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check_enabled: defaults::AUTO_UPDATE_CHECK_ENABLED,
            channel: defaults::update_channel(),
        }
    }
}

/// Keyboard shortcut configuration
/// Replaces: keyboard_shortcuts.json
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyboardShortcuts {
    pub agent_mode: String,
    pub dictation_input: String,
    pub stop_current_task: String,
    /// Fixed, not configurable. See `crate::state::KeyboardShortcuts`.
    pub open_settings: String,
}

/// Floating bar UI configuration
/// Replaces: floating_bar_config.json
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FloatingBarSettings {
    pub show_voice_indicator: bool,
    pub enable_animations: bool,
    pub auto_hide: bool,
    pub auto_hide_delay: u32,
    pub opacity: f32,
    pub bar_appearance: String,
    /// Follow the cursor across displays: the bar re-homes to the same drag-well
    /// slot on whichever display the cursor is on. On by default.
    #[serde(default = "defaults::follow_cursor_display")]
    pub follow_cursor_display: bool,
    /// Show the glowing activity border (the flame wrap) around the bar. Off
    /// hides it in every state. On by default; older stores lack the key.
    #[serde(default = "defaults::show_glow_border")]
    pub show_glow_border: bool,
    /// The color of the glow around Juno's cursor: one of
    /// `ui::agent_cursor_colors::ALL`. Older stores lack the key and get blue;
    /// an unknown value is read as blue (see `agent_cursor_colors::resolve`).
    #[serde(default = "defaults::agent_cursor_color")]
    pub agent_cursor_color: String,
}

/// Agent behavior and execution settings
/// Replaces: agent_settings.json
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSettings {
    pub trigger_mode: String,   // "tap" or "hold"
    pub execution_mode: String, // "single" or "multi"
    /// Companion/observe-only mode — agent sees screen but never takes actions
    #[serde(default)]
    pub companion_mode: bool,
    /// Work in the background: prefer accessibility actions and events posted
    /// straight to the target process, so the agent never takes the real
    /// cursor or the frontmost app away from the user. Falls back to driving
    /// the physical cursor only with the user's consent (`mouse_control`).
    #[serde(default = "defaults::background_mode")]
    pub background_mode: bool,
    /// Permission to drive the physical mouse and keyboard when nothing else
    /// can do the job: "ask" (default, one prompt per run) or "always".
    #[serde(default = "defaults::mouse_control")]
    pub mouse_control: String,
    /// The user dismissed the "let Juno take the mouse without asking" offer
    /// with "don't show this again"; keep asking per run, stop offering.
    #[serde(default)]
    pub mouse_control_prompt_dismissed: bool,
    /// Show Juno in the Dock and the app switcher. Off makes it a menu-bar
    /// (accessory) app that never becomes the frontmost application.
    #[serde(default = "defaults::dock_icon_visible")]
    pub dock_icon_visible: bool,
    /// Show Juno's menu-bar (tray) icon. Off hides it entirely; the app still
    /// runs and its other surfaces (Dock, floating bar) stay reachable.
    #[serde(default = "defaults::show_tray_icon")]
    pub show_tray_icon: bool,
    /// How much Juno interrupts to ask permission: "ask_first",
    /// "ask_when_risky" (the default) or "dont_ask". Read by
    /// [`crate::agent::tools::permission_policy::requires_approval`], which is
    /// the only thing that decides whether a tool call stops for an answer.
    ///
    /// This replaces the `tool_approval_required` boolean, which was held in
    /// memory only, never written to disk, and outvoted by a risk threshold, so
    /// turning it off changed nothing. Older stores lack this key and get the
    /// default.
    #[serde(default = "defaults::permission_mode")]
    pub permission_mode: String,
}

/// AI provider configurations
/// Replaces: provider_config.json
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderSettings {
    pub active_provider: String,
    pub providers: Vec<ProviderConfig>,
    /// Whether a human ever picked `active_provider`, as opposed to Juno
    /// choosing it for them.
    ///
    /// Juno defaults someone with a signed-in Claude CLI onto it rather than
    /// asking for an API key they would be buying twice
    /// ([`crate::agent::providers::default_selection`]). That is only allowed
    /// while this is false. Every path a person can pick a provider through
    /// sets it, and from then on their choice stands.
    ///
    /// Absent from settings files written before this existed, and `false` is
    /// the right reading of those: the rule still refuses to move anyone whose
    /// active provider has a key.
    #[serde(default)]
    pub provider_chosen_by_user: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub id: String,
    // The provider's key is not here: it is in the credential store
    // (`crate::secrets::provider_key`).
    pub model: Option<String>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub system_prompt: Option<String>,
    /// How hard the model thinks per turn, for providers that expose it — at
    /// present only the Claude CLI, whose `--effort` flag this becomes.
    ///
    /// Deliberately hidden: no settings UI reads or writes it, so it stays a
    /// store-only escape hatch. `None` means "use Juno's default"
    /// (`defaults::CLAUDE_CLI_EFFORT`), which is also what older stores that
    /// predate the key deserialize to.
    #[serde(default)]
    pub effort: Option<String>,
    /// Load the MCP servers on the person's own Claude account — claude.ai
    /// connectors (Slack, Gmail, Drive) and user-level servers — for
    /// providers that can, which today is only the Claude CLI.
    ///
    /// On by default: someone who attached Slack to their account expects
    /// Juno to have it too, and older stores that predate the key
    /// deserialize to on. Off passes `--strict-mcp-config`, so the CLI loads
    /// only Juno's own tool server (LAC-4056).
    #[serde(default = "defaults::claude_cli_load_account_mcp")]
    pub load_account_mcp: bool,
}

/// Cloud connectivity settings
/// Replaces: cloud_config.json
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudSettings {
    pub enabled: bool,
    pub server_url: String,
    pub device_id: Option<String>,
    pub device_name: String,
    // The device key is not here: it is in the credential store
    // (`crate::secrets::Secret::CloudDevice`).
    pub auto_connect: bool,
    /// Seconds between reconnection attempts. See `cloud/client.rs`, which
    /// feeds it straight to `Duration::from_secs`.
    ///
    /// The unit is documented rather than put in the name because these are
    /// persisted Tauri Store keys — renaming the field renames the key and
    /// orphans every setting already on disk.
    pub reconnect_interval: u64,
    /// Seconds between heartbeats. Validated against
    /// `MIN_HEARTBEAT_INTERVAL`/`MAX_HEARTBEAT_INTERVAL` (10..=300 seconds).
    pub heartbeat_interval: u64,
    /// Seconds a cloud-dispatched command may run before it is abandoned.
    /// Defaults to `defaults::CLOUD_COMMAND_TIMEOUT_SECONDS`, which is the one
    /// source for this value; `CloudConfig` reads it from here.
    ///
    /// Unlike `CLISettings::command_timeout` — a different field that happens
    /// to share the name — nothing validates this one on the way in.
    pub command_timeout: u64,
    pub security_level: String,
}

/// Audio and voice settings
/// Replaces parts of multiple files
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioSettings {
    pub tts_provider: String,
    /// The name of the microphone Juno listens on, for display. `None`
    /// follows the system, which is what every install did before this
    /// existed.
    ///
    /// Not an identity: the choice is `input_device_uid`. This is what the
    /// pane says when that device is not connected. Builds before the UID was
    /// stored kept only this, so a value here with no UID is a legacy choice
    /// that still resolves by name until `convert_legacy_device_names` finds
    /// the device and stores its UID. A chosen microphone that is not
    /// connected falls back to the system default rather than refusing to
    /// listen; see `tauri_plugin_voice_transcription::devices::choose_input`.
    #[serde(default)]
    pub input_device: Option<String>,
    /// The CoreAudio UID of the chosen microphone, which survives reboots and
    /// reconnects and tells apart two microphones with one name.
    #[serde(default)]
    pub input_device_uid: Option<String>,
    /// The name of the speaker Juno's own voice plays through, for display.
    /// `None` follows the system. See `input_device` for how the name and the
    /// UID relate.
    ///
    /// Honoured by the macOS voice (`say -a`) and, for engines that hand back
    /// audio (Kokoro, Supertonic, the cloud engines), by the in-process player
    /// (`tts/rendered.rs`).
    #[serde(default)]
    pub output_device: Option<String>,
    /// The CoreAudio UID of the chosen speaker.
    #[serde(default)]
    pub output_device_uid: Option<String>,
    /// The Mac row's id (`system_default`) once resolved. Juno never names a
    /// Mac voice, so any other value (a name an older build stored) resolves
    /// to it; see `tts::voices::resolve_voice`.
    #[serde(default)]
    pub system_voice: Option<String>,
    /// Written by older builds; read by nothing. Kept so their stores load.
    #[serde(default)]
    pub system_voice_chosen: bool,
    #[serde(default = "AudioSettings::default_kokoro_voice")]
    pub kokoro_voice: String,
    /// The engine that was speaking when Juno was told not to speak, so
    /// turning speech back on returns to it. `None` returns to the default.
    #[serde(default)]
    pub engine_before_silent: Option<String>,
    #[serde(default)]
    pub chatterbox_reference_audio_url: Option<String>,
    #[serde(default = "AudioSettings::default_chatterbox_exaggeration")]
    pub chatterbox_exaggeration: f32,
    #[serde(default)]
    pub chatterbox_use_hd: bool,
    #[serde(default = "AudioSettings::default_supertonic_server_url")]
    pub supertonic_server_url: String,
    #[serde(default = "AudioSettings::default_supertonic_voice")]
    pub supertonic_voice: String,
    #[serde(default = "AudioSettings::default_supertonic_speed")]
    pub supertonic_speed: f64,
    /// How fast Juno speaks, 1.0 being the engine's own pace. One setting for
    /// every engine that can change speed; see `tts::rate`.
    #[serde(default = "AudioSettings::default_voice_rate")]
    pub voice_rate: f64,
    pub sound_enabled: bool,
    /// Whether Juno says "Juno here. Welcome back." when she starts. The
    /// first-run introduction is not governed by this.
    #[serde(default = "defaults::launch_greeting")]
    pub launch_greeting: bool,
    /// Whether Juno introduces herself aloud when onboarding finishes.
    #[serde(default = "defaults::first_run_intro")]
    pub first_run_intro: bool,
    /// Whether Juno stays silent when she opens as a login item, shortly
    /// after the Mac boots.
    #[serde(default = "defaults::quiet_at_login")]
    pub quiet_at_login: bool,
    /// Whether Juno posts a notification when no voice can speak.
    #[serde(default = "defaults::no_voice_notice")]
    pub no_voice_notice: bool,
    /// Whether the listening sound plays. "Play sounds" overrides it.
    #[serde(default = "defaults::listening_cue")]
    pub listening_cue: bool,
    /// Whether the got-it sound plays. "Play sounds" overrides it.
    #[serde(default = "defaults::got_it_cue")]
    pub got_it_cue: bool,
    /// Whether the failed sound plays. "Play sounds" overrides it.
    #[serde(default = "defaults::failed_cue")]
    pub failed_cue: bool,
    /// Legacy single clipboard knob, kept so older stores migrate cleanly.
    /// Read through [`AudioSettings::dictation_copy_to_clipboard`], which
    /// prefers the explicit `dictation_copy_to_clipboard` field.
    pub dictation_clipboard_enabled: bool,
    /// "paste" or "clipboard_free"; see `constants::settings::dictation_insertion_modes`.
    #[serde(default = "defaults::dictation_insertion_mode")]
    pub dictation_insertion_mode: String,
    /// Whether the transcript is copied to the clipboard after a successful
    /// insert. `None` means the store predates the split from
    /// `dictation_clipboard_enabled`; the accessor falls back to that flag so
    /// existing installs keep their choice.
    #[serde(default)]
    pub dictation_copy_to_clipboard: Option<bool>,
    /// Fix grammar and punctuation of dictation with Apple's on-device model
    /// before typing it. Dictation only; never voice turns sent to the agent.
    #[serde(default = "defaults::dictation_cleanup")]
    pub dictation_cleanup: bool,
    /// Words the speech model keeps misspelling, as the person wants them
    /// written ("Juno", "Lacy"). Every dictation is checked against them by
    /// sound and a match is typed in this spelling. Dictation only.
    #[serde(default = "defaults::dictation_dictionary")]
    pub dictation_dictionary: Vec<String>,
    pub dictation_trigger_mode: String, // "tap" or "hold"
    pub always_listening_active: bool,
    pub always_listening_sensitivity: f32,
    pub always_listening_wake_words: Vec<String>,
    pub performance_monitoring_enabled: bool,
}

impl AudioSettings {
    /// Resolved copy-to-clipboard toggle: the explicit field when set, the
    /// legacy `dictation_clipboard_enabled` flag otherwise (existing installs
    /// keep whatever they had before the settings were split).
    pub fn dictation_copy_to_clipboard(&self) -> bool {
        self.dictation_copy_to_clipboard
            .unwrap_or(self.dictation_clipboard_enabled)
    }

    /// Set the copy-to-clipboard toggle, keeping the legacy flag in sync for
    /// anything that still reads it.
    pub fn set_dictation_copy_to_clipboard(&mut self, enabled: bool) {
        self.dictation_copy_to_clipboard = Some(enabled);
        self.dictation_clipboard_enabled = enabled;
    }

    /// The voice chosen for one engine.
    ///
    /// A voice id belongs to the engine that named it: "Samantha" means
    /// nothing to Kokoro and "af_heart" means nothing to `say`. Keying the
    /// storage by engine is what stops a choice made for one engine being
    /// handed to another, which is how the Audio pane came to offer macOS
    /// voices while Kokoro was doing the talking.
    ///
    /// `None` means no choice: either the engine has no voice of its own to
    /// store (ElevenLabs keeps it in your account, Replicate in its model), or
    /// nothing has been chosen for it yet. For the Mac that means `say` runs
    /// with no `-v` and uses whichever voice this Mac is set to.
    pub fn voice_for(&self, engine: &str) -> Option<&str> {
        let stored = match engine.to_ascii_lowercase().as_str() {
            "system" => self.system_voice.as_deref(),
            "kokoro" => Some(self.kokoro_voice.as_str()),
            "supertonic" => Some(self.supertonic_voice.as_str()),
            _ => None,
        };
        stored.map(str::trim).filter(|voice| !voice.is_empty())
    }

    /// Store a voice against the engine it belongs to.
    ///
    /// The two engines whose field is a plain `String` fall back to their own
    /// default rather than to an empty string, because an empty voice name
    /// reaches those engines as an error and then silence.
    pub fn set_voice_for(&mut self, engine: &str, voice: Option<String>) {
        match engine.to_ascii_lowercase().as_str() {
            "system" => self.system_voice = voice,
            "kokoro" => self.kokoro_voice = voice.unwrap_or_else(Self::default_kokoro_voice),
            "supertonic" => {
                self.supertonic_voice = voice.unwrap_or_else(Self::default_supertonic_voice)
            }
            _ => {}
        }
    }

    /// Kokoro's own default, and the only embedding its downloader is
    /// guaranteed to have fetched: `any_tts` pulls `voices/af_heart.pt` to
    /// find the voices directory and loads every other one straight off disk
    /// without fetching it. The previous default here was `af_bella`, whose
    /// file is never downloaded, so Kokoro failed on every utterance and the
    /// fallback chain quietly handed the sentence to the Mac.
    fn default_kokoro_voice() -> String {
        crate::tts::voices::KOKORO_DEFAULT_VOICE.to_string()
    }

    fn default_chatterbox_exaggeration() -> f32 {
        0.5
    }

    fn default_supertonic_server_url() -> String {
        crate::tts::supertonic::DEFAULT_SERVER_URL.to_string()
    }

    fn default_supertonic_voice() -> String {
        crate::tts::supertonic::DEFAULT_VOICE.to_string()
    }

    fn default_supertonic_speed() -> f64 {
        crate::tts::supertonic::DEFAULT_SPEED
    }

    fn default_voice_rate() -> f64 {
        crate::tts::rate::DEFAULT_RATE
    }
}

/// Tool enable/disable configurations
/// Replaces: tool_config.json
///
/// WARNING: This struct is written by multiple subsystems (ToolConfigManager, mouse settings, etc.).
/// When adding new fields, ensure all writers preserve fields they don't own.
/// See `ToolConfigManager::save_to_centralized_settings()` for the read-modify-write pattern.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolSettings {
    pub tools: HashMap<String, ToolConfig>,
    pub category_enabled: HashMap<String, bool>,
    pub mcp_servers: Vec<MCPServerConfig>,
    pub smooth_mouse_movement: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolConfig {
    pub name: String,
    pub category: String,
    pub enabled: bool,
    pub description: Option<String>,
    pub required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MCPServerConfig {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub command: String,
    pub args: Vec<String>,
    pub working_directory: Option<String>,
    pub environment_variables: HashMap<String, String>,
    pub enabled: bool,
    pub auto_start: bool,
    pub timeout_seconds: u64,
    pub max_retries: u32,
    /// Explicit user approval to spawn this server's command (defaults to
    /// false for configs saved before this field existed). See
    /// `agent::tools::mcp_integration::MCPServerConfig::approved`.
    #[serde(default)]
    pub approved: bool,
}

/// Prompt configuration and templates
/// Replaces: prompt_config.json
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptSettings {
    /// Active prompt templates by type
    pub active_prompts: HashMap<String, String>,
    /// Custom prompt overrides
    pub custom_prompts: HashMap<String, PromptTemplate>,
    /// Global variables available to all prompts
    pub global_variables: HashMap<String, String>,
    /// Whether to enable prompt customization in UI
    pub allow_customization: bool,
}

/// Prompt template configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptTemplate {
    /// Unique identifier for the prompt
    pub id: String,
    /// Human-readable name
    pub name: String,
    /// Description of the prompt's purpose
    pub description: String,
    /// The actual prompt content with possible placeholders
    pub content: String,
    /// Variables that can be substituted in the content
    pub variables: Vec<String>,
    /// Tags for categorization and filtering
    pub tags: Vec<String>,
    /// Version for tracking changes
    pub version: String,
    /// Whether this prompt is user-customizable
    pub customizable: bool,
}

/// Onboarding completion status
/// Replaces: onboarding.json
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnboardingSettings {
    pub completed: bool,
    pub completed_at: Option<String>,
    pub skipped: bool,
    pub skip_count: u32,
    /// Role selected during onboarding (e.g. "engineer", "designer", "product", etc.)
    #[serde(default)]
    pub user_role: Option<String>,
}

/// CLI configuration settings
/// Replaces: CLI config.json
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CLISettings {
    /// Enable/disable CLI logging
    pub logging_enabled: bool,
    /// CLI log level
    pub log_level: String,
    /// Maximum number of command history entries to keep
    pub max_history_entries: u32,
    /// Enable colored output in CLI
    pub colored_output: bool,
    /// CLI timeout for commands (seconds)
    pub command_timeout: u64,
    /// Enable CLI autocomplete
    pub autocomplete_enabled: bool,
}

/// Voice transcription configuration settings
/// Replaces: voice-transcription/config.json
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceTranscriptionSettings {
    /// Path to the Whisper model file
    pub model_path: String,
    /// Sample rate for audio recording (Hz)
    pub sample_rate: u32,
    /// Number of channels in the audio recording
    pub channels: u16,
    /// Buffer duration for partial transcriptions (ms)
    pub buffer_duration_ms: u64,
    /// Interval between partial transcriptions (ms)
    pub partial_interval_ms: u64,
    /// Enable partial transcription results
    pub enable_partial_transcription: bool,
    /// Enable playback of the transcription
    pub enable_playback: bool,
    /// Which STT engine to use ("whisper" | "parakeet"). Survives restart and is
    /// honored at startup. Defaults to whisper (backward-compatible).
    #[serde(default = "default_stt_provider")]
    pub stt_provider: String,
    /// Live streaming partial transcription (cumulative, display-only). Advanced/debug.
    #[serde(default)]
    pub live_partial_transcription: bool,
    /// The person answered "Not now" to the Parakeet offer in onboarding, or
    /// picked a model by hand. Either way the app never asks again; the Models
    /// pane still offers the download.
    ///
    /// **Not a record of a choice.** One piece of housekeeping used to set
    /// this (LAC-6448), so it cannot be read as "this model is what they
    /// want" — that is `stt_model_chosen_by_hand`, below.
    #[serde(default)]
    pub parakeet_download_declined: bool,
    /// Who picked the dictation model. **Three states, and the third one is
    /// the point.**
    ///
    /// - `Some(true)` — the person picked it, in the Models pane or by
    ///   accepting the setup offer. Juno's self-heal
    ///   (`commands::stt_models::self_heal_decision`) leaves it alone for
    ///   good, however far below Recommended it scores.
    /// - `Some(false)` — Juno picked it: a fallback, a deletion, or a heal.
    ///   Juno may move dictation up off it later without asking.
    /// - `None` — the settings file predates LAC-9296 and **cannot answer the
    ///   question**. Every file written before this change is in this state.
    ///
    /// `None` is not a synonym for `Some(false)`, and collapsing the two with
    /// a plain `#[serde(default)] bool` is a bug this field was changed to
    /// fix. A pre-LAC-9296 file carries no record of who chose, so a Mac the
    /// LAC-6448 trap dropped onto tiny.en and a Mac whose owner deliberately
    /// picked a small model to save disk or CPU read identically. Healing
    /// every `None` moves the second person against their wishes, which is
    /// the exact thing LAC-6448 refused to do.
    ///
    /// So a `None` heals only while dictation is on the **bundled** model,
    /// which is the one model Juno lands on with nobody choosing anything
    /// (LAC-9296 item 3: "saved tiny-en ... counts as not chosen"). A `None`
    /// on any other model is read as a choice and left alone.
    ///
    /// Only a write that *is* a choice records one: a tap on Use writes
    /// `Some(true)`, a heal writes `Some(false)`, and housekeeping
    /// (`Choice::Automatic` — a deletion, a missing path) leaves this field
    /// exactly as it was. Housekeeping erasing a choice is the same bug as
    /// LAC-6448's housekeeping inventing one.
    #[serde(default)]
    pub stt_model_chosen_by_hand: Option<bool>,
    /// Which Parakeet model `stt_provider = "parakeet"` means, as the
    /// directory it lives in (`"models/parakeet-tdt"`). Defaults to the CTC
    /// directory, which is what every install before TDT had on disk.
    #[serde(default = "default_parakeet_model_dir")]
    pub parakeet_model_dir: String,
    /// When the active dictation model first scored below this Mac's
    /// Recommended row, in seconds since the epoch; `None` while it is at or
    /// above it. Settings > Models says so once it has been true for a day,
    /// so a downgrade someone just made on purpose is not read back at them
    /// (LAC-6448). Owned by `commands::stt_models`, which sets it on the way
    /// down and clears it on the way back up.
    #[serde(default)]
    pub below_recommended_since: Option<u64>,
}

fn default_stt_provider() -> String {
    "whisper".to_string()
}

fn default_parakeet_model_dir() -> String {
    "models/parakeet-ctc".to_string()
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            keyboard_shortcuts: KeyboardShortcuts::default(),
            floating_bar: FloatingBarSettings::default(),
            agent: AgentSettings::default(),
            providers: ProviderSettings::default(),
            cloud: CloudSettings::default(),
            audio: AudioSettings::default(),
            tools: ToolSettings::default(),
            prompts: PromptSettings::default(),
            onboarding: OnboardingSettings::default(),
            autostart_enabled: defaults::AUTOSTART_ENABLED,
            advanced_settings_enabled: defaults::ADVANCED_SETTINGS_ENABLED,
            beta_features_enabled: defaults::BETA_FEATURES_ENABLED,
            notifications_enabled: defaults::NOTIFICATIONS_ENABLED,
            cli: CLISettings::default(),
            voice_transcription: VoiceTranscriptionSettings::default(),
            triggers: crate::triggers::default_triggers(),
            updates: UpdateSettings::default(),
        }
    }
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

impl Default for FloatingBarSettings {
    fn default() -> Self {
        Self {
            show_voice_indicator: true,
            enable_animations: true,
            auto_hide: false,
            auto_hide_delay: crate::constants::timeouts::UI_NOTIFICATION_DISPLAY_MS as u32,
            opacity: 0.95,
            bar_appearance: ui::bar_appearances::DEFAULT.to_string(),
            follow_cursor_display: defaults::follow_cursor_display(),
            show_glow_border: defaults::show_glow_border(),
            agent_cursor_color: defaults::agent_cursor_color(),
        }
    }
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            trigger_mode: defaults::AGENT_TRIGGER_MODE.to_string(),
            execution_mode: defaults::AGENT_EXECUTION_MODE.to_string(),
            companion_mode: false,
            background_mode: defaults::BACKGROUND_MODE,
            mouse_control: defaults::MOUSE_CONTROL.to_string(),
            mouse_control_prompt_dismissed: false,
            dock_icon_visible: defaults::DOCK_ICON_VISIBLE,
            show_tray_icon: defaults::SHOW_TRAY_ICON,
            permission_mode: defaults::permission_mode(),
        }
    }
}

impl Default for ProviderSettings {
    fn default() -> Self {
        Self {
            active_provider: DEFAULT_PROVIDER.id().to_string(),
            providers: default_provider_entries(),
            // Nobody has chosen anything yet, which is exactly when Juno is
            // allowed to choose well on their behalf.
            provider_chosen_by_user: false,
        }
    }
}

impl Default for CloudSettings {
    fn default() -> Self {
        Self {
            enabled: defaults::CLOUD_ENABLED,
            server_url: crate::constants::api::endpoints::CLOUD_SERVER_URL.to_string(),
            device_id: None,
            device_name: "Juno-Desktop".to_string(),
            auto_connect: defaults::AUTO_CONNECT,
            reconnect_interval: 30,
            heartbeat_interval: 60,
            command_timeout: defaults::CLOUD_COMMAND_TIMEOUT_SECONDS,
            // New configs default to the most restrictive level (2026-09 security audit)
            security_level: "high".to_string(),
        }
    }
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            tts_provider: crate::demo::default_tts_engine().to_string(),
            input_device: None,
            input_device_uid: None,
            output_device: None,
            output_device_uid: None,
            system_voice: None,
            system_voice_chosen: false,
            kokoro_voice: Self::default_kokoro_voice(),
            engine_before_silent: None,
            chatterbox_reference_audio_url: None,
            chatterbox_exaggeration: Self::default_chatterbox_exaggeration(),
            chatterbox_use_hd: false,
            supertonic_server_url: Self::default_supertonic_server_url(),
            supertonic_voice: Self::default_supertonic_voice(),
            supertonic_speed: Self::default_supertonic_speed(),
            voice_rate: Self::default_voice_rate(),
            sound_enabled: defaults::SOUND_ENABLED,
            launch_greeting: defaults::LAUNCH_GREETING,
            first_run_intro: defaults::FIRST_RUN_INTRO,
            quiet_at_login: defaults::QUIET_AT_LOGIN,
            no_voice_notice: defaults::NO_VOICE_NOTICE,
            listening_cue: defaults::LISTENING_CUE,
            got_it_cue: defaults::GOT_IT_CUE,
            failed_cue: defaults::FAILED_CUE,
            dictation_clipboard_enabled: defaults::DICTATION_CLIPBOARD_ENABLED,
            dictation_insertion_mode: defaults::dictation_insertion_mode(),
            dictation_copy_to_clipboard: Some(defaults::DICTATION_CLIPBOARD_ENABLED),
            dictation_cleanup: defaults::DICTATION_CLEANUP,
            dictation_dictionary: defaults::dictation_dictionary(),
            dictation_trigger_mode: "hold".to_string(),
            always_listening_active: defaults::ALWAYS_LISTENING_ACTIVE,
            always_listening_sensitivity: defaults::ALWAYS_LISTENING_SENSITIVITY,
            always_listening_wake_words: vec!["hey juno".to_string(), "computer".to_string()],
            performance_monitoring_enabled: defaults::PERFORMANCE_MONITORING_ENABLED,
        }
    }
}

impl Default for ToolSettings {
    fn default() -> Self {
        Self {
            tools: HashMap::new(),
            category_enabled: HashMap::new(),
            mcp_servers: Vec::new(),
            smooth_mouse_movement: true,
        }
    }
}

impl Default for PromptSettings {
    fn default() -> Self {
        Self {
            active_prompts: HashMap::new(),
            custom_prompts: HashMap::new(),
            global_variables: HashMap::new(),
            allow_customization: true,
        }
    }
}

impl Default for OnboardingSettings {
    fn default() -> Self {
        Self {
            completed: defaults::ONBOARDING_COMPLETED,
            completed_at: None,
            skipped: false,
            skip_count: 0,
            user_role: None,
        }
    }
}

impl Default for CLISettings {
    fn default() -> Self {
        Self {
            logging_enabled: true,
            log_level: "info".to_string(),
            max_history_entries: 100,
            colored_output: true,
            command_timeout: 30,
            autocomplete_enabled: true,
        }
    }
}

impl Default for VoiceTranscriptionSettings {
    fn default() -> Self {
        Self {
            model_path: "models/ggml-large-v3-turbo-q5_0.bin".to_string(),
            sample_rate: 16000,
            channels: 1,
            buffer_duration_ms: 1500,
            partial_interval_ms: 500,
            enable_partial_transcription: true,
            enable_playback: true,
            stt_provider: default_stt_provider(),
            live_partial_transcription: false,
            parakeet_download_declined: false,
            stt_model_chosen_by_hand: None,
            parakeet_model_dir: default_parakeet_model_dir(),
            below_recommended_since: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An audio-settings JSON as an older install would have stored it:
    /// no `dictation_insertion_mode`, no `dictation_copy_to_clipboard`.
    fn legacy_store_json(clipboard_enabled: bool) -> serde_json::Value {
        let mut value = serde_json::to_value(AudioSettings::default())
            .expect("default AudioSettings serializes");
        let map = value.as_object_mut().expect("AudioSettings is an object");
        map.remove("dictation_insertion_mode");
        map.remove("dictation_copy_to_clipboard");
        map.remove("dictation_cleanup");
        map.insert(
            "dictation_clipboard_enabled".to_string(),
            serde_json::Value::Bool(clipboard_enabled),
        );
        value
    }

    #[test]
    fn legacy_store_defaults_dictation_cleanup_off() {
        let settings: AudioSettings =
            serde_json::from_value(legacy_store_json(true)).expect("legacy store parses");
        assert!(!settings.dictation_cleanup);
        assert!(!AudioSettings::default().dictation_cleanup);
    }

    #[test]
    fn an_explicit_cleanup_on_survives_a_round_trip() {
        let settings = AudioSettings {
            dictation_cleanup: true,
            ..AudioSettings::default()
        };
        let json = serde_json::to_value(&settings).expect("serializes");
        let back: AudioSettings = serde_json::from_value(json).expect("parses");
        assert!(back.dictation_cleanup);
    }

    #[test]
    fn legacy_store_defaults_to_paste_mode() {
        let settings: AudioSettings =
            serde_json::from_value(legacy_store_json(true)).expect("legacy store deserializes");
        assert_eq!(
            settings.dictation_insertion_mode,
            crate::constants::settings::dictation_insertion_modes::PASTE
        );
    }

    #[test]
    fn legacy_store_copy_toggle_inherits_old_clipboard_flag() {
        for old_value in [true, false] {
            let settings: AudioSettings = serde_json::from_value(legacy_store_json(old_value))
                .expect("legacy store deserializes");
            assert_eq!(
                settings.dictation_copy_to_clipboard(),
                old_value,
                "existing installs keep their clipboard choice"
            );
        }
    }

    #[test]
    fn new_install_defaults_paste_with_copy_on() {
        let settings = AudioSettings::default();
        assert_eq!(
            settings.dictation_insertion_mode,
            crate::constants::settings::dictation_insertion_modes::PASTE
        );
        assert!(settings.dictation_copy_to_clipboard());
    }

    #[test]
    fn setting_copy_toggle_keeps_legacy_flag_in_sync() {
        let mut settings = AudioSettings::default();
        settings.set_dictation_copy_to_clipboard(false);
        assert!(!settings.dictation_copy_to_clipboard());
        assert!(!settings.dictation_clipboard_enabled);
        settings.set_dictation_copy_to_clipboard(true);
        assert!(settings.dictation_copy_to_clipboard());
        assert!(settings.dictation_clipboard_enabled);
    }

    #[test]
    fn beta_features_default_off_and_old_stores_still_parse() {
        let settings = AppSettings::default();
        assert!(!settings.beta_features_enabled);
        let mut value = serde_json::to_value(&settings).expect("settings serialize");
        value
            .as_object_mut()
            .expect("settings are an object")
            .remove("beta_features_enabled");
        let old: AppSettings = serde_json::from_value(value).expect("old store parses");
        assert!(!old.beta_features_enabled);
    }

    #[test]
    fn notifications_default_on_and_old_stores_still_parse() {
        let settings = AppSettings::default();
        assert!(settings.notifications_enabled);
        let mut value = serde_json::to_value(&settings).expect("settings serialize");
        value
            .as_object_mut()
            .expect("settings are an object")
            .remove("notifications_enabled");
        let old: AppSettings = serde_json::from_value(value).expect("old store parses");
        assert!(old.notifications_enabled);
    }

    #[test]
    fn beta_features_round_trip() {
        let settings = AppSettings {
            beta_features_enabled: true,
            ..AppSettings::default()
        };
        let json = serde_json::to_string(&settings).expect("serialize");
        let back: AppSettings = serde_json::from_str(&json).expect("deserialize");
        assert!(back.beta_features_enabled);
    }

    /// New installs and Reset run one agent. Saved values are not rewritten:
    /// they deserialize as stored.
    #[test]
    fn agent_mode_defaults_to_single() {
        use crate::agent::providers::config::AgentMode;
        assert_eq!(defaults::AGENT_EXECUTION_MODE, "single");
        assert_eq!(AppSettings::default().agent.execution_mode, "single");
        assert_eq!(AgentMode::default(), AgentMode::Single);
        assert_eq!(AgentMode::from_str("multi"), Some(AgentMode::Multi));
    }
}
