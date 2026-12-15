use crate::agent::local_intents::QueryOrigin;
use crate::constants::{events, timeouts, ui};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Listener, Manager};
use tokio::sync::Mutex as TokioMutex;
use tokio::time::sleep;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

use crate::settings::{manager::SettingsManager, FloatingBarSettings};
use crate::utils::async_runtime::safe_spawn_async_task;

// === CORE UI TYPES ===

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UIElementConfig {
    pub element_type: String,
    pub visible: bool,
    pub position: Option<UIPosition>,
    pub size: Option<UISize>,
    pub properties: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UIPosition {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UISize {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UIInteractionEvent {
    pub element_id: String,
    pub interaction_type: String,
    pub data: Option<HashMap<String, serde_json::Value>>,
    pub timestamp: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UIStateUpdate {
    pub element_id: String,
    pub state: HashMap<String, serde_json::Value>,
    pub timestamp: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DictationStateChangeEvent {
    pub previous_state: String,
    pub new_state: String,
    pub timestamp: u64,
    pub reason: String,
    pub component: String,
}

// === FLOATING BAR SPECIFIC TYPES ===

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum BarState {
    Default,
    Expanding,
    Input,
    Shrinking,
    Submitting,
    Loading,
    Success,
    Error,
    Speaking,
    Listening,
    Transcribing,
    Dictating,
    DictationReady,
    AlwaysListening,
    Finishing,
    AgentResponding,
    Stopping,
}

impl BarState {
    pub fn as_str(&self) -> &str {
        match self {
            BarState::Default => ui::bar_states::DEFAULT,
            BarState::Expanding => ui::bar_states::EXPANDING,
            BarState::Input => ui::bar_states::INPUT,
            BarState::Shrinking => ui::bar_states::SHRINKING,
            BarState::Submitting => ui::bar_states::SUBMITTING,
            BarState::Loading => ui::bar_states::LOADING,
            BarState::Success => ui::bar_states::SUCCESS,
            BarState::Error => ui::bar_states::ERROR,
            BarState::Speaking => ui::bar_states::SPEAKING,
            BarState::Listening => ui::bar_states::LISTENING,
            BarState::Transcribing => ui::bar_states::TRANSCRIBING,
            BarState::Dictating => ui::bar_states::DICTATING,
            BarState::DictationReady => ui::bar_states::DICTATION_READY,
            BarState::AlwaysListening => ui::bar_states::ALWAYS_LISTENING,
            BarState::Finishing => ui::bar_states::FINISHING,
            BarState::AgentResponding => ui::bar_states::AGENT_RESPONDING,
            BarState::Stopping => ui::bar_states::STOPPING,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FloatingBarConfig {
    pub show_voice_indicator: bool,
    pub enable_animations: bool,
    pub auto_hide: bool,
    pub auto_hide_delay: u32,
    pub opacity: f32,
    pub bar_appearance: String,
    /// Show the glowing activity border (the flame wrap) around the bar.
    pub show_glow_border: bool,
}

impl Default for FloatingBarConfig {
    fn default() -> Self {
        Self {
            show_voice_indicator: true,
            enable_animations: true,
            auto_hide: false,
            auto_hide_delay: timeouts::UI_NOTIFICATION_DISPLAY_MS as u32,
            opacity: 0.95,
            bar_appearance: ui::bar_appearances::DEFAULT.to_string(),
            show_glow_border: crate::constants::settings::defaults::show_glow_border(),
        }
    }
}

// === AUDIO LEVEL FOLDING ===

/// Bound on `bar-state-update` traffic caused by audio level events (~20 Hz).
const AUDIO_LEVEL_MIN_EMIT_INTERVAL: Duration = Duration::from_millis(50);

/// Decides what a plugin `voice-transcription:audio-level` event does to the
/// bar's `audioLevel` (LAC-4080). Pure state machine (no `AppHandle`) so the
/// folding rules are testable:
/// - mic closed → every level folds to silence, emitted only while the bar
///   still shows something non-zero
/// - silence (0.0) bypasses the throttle: it is the reset edge that parks
///   every waveform at baseline
/// - non-zero levels emit at a bounded rate, never per sample
#[derive(Debug, Default)]
pub struct AudioLevelFolder {
    last_emit: Option<Instant>,
}

impl AudioLevelFolder {
    /// Returns the level to store and emit, or `None` to drop the event.
    fn fold(&mut self, raw: f64, mic_open: bool, current: f64, now: Instant) -> Option<f64> {
        let level = if mic_open { raw.clamp(0.0, 1.0) } else { 0.0 };
        if level == 0.0 {
            self.last_emit = None;
            return (current != 0.0).then_some(0.0);
        }
        if self
            .last_emit
            .is_some_and(|last| now.duration_since(last) < AUDIO_LEVEL_MIN_EMIT_INTERVAL)
        {
            return None;
        }
        self.last_emit = Some(now);
        Some(level)
    }
}

// === CORE UI MANAGER ===

/// Where one Escape press takes the bar, decided from the bar state alone.
///
/// Every state but a resting one goes to `Default`. `None` means the bar is
/// already at rest and the press changes nothing, so pressing again is
/// harmless. `AlwaysListening` and `DictationReady` are resting: they are
/// standing intents the coordinated stop re-arms, not activities.
pub(crate) fn escape_target(state: &BarState) -> Option<BarState> {
    match state {
        BarState::Default | BarState::DictationReady | BarState::AlwaysListening => None,
        _ => Some(BarState::Default),
    }
}

/// Whether the bar state alone says Escape has work to stop. Resting states
/// and a bare composer do not; every other state does, even before the run
/// behind it has registered anywhere else.
pub(crate) fn escape_stops_work(state: &BarState) -> bool {
    !matches!(
        state,
        BarState::Default
            | BarState::DictationReady
            | BarState::AlwaysListening
            | BarState::Expanding
            | BarState::Input
            | BarState::Shrinking
    )
}

// === DICTATION OVER A RUNNING AGENT ===
//
// Dictation can be held while the agent works. The bar then has two things to
// show, and they stack: the agent's run underneath, the dictation on top while
// the microphone is open. The run keeps reporting while it is covered (the
// stream starts, it speaks, it finishes), and those reports must not knock the
// dictation off the bar. When the dictation ends, the bar goes back to the
// run, not to idle: it used to drop to `Default` (commit) or sit on
// `Dictating` for the rest of the run (cancel, Escape), which hid the stop
// control and the streaming answer of a run that was still going.

/// What the bar shows when no dictation is on top of it.
///
/// `agent_view` is the last state the agent's run asked for. Juno speaking
/// wins over both, as it always has.
pub(crate) fn resting_state(
    is_agent_working: bool,
    agent_view: &BarState,
    speaking: bool,
) -> BarState {
    if speaking {
        BarState::Speaking
    } else if is_agent_working {
        agent_view.clone()
    } else {
        BarState::Default
    }
}

/// A state only a voice capture puts on the bar.
fn is_dictation_view(state: &BarState) -> bool {
    matches!(
        state,
        BarState::Dictating | BarState::Listening | BarState::Transcribing
    )
}

/// Where the bar goes when a dictation ends. `None` leaves it alone.
///
/// With nothing running the bar goes to rest unconditionally, as it always
/// did. With a run going, only a bar that is showing the dictation goes back
/// to the run, so a stale end-of-dictation from a cleanup path cannot collapse
/// a composer or an error the run put up.
pub(crate) fn state_after_dictation(
    current: &BarState,
    was_dictating: bool,
    is_agent_working: bool,
    resting: BarState,
) -> Option<BarState> {
    if !is_agent_working || was_dictating || is_dictation_view(current) {
        Some(resting)
    } else {
        None
    }
}

#[derive(Debug)]
pub struct UIManager {
    pub app_handle: AppHandle,
    pub elements: HashMap<String, UIElementConfig>,

    // Floating Bar State (integrated directly)
    pub bar_state: BarState,
    pub input_value: String,
    pub last_submitted_value: String,
    pub current_error: Option<String>,
    pub transcription_text: String,
    /// True while `transcription_text` is a live streaming partial (rendered
    /// dimmed/italic in the bar). Reset to solid on final. Display-only.
    pub transcription_provisional: bool,
    pub spoken_text: String,
    pub is_agent_working: bool,
    /// The last state the agent's run asked the bar for. Kept while a
    /// dictation covers it, so the bar can go back to it.
    agent_view: BarState,
    pub is_dictation_mode: bool,
    pub is_always_listening: bool,
    pub audio_level: f64,
    audio_level_folder: AudioLevelFolder,
    pub voice_mode: String,
    pub agent_state: Option<String>,
    pub current_transition_id: Option<String>,
    pub bar_config: FloatingBarConfig,

    // Deduplication fields
    pub last_submission_time: Option<Instant>,
    pub last_submission_query: Option<String>,
}

impl UIManager {
    pub async fn new(app_handle: AppHandle) -> Result<Self, String> {
        let bar_config = Self::load_bar_config(&app_handle).await?;

        Ok(Self {
            app_handle,
            elements: HashMap::new(),
            bar_state: BarState::Default,
            input_value: String::new(),
            last_submitted_value: String::new(),
            current_error: None,
            transcription_text: String::new(),
            transcription_provisional: false,
            spoken_text: String::new(),
            is_agent_working: false,
            agent_view: BarState::Loading,
            is_dictation_mode: false,
            is_always_listening: false,
            audio_level: 0.0,
            audio_level_folder: AudioLevelFolder::default(),
            voice_mode: ui::voice_modes::IDLE.to_string(),
            agent_state: None,
            current_transition_id: None,
            bar_config,
            last_submission_time: None,
            last_submission_query: None,
        })
    }

    // === CONFIGURATION MANAGEMENT ===

    async fn load_bar_config(app_handle: &AppHandle) -> Result<FloatingBarConfig, String> {
        let settings_manager = SettingsManager::new(app_handle.clone())
            .map_err(|e| format!("Failed to create settings manager: {}", e))?;

        match settings_manager.get_floating_bar_settings().await {
            Ok(settings) => Ok(Self::convert_settings_to_config(&settings)),
            Err(_) => {
                debug!("Failed to load floating bar settings, using defaults");
                Ok(FloatingBarConfig::default())
            }
        }
    }

    fn convert_settings_to_config(settings: &FloatingBarSettings) -> FloatingBarConfig {
        FloatingBarConfig {
            show_voice_indicator: settings.show_voice_indicator,
            enable_animations: settings.enable_animations,
            auto_hide: settings.auto_hide,
            auto_hide_delay: settings.auto_hide_delay,
            opacity: settings.opacity,
            bar_appearance: settings.bar_appearance.clone(),
            show_glow_border: settings.show_glow_border,
        }
    }

    async fn save_bar_config(&self) -> Result<(), String> {
        let settings_manager = SettingsManager::new(self.app_handle.clone())
            .map_err(|e| format!("Failed to create settings manager: {}", e))?;

        // Write only the fields this config view owns. follow_cursor_display
        // and agent_cursor_color are set from Settings, so they stay as stored.
        // The merge happens in the settings writer's turn: reading them first
        // and writing the whole section after let a change to either, made at
        // the same moment, be put back to its old value.
        let config = self.bar_config.clone();
        settings_manager
            .update_floating_bar_settings(move |saved| {
                saved.show_voice_indicator = config.show_voice_indicator;
                saved.enable_animations = config.enable_animations;
                saved.auto_hide = config.auto_hide;
                saved.auto_hide_delay = config.auto_hide_delay;
                saved.opacity = config.opacity;
                saved.bar_appearance = config.bar_appearance;
                saved.show_glow_border = config.show_glow_border;
            })
            .await
            .map_err(|e| format!("Failed to save floating bar settings: {}", e))?;

        Ok(())
    }

    // === FLOATING BAR FUNCTIONALITY ===

    async fn emit_bar_state_update(&self) {
        let state_data = serde_json::json!({
            "barState": self.bar_state.as_str(),
            "inputValue": self.input_value,
            "lastSubmittedValue": self.last_submitted_value,
            "currentError": self.current_error,
            "transcriptionText": self.transcription_text,
            "transcriptionProvisional": self.transcription_provisional,
            "spokenText": self.spoken_text,
            "isAgentWorking": self.is_agent_working,
            "isDictationMode": self.is_dictation_mode,
            "isAlwaysListening": self.is_always_listening,
            "audioLevel": self.audio_level,
            "voiceMode": self.voice_mode,
            "agentState": self.agent_state,
        });

        if let Err(e) = self.app_handle.emit(events::bar::STATE_UPDATE, state_data) {
            error!("Failed to emit bar-state-update: {}", e);
        }
    }

    async fn set_bar_state(&mut self, new_state: BarState) {
        debug!(
            "UI Manager: Bar state changing from {:?} to {:?}",
            self.bar_state, new_state
        );
        self.bar_state = new_state;
        self.emit_bar_state_update().await;
        if self.bar_state == BarState::Default {
            crate::bar_presence::bar_at_rest(&self.app_handle);
        }
    }

    /// The agent's run asks the bar for `state`. Remembered always, shown only
    /// while no dictation covers the run; the flags still go out, so every
    /// look knows the run is going.
    async fn show_agent_view(&mut self, state: BarState) {
        self.agent_view = state.clone();
        if self.is_dictation_mode {
            self.emit_bar_state_update().await;
        } else {
            self.set_bar_state(state).await;
        }
    }

    /// What the bar shows with no dictation on top. See [`resting_state`].
    fn resting(&self) -> BarState {
        resting_state(
            self.is_agent_working,
            &self.agent_view,
            !self.spoken_text.is_empty(),
        )
    }

    /// Put the bar back to the idle bar after an Escape press.
    ///
    /// The stop itself (agent, TTS, dictation, monitors) has already run by
    /// the time this is called; this is only the bar's half. It clears what
    /// the composer was holding and cancels any pending transition, so a
    /// delayed `Expanding -> Input` timer cannot re-open the bar a moment
    /// after Escape closed it. Already resting: nothing changes, which is what
    /// makes a second and third press harmless.
    pub async fn escape_to_idle(&mut self) {
        let Some(next) = escape_target(&self.bar_state) else {
            return;
        };
        self.input_value.clear();
        self.current_error = None;
        self.current_transition_id = None;
        self.agent_state = None;
        self.set_bar_state(next).await;
    }

    pub async fn handle_bar_click(&mut self) -> Result<(), String> {
        debug!(
            "UI Manager: Handling bar click, current state: {:?}",
            self.bar_state
        );

        if self.bar_state != BarState::Default || self.is_agent_working {
            return Ok(());
        }

        self.set_bar_state(BarState::Expanding).await;

        safe_spawn_async_task(move || async move {
            sleep(Duration::from_millis(timeouts::UI_FADE_DELAY_MS)).await;
            if let Some(manager) = get_ui_manager().await {
                let mut manager = manager.lock().await;
                manager.set_bar_state(BarState::Input).await;
            }
        });

        Ok(())
    }

    pub async fn handle_bar_focus_change(&mut self, is_focused: bool) -> Result<(), String> {
        debug!(
            "UI Manager: Handling focus change, focused: {}, current state: {:?}",
            is_focused, self.bar_state
        );

        if self.should_remain_expanded_for_status() {
            debug!("UI Manager: Agent is working, preserving state");
            return Ok(());
        }

        if is_focused {
            if self.bar_state == BarState::Default && !self.is_agent_working {
                debug!("UI Manager: Window gained focus, expanding to input state");
                self.set_bar_state(BarState::Expanding).await;

                let transition_id = Uuid::new_v4().to_string();
                self.current_transition_id = Some(transition_id.clone());

                safe_spawn_async_task(move || async move {
                    sleep(Duration::from_millis(timeouts::UI_FADE_DELAY_MS)).await;
                    if let Some(manager) = get_ui_manager().await {
                        let mut manager = manager.lock().await;
                        if manager.current_transition_id.as_ref() == Some(&transition_id) {
                            manager.set_bar_state(BarState::Input).await;
                            manager.current_transition_id = None;
                        }
                    }
                });
            }
        } else if self.bar_state == BarState::Input && self.input_value.trim().is_empty() {
            self.handle_bar_input_blur().await?;
        }

        Ok(())
    }

    pub async fn handle_bar_input_blur(&mut self) -> Result<(), String> {
        debug!(
            "UI Manager: Handling input blur, current state: {:?}",
            self.bar_state
        );

        if self.bar_state == BarState::Input
            && self.input_value.trim().is_empty()
            && !self.should_remain_expanded_for_status()
        {
            self.set_bar_state(BarState::Shrinking).await;

            let transition_id = Uuid::new_v4().to_string();
            self.current_transition_id = Some(transition_id.clone());

            safe_spawn_async_task(move || async move {
                sleep(Duration::from_millis(timeouts::UI_FADE_DELAY_MS)).await;
                if let Some(manager) = get_ui_manager().await {
                    let mut manager = manager.lock().await;
                    if manager.current_transition_id.as_ref() == Some(&transition_id) {
                        manager.input_value.clear();
                        manager.set_bar_state(BarState::Default).await;
                        manager.current_transition_id = None;
                    }
                }
            });
        }

        Ok(())
    }

    pub async fn handle_bar_input_change(&mut self, new_value: String) -> Result<(), String> {
        debug!("UI Manager: Input changed to: '{}'", new_value);
        self.input_value = new_value;
        self.emit_bar_state_update().await;
        Ok(())
    }

    pub async fn handle_bar_submit(
        &mut self,
        query: String,
        origin: crate::agent::local_intents::QueryOrigin,
    ) -> Result<(), String> {
        debug!(
            "UI Manager: Handling submit ({} chars)",
            query.chars().count()
        );

        if query.trim().is_empty() {
            return Ok(());
        }

        // Check for duplicate submission within 1 second
        let now = Instant::now();
        if let (Some(last_time), Some(last_query)) =
            (&self.last_submission_time, &self.last_submission_query)
        {
            if last_query == &query && now.duration_since(*last_time).as_millis() < 1000 {
                warn!(
                    "Duplicate submission detected within 1 second, ignoring ({} chars)",
                    query.chars().count()
                );
                return Ok(());
            }
        }

        // Update deduplication tracking
        self.last_submission_time = Some(now);
        self.last_submission_query = Some(query.clone());

        // Juno is working: this message will wait its turn, so the bar keeps
        // showing the run that is going rather than a new one starting.
        let waits = self
            .app_handle
            .try_state::<crate::state::AppState>()
            .is_some_and(|state| state.message_queue.is_busy());
        if waits {
            self.input_value.clear();
            return self
                .app_handle
                .emit(events::agent::QUERY_READY, query_payload(&query, origin))
                .map_err(|e| format!("Failed to submit query: {}", e));
        }

        // Set immediate submitting state for UI feedback
        self.last_submitted_value = query.clone();
        self.current_error = None;
        self.agent_state = None;
        self.is_agent_working = true;
        self.voice_mode = ui::voice_modes::AGENT.to_string();

        self.show_agent_view(BarState::Submitting).await;

        // Emit unified agent query submission event
        let query_payload = query_payload(&query, origin);
        if let Err(e) = self
            .app_handle
            .emit(events::agent::QUERY_READY, query_payload)
        {
            error!("Failed to emit agent query submission: {}", e);
            return Err(format!("Failed to submit query: {}", e));
        }

        Ok(())
    }

    pub async fn handle_backend_response(
        &mut self,
        response_text: Option<String>,
        agent_state: String,
    ) -> Result<(), String> {
        debug!(
            "UI Manager: Handling backend response, agent_state: {}",
            agent_state
        );

        // A dictation is on the bar. The run's outcome is recorded, not
        // shown: a "Finished" or an error flashed over an open microphone, and
        // the timer that follows it putting the bar to rest, would take the
        // dictation off the bar while the person is still talking. When the
        // dictation ends the bar goes to rest, since the run is over.
        if self.is_dictation_mode {
            self.agent_state = Some(agent_state);
            self.current_transition_id = None;
            self.emit_bar_state_update().await;
            return Ok(());
        }

        let transition_id = Uuid::new_v4().to_string();
        self.current_transition_id = Some(transition_id.clone());
        self.agent_state = Some(agent_state.clone());

        match agent_state.as_str() {
            ui::agent_status::FINISHED => {
                self.set_bar_state(BarState::Finishing).await;

                let app_handle = self.app_handle.clone();
                let transition_id_clone = transition_id.clone();
                safe_spawn_async_task(move || async move {
                    sleep(Duration::from_millis(timeouts::UI_FADE_DELAY_MS)).await;
                    let _ = app_handle.emit(events::bar::COMPLETE_TRANSITION, transition_id_clone);
                });
            }
            // A cancel was asked for and an offline turn already answered in
            // words; neither is an error. They fall through to rest below.
            ui::agent_status::FAILED => {
                // The caller's own line, already written for a person (see
                // `FAILED_REPLY` in anthropic.rs). Never wrapped in "Agent
                // failed:", which put raw provider errors on the bar.
                self.current_error = Some(
                    response_text
                        .filter(|text| !text.trim().is_empty())
                        .unwrap_or_else(|| "Something went wrong. Try again.".to_string()),
                );
                self.set_bar_state(BarState::Error).await;

                let app_handle = self.app_handle.clone();
                let transition_id_clone = transition_id.clone();
                safe_spawn_async_task(move || async move {
                    sleep(Duration::from_millis(timeouts::UI_NOTIFICATION_DISPLAY_MS)).await;
                    let _ = app_handle.emit(events::bar::CLEAR_ERROR, transition_id_clone);
                });
            }
            _ => {
                self.set_bar_state(BarState::Default).await;
                self.current_transition_id = None;
            }
        }

        Ok(())
    }

    /// Mirror an accepted query in the bar without emitting agent events.
    ///
    /// Called for every query `submit_query` accepts, whatever its source, so
    /// the bar reacts identically to typed, voice, component, cloud, and
    /// scheduled submissions. Idempotent: a query the bar itself just submitted
    /// (`handle_bar_submit`) is already in this state and is left untouched.
    pub async fn handle_submit_visual_only(&mut self, query: String) -> Result<(), String> {
        debug!(
            "UI Manager: Handling visual-only submit with query: '{}'",
            query
        );

        // An empty query is a picture sent on its own: it starts a run too.
        if self.bar_state == BarState::Submitting && self.last_submitted_value == query {
            return Ok(());
        }

        // Update state for immediate visual feedback (no QUERY_READY emission here)
        self.last_submitted_value = query;
        self.current_error = None;
        self.agent_state = None;
        self.is_agent_working = true; // Shows activity immediately
        self.voice_mode = ui::voice_modes::AGENT.to_string();

        // Transition to Submitting for quicker perceived responsiveness
        self.show_agent_view(BarState::Submitting).await;
        Ok(())
    }

    // === VOICE & DICTATION FUNCTIONALITY ===

    /// True while the microphone is capturing for the bar: hold-to-talk
    /// listening, dictation, or an active always-listening session.
    fn is_mic_session_open(&self) -> bool {
        self.is_dictation_mode
            || self.is_always_listening
            || matches!(
                self.bar_state,
                BarState::Listening
                    | BarState::Transcribing
                    | BarState::Dictating
                    | BarState::DictationReady
                    | BarState::AlwaysListening
            )
    }

    /// Fold a plugin audio-level event into `audio_level` and push it to the
    /// bars via `bar-state-update`, at a bounded rate (LAC-4080).
    pub async fn handle_audio_level(&mut self, raw_level: f64) {
        let mic_open = self.is_mic_session_open();
        if let Some(level) =
            self.audio_level_folder
                .fold(raw_level, mic_open, self.audio_level, Instant::now())
        {
            self.audio_level = level;
            self.emit_bar_state_update().await;
        }
    }

    pub async fn handle_dictation_mode_change(&mut self, is_active: bool) -> Result<(), String> {
        debug!("UI Manager: Handling dictation mode change: {}", is_active);

        let previous_state = self.voice_mode.clone();
        let was_dictating = self.is_dictation_mode;
        self.is_dictation_mode = is_active;

        if is_active {
            self.voice_mode = ui::voice_modes::DICTATION.to_string();
            // A pending "put the bar to rest" from the run's last outcome
            // must not land on top of the dictation.
            self.current_transition_id = None;
            self.set_bar_state(BarState::Dictating).await;
        } else {
            self.voice_mode = if self.is_agent_working {
                ui::voice_modes::AGENT.to_string()
            } else {
                ui::voice_modes::IDLE.to_string()
            };
            // The mic is closed; the waveform returns to baseline even if the
            // plugin's final 0.0 level event never arrives.
            self.audio_level = 0.0;
            if let Some(next) = state_after_dictation(
                &self.bar_state,
                was_dictating,
                self.is_agent_working,
                self.resting(),
            ) {
                self.set_bar_state(next).await;
            }
        }

        // Emit state changed event for frontend synchronization
        let event = DictationStateChangeEvent {
            previous_state,
            new_state: self.voice_mode.clone(),
            timestamp: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_else(|_| std::time::Duration::from_secs(0))
                .as_millis() as u64,
            reason: if is_active {
                "shortcut_triggered".to_string()
            } else {
                "stopped".to_string()
            },
            component: "backend".to_string(),
        };

        if let Err(e) = self
            .app_handle
            .emit(events::dictation_state::CHANGED, &event)
        {
            error!("Failed to emit dictation-state-changed event: {}", e);
        }

        Ok(())
    }

    pub async fn handle_always_listening_change(&mut self, is_active: bool) -> Result<(), String> {
        debug!(
            "UI Manager: Handling always listening change: {}",
            is_active
        );
        self.is_always_listening = is_active;

        // Pay for level monitoring only while the session is open (LAC-4080).
        // The toggle reaches the plugin's always-listening audio thread; the
        // dictation recording thread emits levels for its own session
        // lifetime already. Spawned so the plugin lock is never taken while
        // the UI manager lock is held.
        let app_handle = self.app_handle.clone();
        safe_spawn_async_task(move || async move {
            if let Err(e) =
                crate::commands::always_listening::set_audio_level_monitoring(is_active, app_handle)
                    .await
            {
                warn!("Failed to toggle audio level monitoring: {}", e);
            }
        });

        if is_active {
            self.voice_mode = ui::voice_modes::ALWAYS_LISTENING.to_string();
            self.set_bar_state(BarState::AlwaysListening).await;
        } else if self.is_dictation_mode {
            // A dictation paused the wake-phrase engine, and it does so after
            // its own microphone went live, so this can land on a dictation
            // already drawn. The mode and the meter are the dictation's.
        } else {
            self.voice_mode = ui::voice_modes::IDLE.to_string();
            self.audio_level = 0.0;
            if !self.is_agent_working && !self.is_dictation_mode {
                self.set_bar_state(BarState::Default).await;
            }
        }

        Ok(())
    }

    pub async fn handle_agent_started(&mut self) -> Result<(), String> {
        debug!("UI Manager: Handling agent started");
        self.is_agent_working = true;
        // Clear the previous run's outcome so the label reads "working", not "Finished"
        self.agent_state = None;
        self.voice_mode = ui::voice_modes::AGENT.to_string();
        self.show_agent_view(BarState::Loading).await;
        Ok(())
    }

    pub async fn handle_agent_stopped(&mut self) -> Result<(), String> {
        debug!("UI Manager: Handling agent stopped");
        self.is_agent_working = false;
        if self.is_dictation_mode {
            // The dictation stays on the bar; it goes to rest when it ends.
            self.emit_bar_state_update().await;
            return Ok(());
        }
        self.voice_mode = ui::voice_modes::IDLE.to_string();
        if matches!(
            self.bar_state,
            BarState::Submitting
                | BarState::Loading
                | BarState::AgentResponding
                | BarState::Listening
                | BarState::Transcribing
        ) {
            self.set_bar_state(BarState::Default).await;
        }
        Ok(())
    }

    pub async fn handle_agent_cancelled(&mut self) -> Result<(), String> {
        debug!("UI Manager: Handling agent cancelled");
        self.is_agent_working = false;
        self.voice_mode = ui::voice_modes::IDLE.to_string();
        self.is_dictation_mode = false;
        self.transcription_text.clear();
        self.input_value.clear();
        self.last_submitted_value.clear();
        self.current_error = None;
        self.audio_level = 0.0;
        self.set_bar_state(BarState::Default).await;
        Ok(())
    }

    // === TTS FUNCTIONALITY ===

    pub async fn handle_tts_started(&mut self, text: String) -> Result<(), String> {
        debug!("UI Manager: Handling TTS started with text: '{}'", text);
        self.spoken_text = text;
        if self.is_dictation_mode {
            // Juno is held silent while the microphone is open (see
            // `tts::hold_for_capture`); the dictation keeps the bar.
            self.emit_bar_state_update().await;
            return Ok(());
        }
        self.voice_mode = ui::voice_modes::SPEAKING.to_string();
        self.set_bar_state(BarState::Speaking).await;
        Ok(())
    }

    pub async fn handle_tts_finished(&mut self) -> Result<(), String> {
        debug!("UI Manager: Handling TTS finished");
        self.spoken_text.clear();
        if self.is_dictation_mode {
            return Ok(());
        }
        if self.is_agent_working {
            // Done speaking with the run still going: back to the run.
            if self.bar_state == BarState::Speaking {
                self.voice_mode = ui::voice_modes::AGENT.to_string();
                let view = self.agent_view.clone();
                self.set_bar_state(view).await;
            }
        } else if !self.is_always_listening {
            self.voice_mode = ui::voice_modes::IDLE.to_string();
            self.set_bar_state(BarState::Default).await;
        }
        Ok(())
    }

    // === DICTATION FUNCTIONALITY ===

    pub async fn handle_dictation_started(&mut self) -> Result<(), String> {
        debug!("UI Manager: Handling dictation started");
        self.transcription_text.clear();
        self.transcription_provisional = false;
        // Fresh session: never open on the previous session's last level.
        self.audio_level = 0.0;
        self.voice_mode = ui::voice_modes::DICTATION.to_string();
        self.set_bar_state(BarState::Listening).await;
        Ok(())
    }

    pub async fn handle_dictation_partial(
        &mut self,
        partial_text: String,
        provisional: bool,
    ) -> Result<(), String> {
        debug!(
            "UI Manager: Handling dictation partial (provisional={}): '{}'",
            provisional, partial_text
        );
        self.transcription_text = partial_text;
        self.transcription_provisional = provisional;
        self.set_bar_state(BarState::Transcribing).await;
        Ok(())
    }

    pub async fn handle_dictation_finished(&mut self, query: Option<String>) -> Result<(), String> {
        debug!(
            "UI Manager: Handling dictation finished ({} chars)",
            query.as_ref().map_or(0, |q| q.chars().count())
        );

        // Recording has stopped; the state update below carries a flat level.
        self.audio_level = 0.0;

        if let Some(query_text) = query {
            if !query_text.trim().is_empty() {
                // Submit the dictated query
                self.handle_bar_submit(query_text, QueryOrigin::Person)
                    .await?;
            } else {
                // Empty result, return to appropriate state
                if self.is_dictation_mode {
                    self.set_bar_state(BarState::Dictating).await;
                } else {
                    let next = self.resting();
                    self.set_bar_state(next).await;
                }
            }
        } else {
            // No result: back to the dictation if one is still open,
            // otherwise to the run (or to rest when nothing is running).
            if self.is_dictation_mode {
                self.set_bar_state(BarState::Dictating).await;
            } else {
                let next = self.resting();
                self.set_bar_state(next).await;
            }
        }

        self.transcription_text.clear();
        self.transcription_provisional = false;
        Ok(())
    }

    // === FLOATING PANEL FUNCTIONALITY ===

    pub async fn set_panel_click_through(&self, enabled: bool) -> Result<(), String> {
        info!("UI Manager: Setting panel click-through: {}", enabled);

        #[cfg(target_os = "macos")]
        {
            use cocoa::base::{id as cocoa_id, BOOL, NO, YES};
            use dispatch::Queue;
            use objc::{msg_send, sel, sel_impl};

            if let Some(window) = self
                .app_handle
                .get_webview_window(crate::constants::window_labels::FLOATING_PANEL)
            {
                match window.ns_window() {
                    Ok(ns_window_ptr) => {
                        let ns_window = ns_window_ptr as cocoa_id;
                        if !ns_window.is_null() {
                            let ns_window_addr = ns_window as usize;
                            let ignore_events: BOOL = if enabled { YES } else { NO };

                            // NOTE: this catches a Rust panic only. An
                            // Objective-C exception raised by the runtime (bad
                            // selector, deallocated window) is NOT a Rust panic
                            // and unwinds straight past this guard, so the null
                            // check above is what actually protects the call.
                            // Kept because the release profile unwinds again and
                            // a panic here should not kill the app.
                            let result = std::panic::catch_unwind(|| {
                                Queue::main().exec_sync(|| unsafe {
                                    let ns_window = ns_window_addr as cocoa_id;
                                    let _: BOOL =
                                        msg_send![ns_window, setIgnoresMouseEvents: ignore_events];
                                });
                            });

                            match result {
                                Ok(_) => info!("UI Manager: Panel click-through set successfully"),
                                Err(_) => {
                                    return Err("Failed to set panel click-through".to_string())
                                }
                            }
                        }
                    }
                    Err(e) => return Err(format!("Failed to get NSWindow: {}", e)),
                }
            } else {
                return Err("Floating panel window not found".to_string());
            }
        }

        #[cfg(not(target_os = "macos"))]
        {
            return Err("Click-through behavior only supported on macOS".to_string());
        }

        Ok(())
    }

    /// Set the *floating panel's* window level.
    ///
    /// Not the floating bar: that window's level is owned by
    /// `crate::bar_stacking`, which decides it from the situation rather than
    /// taking a number from a caller. Nothing should grow a second way to set
    /// the bar's level here.
    pub async fn set_panel_level(&self, level: i32) -> Result<(), String> {
        info!("UI Manager: Setting panel window level: {}", level);

        #[cfg(target_os = "macos")]
        {
            use cocoa::base::id as cocoa_id;
            use dispatch::Queue;
            use objc::{msg_send, sel, sel_impl};

            if let Some(window) = self
                .app_handle
                .get_webview_window(crate::constants::window_labels::FLOATING_PANEL)
            {
                match window.ns_window() {
                    Ok(ns_window_ptr) => {
                        let ns_window = ns_window_ptr as cocoa_id;
                        if !ns_window.is_null() {
                            let ns_window_addr = ns_window as usize;
                            let safe_level = match level {
                                0 => 0,
                                1 => 1,
                                3 => 3,
                                5 => 5,
                                8 => 8,
                                24 => 24,
                                _ => 3, // Default to floating level
                            };

                            // NOTE: this catches a Rust panic only. An
                            // Objective-C exception raised by the runtime (bad
                            // selector, deallocated window) is NOT a Rust panic
                            // and unwinds straight past this guard, so the null
                            // check above is what actually protects the call.
                            // Kept because the release profile unwinds again and
                            // a panic here should not kill the app.
                            let result = std::panic::catch_unwind(|| {
                                Queue::main().exec_sync(|| unsafe {
                                    let ns_window = ns_window_addr as cocoa_id;
                                    let _: () = msg_send![ns_window, setLevel: safe_level];
                                });
                            });

                            match result {
                                Ok(_) => info!("UI Manager: Panel level set successfully"),
                                Err(_) => return Err("Failed to set panel level".to_string()),
                            }
                        }
                    }
                    Err(e) => return Err(format!("Failed to get NSWindow: {}", e)),
                }
            } else {
                return Err("Floating panel window not found".to_string());
            }
        }

        #[cfg(not(target_os = "macos"))]
        {
            return Err("Window level control only supported on macOS".to_string());
        }

        Ok(())
    }

    // === UTILITY FUNCTIONS ===

    fn should_remain_expanded_for_status(&self) -> bool {
        matches!(
            self.bar_state,
            BarState::Submitting
                | BarState::Loading
                | BarState::Finishing
                | BarState::Success
                | BarState::Speaking
                | BarState::Listening
                | BarState::Transcribing
                | BarState::Dictating
                | BarState::AlwaysListening
                | BarState::Error
                | BarState::AgentResponding
                | BarState::DictationReady
        ) || self.is_agent_working
    }

    // === ELEMENT MANAGEMENT ===

    pub async fn create_element(
        &mut self,
        element_id: String,
        config: UIElementConfig,
    ) -> Result<(), String> {
        debug!("UI Manager: Creating element: {}", element_id);
        self.elements.insert(element_id.clone(), config);

        let state_update = UIStateUpdate {
            element_id: element_id.clone(),
            state: self.get_element_state(&element_id),
            timestamp: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_else(|_| std::time::Duration::from_secs(0))
                .as_millis() as u64,
        };

        if let Err(e) = self
            .app_handle
            .emit(events::ui::ELEMENT_CREATED, &state_update)
        {
            error!("Failed to emit element created event: {}", e);
        }

        Ok(())
    }

    pub async fn update_element(
        &mut self,
        element_id: String,
        config: UIElementConfig,
    ) -> Result<(), String> {
        debug!("UI Manager: Updating element: {}", element_id);
        self.elements.insert(element_id.clone(), config);

        let state_update = UIStateUpdate {
            element_id: element_id.clone(),
            state: self.get_element_state(&element_id),
            timestamp: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_else(|_| std::time::Duration::from_secs(0))
                .as_millis() as u64,
        };

        if let Err(e) = self
            .app_handle
            .emit(events::ui::ELEMENT_UPDATED, &state_update)
        {
            error!("Failed to emit element updated event: {}", e);
        }

        Ok(())
    }

    pub async fn delete_element(&mut self, element_id: String) -> Result<(), String> {
        debug!("UI Manager: Deleting element: {}", element_id);
        self.elements.remove(&element_id);

        if let Err(e) = self
            .app_handle
            .emit(events::ui::ELEMENT_DELETED, &element_id)
        {
            error!("Failed to emit element deleted event: {}", e);
        }

        Ok(())
    }

    pub fn get_element_state(&self, element_id: &str) -> HashMap<String, serde_json::Value> {
        let mut state = HashMap::new();

        // Special handling for floating-bar
        if element_id == ui::element_ids::FLOATING_BAR {
            state.insert(
                "barState".to_string(),
                serde_json::Value::String(self.bar_state.as_str().to_string()),
            );
            state.insert(
                "inputValue".to_string(),
                serde_json::Value::String(self.input_value.clone()),
            );
            state.insert(
                "lastSubmittedValue".to_string(),
                serde_json::Value::String(self.last_submitted_value.clone()),
            );
            state.insert(
                "currentError".to_string(),
                serde_json::to_value(&self.current_error).unwrap_or(serde_json::Value::Null),
            );
            state.insert(
                "transcriptionText".to_string(),
                serde_json::Value::String(self.transcription_text.clone()),
            );
            state.insert(
                "transcriptionProvisional".to_string(),
                serde_json::Value::Bool(self.transcription_provisional),
            );
            state.insert(
                "spokenText".to_string(),
                serde_json::Value::String(self.spoken_text.clone()),
            );
            state.insert(
                "isAgentWorking".to_string(),
                serde_json::Value::Bool(self.is_agent_working),
            );
            state.insert(
                "isDictationMode".to_string(),
                serde_json::Value::Bool(self.is_dictation_mode),
            );
            state.insert(
                "isAlwaysListening".to_string(),
                serde_json::Value::Bool(self.is_always_listening),
            );
            state.insert(
                "audioLevel".to_string(),
                serde_json::Value::Number(
                    serde_json::Number::from_f64(self.audio_level)
                        .unwrap_or(serde_json::Number::from(0)),
                ),
            );
            state.insert(
                "voiceMode".to_string(),
                serde_json::Value::String(self.voice_mode.clone()),
            );
            state.insert(
                "agentState".to_string(),
                serde_json::to_value(&self.agent_state).unwrap_or(serde_json::Value::Null),
            );
        }

        // Add element-specific state from configuration
        if let Some(element_config) = self.elements.get(element_id) {
            state.insert(
                "visible".to_string(),
                serde_json::Value::Bool(element_config.visible),
            );
            state.insert(
                "element_type".to_string(),
                serde_json::Value::String(element_config.element_type.clone()),
            );

            if let Some(position) = &element_config.position {
                state.insert(
                    "position".to_string(),
                    serde_json::to_value(position).unwrap_or(serde_json::Value::Null),
                );
            }

            if let Some(size) = &element_config.size {
                state.insert(
                    "size".to_string(),
                    serde_json::to_value(size).unwrap_or(serde_json::Value::Null),
                );
            }

            // Add custom properties
            for (key, value) in &element_config.properties {
                state.insert(key.clone(), value.clone());
            }
        }

        state
    }
}

// === GLOBAL UI MANAGER ===

static UI_MANAGER: OnceLock<Arc<TokioMutex<UIManager>>> = OnceLock::new();

pub async fn initialize_ui_manager(app_handle: AppHandle) -> Result<(), String> {
    debug!("Initializing UI Manager");

    // Check if already initialized
    if UI_MANAGER.get().is_some() {
        warn!("UI Manager already initialized, skipping duplicate initialization");
        return Ok(());
    }

    let manager = UIManager::new(app_handle.clone()).await?;
    let manager_arc = Arc::new(TokioMutex::new(manager));

    // Store globally
    UI_MANAGER
        .set(manager_arc.clone())
        .map_err(|_| "Failed to set UI manager")?;

    // Set up event listeners
    setup_ui_event_listeners(app_handle, manager_arc).await;

    info!("UI Manager initialized successfully");
    Ok(())
}

pub async fn get_ui_manager() -> Option<Arc<TokioMutex<UIManager>>> {
    UI_MANAGER.get().cloned()
}

/// Whether the bar is at rest with nothing going on: no state of its own, no
/// run, no dictation. What `bar_presence` waits for before it hides a bar it
/// showed.
pub async fn bar_is_resting() -> bool {
    let Some(manager) = get_ui_manager().await else {
        return true;
    };
    let manager = manager.lock().await;
    manager.bar_state == BarState::Default
        && !manager.is_agent_working
        && !manager.is_dictation_mode
}

// === EVENT LISTENERS ===

async fn setup_ui_event_listeners(app_handle: AppHandle, manager: Arc<TokioMutex<UIManager>>) {
    debug!("UI Manager: Setting up event listeners");

    // Complete transition events
    let manager_clone = manager.clone();
    app_handle.listen(
        crate::constants::events::bar::COMPLETE_TRANSITION,
        move |event| {
            let manager = manager_clone.clone();
            safe_spawn_async_task(move || async move {
                let mut manager = manager.lock().await;
                let transition_id = serde_json::from_str::<String>(event.payload()).ok();

                if manager.current_transition_id.as_ref() == transition_id.as_ref() {
                    manager.set_bar_state(BarState::Default).await;
                    manager.current_transition_id = None;
                }
            });
        },
    );

    // Clear error events
    let manager_clone = manager.clone();
    app_handle.listen(crate::constants::events::bar::CLEAR_ERROR, move |event| {
        let manager = manager_clone.clone();
        safe_spawn_async_task(move || async move {
            let mut manager = manager.lock().await;
            let transition_id = serde_json::from_str::<String>(event.payload()).ok();

            if manager.current_transition_id.as_ref() == transition_id.as_ref() {
                manager.current_error = None;
                manager.set_bar_state(BarState::Default).await;
                manager.current_transition_id = None;
            }
        });
    });

    // Agent stream start events
    let manager_clone = manager.clone();
    app_handle.listen(
        crate::constants::events::streaming::STREAM_START,
        move |_event| {
            let manager = manager_clone.clone();
            safe_spawn_async_task(move || async move {
                let mut manager = manager.lock().await;
                if manager.is_agent_working {
                    manager.show_agent_view(BarState::AgentResponding).await;
                }
            });
        },
    );

    // Plugin audio level → bar `audioLevel` (LAC-4080). The backend owns the
    // fold so every bar appearance renders one level from `bar-state-update`
    // instead of each listening to the plugin event itself.
    let manager_clone = manager.clone();
    app_handle.listen(
        crate::constants::events::voice_transcription::AUDIO_LEVEL,
        move |event| {
            let Some(level) = serde_json::from_str::<serde_json::Value>(event.payload())
                .ok()
                .and_then(|payload| payload.get("level").and_then(|l| l.as_f64()))
            else {
                warn!("Ignoring audio-level event with unreadable payload");
                return;
            };
            let manager = manager_clone.clone();
            safe_spawn_async_task(move || async move {
                let mut manager = manager.lock().await;
                manager.handle_audio_level(level).await;
            });
        },
    );

    debug!("UI Manager: Event listeners set up successfully");
}

// === TAURI COMMANDS ===

#[tauri::command]
pub async fn ui_create_element(element_id: String, config: UIElementConfig) -> Result<(), String> {
    debug!(
        "Creating UI element: {} (type: {})",
        element_id, config.element_type
    );

    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        manager.create_element(element_id, config).await
    } else {
        Err("UI Manager not initialized".to_string())
    }
}

#[tauri::command]
pub async fn ui_update_element(element_id: String, config: UIElementConfig) -> Result<(), String> {
    debug!(
        "Updating UI element: {} (type: {})",
        element_id, config.element_type
    );

    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        manager.update_element(element_id, config).await
    } else {
        Err("UI Manager not initialized".to_string())
    }
}

#[tauri::command]
pub async fn ui_delete_element(element_id: String) -> Result<(), String> {
    debug!("Deleting UI element: {}", element_id);

    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        manager.delete_element(element_id).await
    } else {
        Err("UI Manager not initialized".to_string())
    }
}

#[tauri::command]
pub async fn ui_get_element_state(
    element_id: String,
) -> Result<HashMap<String, serde_json::Value>, String> {
    debug!("Getting UI element state: {}", element_id);

    if let Some(manager) = get_ui_manager().await {
        let manager = manager.lock().await;
        Ok(manager.get_element_state(&element_id))
    } else {
        Err("UI Manager not initialized".to_string())
    }
}

#[tauri::command]
pub async fn ui_handle_interaction(
    element_id: String,
    interaction: UIInteractionEvent,
) -> Result<(), String> {
    debug!(
        "Handling interaction for UI element: {} (type: {})",
        element_id, interaction.interaction_type
    );

    if let Some(manager) = get_ui_manager().await {
        let is_bar = is_bar_element(&element_id);

        // Escape is handled before the manager is locked, never inside the
        // match below. The coordinated stop takes this same lock (it moves the
        // bar to `Stopped` and stops dictation through it), and a tokio mutex
        // is not re-entrant: running the stop while holding the guard hung the
        // first Escape forever, left the manager locked so every later bar
        // interaction hung behind it, and left the stop latch set so every
        // later Escape was skipped as "already in progress".
        if is_bar && interaction.interaction_type == ui::interaction_types::ESCAPE {
            debug!("Escape key pressed on bar component: {}", element_id);
            let app_handle = manager.lock().await.app_handle.clone();
            bar_escape_to_idle(&app_handle, "Escape key pressed via UI").await;
            return Ok(());
        }

        // A click on the bar while Claude's own turn ran in a conversation
        // that is not on screen opens that conversation. Also before the
        // lock: loading a conversation emits to every surface.
        if is_bar && interaction.interaction_type == ui::interaction_types::CLICK {
            let app_handle = manager.lock().await.app_handle.clone();
            if let Some(state) = app_handle.try_state::<crate::state::AppState>() {
                if let Err(e) = crate::commands::conversations::open_claude_turn_conversation_for(
                    &app_handle,
                    &state,
                )
                .await
                {
                    debug!(
                        "Could not open the conversation Claude's turn ran in: {}",
                        e
                    );
                }
            }
        }

        let mut manager = manager.lock().await;

        if is_bar {
            match interaction.interaction_type.as_str() {
                ui::interaction_types::CLICK => manager.handle_bar_click().await,
                ui::interaction_types::SUBMIT => {
                    if let Some(data) = &interaction.data {
                        if let Some(value) = data.get("value").and_then(|v| v.as_str()) {
                            manager
                                .handle_bar_submit(value.to_string(), QueryOrigin::Person)
                                .await
                        } else {
                            Err("Submit interaction missing value".to_string())
                        }
                    } else {
                        Err("Submit interaction missing data".to_string())
                    }
                }
                ui::interaction_types::INPUT_CHANGE => {
                    if let Some(data) = &interaction.data {
                        if let Some(value) = data.get("value").and_then(|v| v.as_str()) {
                            manager.handle_bar_input_change(value.to_string()).await
                        } else {
                            Err("Input change interaction missing value".to_string())
                        }
                    } else {
                        Err("Input change interaction missing data".to_string())
                    }
                }
                ui::interaction_types::FOCUS => {
                    if let Some(data) = &interaction.data {
                        if let Some(is_focused) = data.get("isFocused").and_then(|v| v.as_bool()) {
                            manager.handle_bar_focus_change(is_focused).await
                        } else {
                            manager.handle_bar_focus_change(true).await
                        }
                    } else {
                        manager.handle_bar_focus_change(true).await
                    }
                }
                ui::interaction_types::BLUR => manager.handle_bar_input_blur().await,
                ui::interaction_types::INITIALIZE => {
                    // Handle initialization specially - just acknowledge receipt
                    debug!("Initialized bar component: {}", element_id);
                    Ok(())
                }
                _ => {
                    warn!(
                        "Unknown interaction type for bar component: {}",
                        interaction.interaction_type
                    );
                    Ok(())
                }
            }
        } else if element_id == ui::element_ids::FLOATING_PANEL {
            match interaction.interaction_type.as_str() {
                ui::interaction_types::SET_CLICK_THROUGH => {
                    if let Some(data) = &interaction.data {
                        if let Some(enabled) = data.get("enabled").and_then(|v| v.as_bool()) {
                            manager.set_panel_click_through(enabled).await
                        } else {
                            Err("Set click through interaction missing enabled value".to_string())
                        }
                    } else {
                        Err("Set click through interaction missing data".to_string())
                    }
                }
                ui::interaction_types::SET_LEVEL => {
                    if let Some(data) = &interaction.data {
                        if let Some(level) = data.get("level").and_then(|v| v.as_i64()) {
                            manager.set_panel_level(level as i32).await
                        } else {
                            Err("Set level interaction missing level value".to_string())
                        }
                    } else {
                        Err("Set level interaction missing data".to_string())
                    }
                }
                _ => {
                    warn!(
                        "Unknown interaction type for floating panel: {}",
                        interaction.interaction_type
                    );
                    Ok(())
                }
            }
        } else {
            warn!(
                "Interaction handling not implemented for element: {}",
                element_id
            );
            Ok(())
        }
    } else {
        Err("UI Manager not initialized".to_string())
    }
}

/// Every bar appearance reports interactions under one of these ids.
fn is_bar_element(element_id: &str) -> bool {
    element_id == ui::element_ids::FLOATING_BAR
        || element_id == ui::element_ids::APP_BAR
        || element_id == ui::element_ids::VOICE_AI_BAR
        || element_id == ui::element_ids::DYNAMIC_BAR
}

/// # One Escape, for every appearance
///
/// Stop whatever is running, then put the bar back to the idle bar. Both
/// routes a press arrives on end here: the bar's own keydown (reported as the
/// `escape` interaction) and the passive stop-key monitor. Neither holds the
/// UI manager lock while the stop runs, because the stop takes it.
///
/// The stop is skipped only for a bar that is just a composer (or already at
/// rest) with nothing running, so closing an empty line does not tear down
/// voice triggers and timers for nothing. Any working state runs the stop even
/// if the run has not registered yet (a query accepted a moment ago). Either
/// way the bar ends at rest, and a press on a bar already at rest changes
/// nothing.
pub async fn bar_escape_to_idle(app_handle: &AppHandle, reason: &str) {
    // An open dictation is cancelled on its own, and its end puts the bar back
    // on the run underneath, so there is nothing more for this press to do.
    if crate::commands::dictation::escape_spent_on_dictation(app_handle).await {
        return;
    }
    let state = match get_ui_manager().await {
        Some(manager) => manager.lock().await.bar_state.clone(),
        None => BarState::Default,
    };
    if escape_stops_work(&state)
        || crate::commands::escape_key_coordinator::something_to_stop(app_handle).await
    {
        let coordinator = crate::commands::stop_coordinator::get_stop_coordinator();
        if let Err(e) = coordinator.stop_all_operations(app_handle, reason).await {
            error!("Escape: coordinated stop failed: {}", e);
        }
    }
    if let Some(manager) = get_ui_manager().await {
        manager.lock().await.escape_to_idle().await;
    }
}

// === FLOATING BAR CONFIGURATION COMMANDS ===

/// The bar's config straight from settings, without the UI manager.
///
/// The bar's page now loads before the UI manager has finished initializing
/// (it is built first, and nothing heavy is in front of it), so a read that
/// needed the manager could fail and draw the default look over a saved one.
/// Unreadable settings give the defaults, as the manager's own load does.
pub fn bar_config_now(app_handle: &AppHandle) -> FloatingBarConfig {
    let config = crate::settings::manager::SettingsManager::new(app_handle.clone())
        .and_then(|manager| manager.floating_bar_settings_now())
        .map(|settings| UIManager::convert_settings_to_config(&settings))
        .unwrap_or_default();
    as_drawn(app_handle, config)
}

/// The config as the bar should draw it: a beta look while beta features are
/// off (or a hidden one) becomes the default look. Applied wherever the config
/// leaves Rust, never to what is saved, so turning beta back on restores the
/// look the person picked.
pub fn as_drawn(app_handle: &AppHandle, mut config: FloatingBarConfig) -> FloatingBarConfig {
    let beta_on = crate::settings::beta_features_active(app_handle);
    config.bar_appearance =
        ui::bar_appearances::effective(&config.bar_appearance, beta_on).to_string();
    config
}

/// Tell the bar (and Settings) the config to draw now. Beta features changed,
/// so a beta look may have to give way to the default, or come back.
pub fn announce_bar_config(app_handle: &AppHandle) {
    let config = bar_config_now(app_handle);
    if let Err(e) = app_handle.emit(events::bar::CONFIG_CHANGED, &config) {
        warn!("Failed to emit config change event: {}", e);
    }
}

/// Take the bar's config from settings again, and tell the bar.
///
/// The UI manager keeps its own copy of the config, loaded at launch, and
/// answers `ui_get_bar_config` from it. A write to the settings store that
/// does not go through `ui_set_bar_config` (a reset to defaults) left that
/// copy as it was: the bar kept its old look, Settings kept offering it, and
/// the next appearance change wrote the old copy's other fields back over the
/// reset.
pub async fn reload_bar_config(app_handle: &AppHandle) {
    match UIManager::load_bar_config(app_handle).await {
        Ok(fresh) => {
            if let Some(manager) = get_ui_manager().await {
                manager.lock().await.bar_config = fresh;
            }
        }
        Err(e) => warn!("Could not reload the bar's config: {}", e),
    }
    announce_bar_config(app_handle);
}

#[tauri::command]
pub async fn ui_get_bar_config(app_handle: AppHandle) -> Result<FloatingBarConfig, String> {
    debug!("Getting floating bar configuration");

    if let Some(manager) = get_ui_manager().await {
        let manager = manager.lock().await;
        Ok(as_drawn(&app_handle, manager.bar_config.clone()))
    } else {
        // Not up yet at launch: the settings are the same source it loads from.
        Ok(bar_config_now(&app_handle))
    }
}

#[tauri::command]
pub async fn ui_set_bar_config(
    app_handle: AppHandle,
    config: FloatingBarConfig,
) -> Result<(), String> {
    debug!("Setting floating bar configuration: {:?}", config);

    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        manager.bar_config = config.clone();
        manager.save_bar_config().await?;
        let drawn = as_drawn(&app_handle, config);

        // The bar window is not navigated on an appearance change. Every bar
        // route renders `BarHost`, which swaps the component when this event
        // arrives; a navigation only reloaded the page (a blank window, a cold
        // fetch of the orb and avatar chunks, and a second settings load whose
        // failure toast surfaced in the settings window).
        if let Err(e) = manager.app_handle.emit(events::bar::CONFIG_CHANGED, &drawn) {
            warn!("Failed to emit config change event: {}", e);
        }
        drop(manager);

        // Switching to a look that holds the big chat itself puts the chat
        // window away, so the same conversation is not on screen twice.
        if ui::bar_appearances::owns_full_chat(&drawn.bar_appearance)
            && crate::window_management::WindowManager::is_window_visible(
                &app_handle,
                crate::constants::ui::window_labels::MAIN,
            )
        {
            if let Err(e) = crate::window_management::close_main_window(app_handle.clone()).await {
                warn!("Could not put the chat window away for the Island: {}", e);
            }
        }

        Ok(())
    } else {
        Err("UI Manager not initialized".to_string())
    }
}

// === PANEL SPECIFIC COMMANDS ===

#[tauri::command]
pub async fn ui_set_panel_click_through(enabled: bool) -> Result<(), String> {
    debug!("Setting panel click-through: {}", enabled);

    if let Some(manager) = get_ui_manager().await {
        let manager = manager.lock().await;
        manager.set_panel_click_through(enabled).await
    } else {
        Err("UI Manager not initialized".to_string())
    }
}

#[tauri::command]
pub async fn ui_set_panel_level(level: i32) -> Result<(), String> {
    debug!("Setting panel level: {}", level);

    if let Some(manager) = get_ui_manager().await {
        let manager = manager.lock().await;
        manager.set_panel_level(level).await
    } else {
        Err("UI Manager not initialized".to_string())
    }
}

// === EXTERNAL EVENT HANDLERS (for integration with other systems) ===

pub async fn handle_agent_started(_app_handle: &AppHandle) {
    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        if let Err(e) = manager.handle_agent_started().await {
            error!("Failed to handle agent started: {}", e);
        }
    }
}

pub async fn handle_agent_stopped(_app_handle: &AppHandle) {
    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        if let Err(e) = manager.handle_agent_stopped().await {
            error!("Failed to handle agent stopped: {}", e);
        }
    }
}

pub async fn handle_agent_cancelled(_app_handle: &AppHandle) {
    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        if let Err(e) = manager.handle_agent_cancelled().await {
            error!("Failed to handle agent cancelled: {}", e);
        }
    }
}

/// Set the bar to the Stopping state immediately for instant visual feedback.
/// Called from the escape key handler before the stop coordinator begins cleanup.
pub async fn set_stopping_state() {
    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        manager.agent_state = Some("stopping".to_string());
        manager.current_error = None;
        manager.set_bar_state(BarState::Stopping).await;
    }
}

pub async fn handle_backend_response(
    _app_handle: &AppHandle,
    response_text: Option<String>,
    agent_state: String,
) {
    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        if let Err(e) = manager
            .handle_backend_response(response_text, agent_state)
            .await
        {
            error!("Failed to handle backend response: {}", e);
        }
    }
}

pub async fn handle_dictation_mode_change(_app_handle: &AppHandle, is_active: bool) {
    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        if let Err(e) = manager.handle_dictation_mode_change(is_active).await {
            error!("Failed to handle dictation mode change: {}", e);
        }
    }
}

pub async fn handle_always_listening_change(_app_handle: &AppHandle, is_active: bool) {
    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        if let Err(e) = manager.handle_always_listening_change(is_active).await {
            error!("Failed to handle always listening change: {}", e);
        }
    }
}

/// The `agent-query-ready` payload. The origin rides along so the listener
/// knows whether the person wrote this message.
fn query_payload(query: &str, origin: QueryOrigin) -> serde_json::Value {
    match origin {
        QueryOrigin::Person => serde_json::json!({ "query": query, "origin": "person" }),
        QueryOrigin::Other => serde_json::json!({ "query": query }),
    }
}

pub async fn handle_tts_started(_app_handle: &AppHandle, text: String) {
    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        if let Err(e) = manager.handle_tts_started(text).await {
            error!("Failed to handle TTS started: {}", e);
        }
    }
}

pub async fn handle_tts_finished(_app_handle: &AppHandle) {
    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        if let Err(e) = manager.handle_tts_finished().await {
            error!("Failed to handle TTS finished: {}", e);
        }
    }
}

/// Mirror a query that `submit_query` has accepted in the floating bar.
pub async fn handle_query_accepted(_app_handle: &AppHandle, query: String) {
    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        if let Err(e) = manager.handle_submit_visual_only(query).await {
            error!("Failed to mirror accepted query in bar: {}", e);
        }
    }
}

/// Dispatch a user query from any UI surface (chat input, example prompt,
/// agent-rendered component) through the unified submission pipeline.
///
/// The bar enters `Submitting` immediately, then the `agent-query-ready`
/// listener runs `submit_query`, which announces the user message to every
/// window and executes the agent. Resolves as soon as the query is accepted,
/// not when the run finishes. Without a UI manager the event is emitted
/// directly so the query is never dropped.
///
/// Trust boundary: `origin` is asserted by the caller. The webview is Juno's
/// own bundled UI, so a `"person"` claim is trusted the way every other
/// `invoke()` from it is; there is no stronger signal available to a command.
/// What bounds the damage is that the only thing `person` unlocks is a
/// length-capped line in Memory that the person can see and delete.
#[tauri::command]
pub async fn dispatch_query(
    query: String,
    // Pictures pasted into the composer, as base64 data URLs.
    images: Option<Vec<String>>,
    // The conversation the message belongs to. A card pressed in one
    // conversation while another is on screen names its own; with none, the
    // message goes to the conversation on screen as before (LAC-9837).
    conversation: Option<String>,
    // The id of a CLI setup card's saved message. Spent only once the send is
    // accepted, so a failed switch leaves it for the next press (LAC-9849).
    retry_id: Option<String>,
    // Who is sending: `"person"` from the composer, nothing from a rendered
    // component. Only the person's own message may write to Juno's memory.
    origin: Option<String>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    use tauri::Manager;
    let origin = QueryOrigin::from_payload(origin.as_deref());
    dispatch_in_order(
        conversation,
        retry_id,
        |id| {
            let app_handle = app_handle.clone();
            async move {
                // Never fall through on failure: sending A's message into B is
                // the bug this parameter exists to prevent.
                let state = app_handle
                    .try_state::<crate::state::AppState>()
                    .ok_or("Juno is not ready yet")?;
                crate::commands::conversations::ensure_live(&app_handle, &state, id).await
            }
        },
        || send_accepted_query(query, images, origin, &app_handle),
        |retry_id| crate::agent::providers::cli_setup::finish_retry(&retry_id),
    )
    .await
}

/// The order `dispatch_query` guarantees: switch, then send, then spend the
/// saved message. A failure stops the chain, so a refused switch sends nothing
/// and a refused send keeps the message for the next press.
async fn dispatch_in_order<S, SFut, M, MFut, F>(
    conversation: Option<String>,
    retry_id: Option<String>,
    switch: S,
    send: M,
    finish: F,
) -> Result<(), String>
where
    S: FnOnce(String) -> SFut,
    SFut: std::future::Future<Output = Result<(), String>>,
    M: FnOnce() -> MFut,
    MFut: std::future::Future<Output = Result<(), String>>,
    F: FnOnce(String),
{
    if let Some(id) = conversation.filter(|id| !id.is_empty()) {
        if let Err(e) = switch(id).await {
            // A deleted conversation can never be retried: spend the saved
            // message so the card does not say "gone" on every press.
            if e == crate::commands::conversations::CONVERSATION_GONE {
                if let Some(retry_id) = retry_id {
                    finish(retry_id);
                }
            }
            return Err(e);
        }
    }
    send().await?;
    if let Some(retry_id) = retry_id {
        finish(retry_id);
    }
    Ok(())
}

async fn send_accepted_query(
    query: String,
    images: Option<Vec<String>>,
    origin: QueryOrigin,
    app_handle: &tauri::AppHandle,
) -> Result<(), String> {
    // An image on its own is a perfectly good message: "what is this?".
    let has_images = images.as_ref().is_some_and(|i| !i.is_empty());
    if query.trim().is_empty() && !has_images {
        return Ok(());
    }

    // Straight to the agent when there are attachments. The bar-submit path
    // carries only a string, and silently dropping the picture someone just
    // pasted is worse than not offering to paste at all.
    if !has_images {
        if let Some(manager) = get_ui_manager().await {
            let mut manager = manager.lock().await;
            return manager.handle_bar_submit(query, origin).await;
        }
    }
    app_handle
        .emit(events::agent::QUERY_READY, {
            let mut payload = query_payload(&query, origin);
            payload["images"] = serde_json::json!(images);
            payload
        })
        .map_err(|e| format!("Failed to dispatch query: {}", e))
}

pub async fn handle_dictation_started(_app_handle: &AppHandle) {
    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        if let Err(e) = manager.handle_dictation_started().await {
            error!("Failed to handle dictation started: {}", e);
        }
    }
}

pub async fn handle_dictation_partial(
    _app_handle: &AppHandle,
    partial_text: String,
    provisional: bool,
) {
    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        if let Err(e) = manager
            .handle_dictation_partial(partial_text, provisional)
            .await
        {
            error!("Failed to handle dictation partial: {}", e);
        }
    }
}

pub async fn handle_dictation_finished(_app_handle: &AppHandle, query: Option<String>) {
    if let Some(manager) = get_ui_manager().await {
        let mut manager = manager.lock().await;
        if let Err(e) = manager.handle_dictation_finished(query).await {
            error!("Failed to handle dictation finished: {}", e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LAC-4080: a level event while listening changes the emitted
    /// `audioLevel`; after the mic closes it is 0.
    #[test]
    fn level_event_moves_audio_level_and_zeroes_after_mic_close() {
        let mut folder = AudioLevelFolder::default();
        let t0 = Instant::now();

        // Mic open: the level passes through and would be emitted.
        assert_eq!(folder.fold(0.6, true, 0.0, t0), Some(0.6));

        // A second event inside the throttle window is dropped (bounded
        // rate, never per sample).
        assert_eq!(
            folder.fold(0.9, true, 0.6, t0 + Duration::from_millis(10)),
            None
        );

        // Past the window it passes again.
        assert_eq!(
            folder.fold(0.4, true, 0.6, t0 + Duration::from_millis(60)),
            Some(0.4)
        );

        // Mic closed: any level folds to silence, emitted exactly once...
        assert_eq!(
            folder.fold(0.8, false, 0.4, t0 + Duration::from_millis(120)),
            Some(0.0)
        );
        // ...and not re-emitted while the bar already sits at baseline.
        assert_eq!(
            folder.fold(0.8, false, 0.0, t0 + Duration::from_millis(180)),
            None
        );
    }

    /// Escape from any non-resting state lands on the idle bar; from a
    /// resting state it changes nothing, so repeated presses are harmless.
    #[test]
    fn escape_returns_every_state_to_idle_and_is_idempotent() {
        use BarState::*;
        let busy = [
            Expanding,
            Input,
            Shrinking,
            Submitting,
            Loading,
            Success,
            Error,
            Speaking,
            Listening,
            Transcribing,
            Dictating,
            Finishing,
            AgentResponding,
            Stopping,
        ];
        for state in busy {
            let first = escape_target(&state);
            assert_eq!(first, Some(Default), "{:?} must return to idle", state);
            // The second press sees the state the first one produced.
            assert_eq!(escape_target(&first.unwrap()), None);
        }
        for resting in [Default, DictationReady, AlwaysListening] {
            assert_eq!(escape_target(&resting), None, "{:?} is at rest", resting);
        }
    }

    /// A composer is closed without a coordinated stop; anything working
    /// is stopped even if the run has not registered yet.
    #[test]
    fn escape_stops_work_only_when_the_bar_is_working() {
        use BarState::*;
        for quiet in [
            Default,
            DictationReady,
            AlwaysListening,
            Expanding,
            Input,
            Shrinking,
        ] {
            assert!(
                !escape_stops_work(&quiet),
                "{:?} has nothing to stop",
                quiet
            );
        }
        for busy in [
            Submitting,
            Loading,
            AgentResponding,
            Listening,
            Dictating,
            Transcribing,
            Speaking,
            Finishing,
            Stopping,
            Error,
            Success,
        ] {
            assert!(escape_stops_work(&busy), "{:?} must be stopped", busy);
        }
    }

    /// The deadlock that made Escape dead in the shipping app: the escape
    /// interaction ran the coordinated stop while holding the UI manager
    /// guard, and the stop takes that same guard. Pin that Escape is routed
    /// before the lock, and that the locked match never runs the stop.
    #[test]
    fn escape_never_runs_the_stop_under_the_manager_lock() {
        let src = include_str!("ui_commands.rs");
        let start = src
            .find("pub async fn ui_handle_interaction(")
            .expect("ui_handle_interaction exists");
        let end = start + src[start..].find("\n}\n").expect("function ends");
        let body = &src[start..end];
        let escape_at = body
            .find("bar_escape_to_idle(")
            .expect("Escape is routed to bar_escape_to_idle");
        let locked_at = body
            .find("let mut manager = manager.lock().await;")
            .expect("the interaction match takes the lock");
        assert!(
            escape_at < locked_at,
            "Escape must be handled before the manager guard is taken"
        );
        assert!(
            !body.contains("stop_all_operations"),
            "the coordinated stop must never run inside ui_handle_interaction"
        );
    }

    #[test]
    fn a_dictation_ending_over_a_running_agent_returns_to_the_run() {
        // Commit: the final result arrives with the bar on the decode
        // spinner. Before, this went to Default and hid the run.
        let resting = resting_state(true, &BarState::AgentResponding, false);
        assert_eq!(resting, BarState::AgentResponding);
        assert_eq!(
            state_after_dictation(&BarState::Transcribing, false, true, resting.clone()),
            Some(BarState::AgentResponding)
        );
        // Cancel, short tap, Escape: the bar is still on Dictating. Before,
        // it stayed there for the rest of the run.
        assert_eq!(
            state_after_dictation(&BarState::Dictating, true, true, resting),
            Some(BarState::AgentResponding)
        );
    }

    #[test]
    fn a_run_that_has_not_streamed_yet_comes_back_as_working() {
        assert_eq!(
            resting_state(true, &BarState::Loading, false),
            BarState::Loading
        );
        assert_eq!(
            resting_state(true, &BarState::Submitting, false),
            BarState::Submitting
        );
    }

    #[test]
    fn juno_still_speaking_wins_when_the_dictation_ends() {
        assert_eq!(
            resting_state(true, &BarState::AgentResponding, true),
            BarState::Speaking
        );
        assert_eq!(
            resting_state(false, &BarState::Loading, true),
            BarState::Speaking
        );
    }

    #[test]
    fn with_nothing_running_a_dictation_ends_at_rest() {
        let resting = resting_state(false, &BarState::AgentResponding, false);
        assert_eq!(resting, BarState::Default);
        for current in [
            BarState::Dictating,
            BarState::Transcribing,
            BarState::Input,
            BarState::Error,
        ] {
            assert_eq!(
                state_after_dictation(&current, false, false, resting.clone()),
                Some(BarState::Default),
                "unchanged from before: no run means rest, from {:?}",
                current
            );
        }
    }

    #[test]
    fn a_stale_dictation_end_leaves_a_working_bar_alone() {
        // A cleanup path announcing "dictation over" when none was open must
        // not collapse what the run put on the bar.
        for current in [BarState::Input, BarState::Error, BarState::Finishing] {
            assert_eq!(
                state_after_dictation(&current, false, true, BarState::Loading),
                None,
                "{:?} is not the dictation's to clear",
                current
            );
        }
    }

    #[test]
    fn the_runs_reports_never_take_the_bar_from_an_open_dictation() {
        // Pinned by source: each agent-side handler checks the dictation
        // flag before it touches `bar_state`. A handler that sets the bar
        // unconditionally is how the dictation display was knocked off.
        let src = include_str!("ui_commands.rs");
        for handler in [
            "pub async fn handle_agent_stopped(&mut self)",
            "pub async fn handle_backend_response(\n        &mut self,",
            "pub async fn handle_tts_started(&mut self, text: String)",
            "pub async fn handle_tts_finished(&mut self)",
        ] {
            let start = src.find(handler).expect("handler exists");
            let body = &src[start..start + src[start..].find("\n    }\n").expect("ends")];
            let guard = body
                .find("if self.is_dictation_mode {")
                .unwrap_or_else(|| panic!("{} checks the dictation flag", handler));
            if let Some(set) = body.find("self.set_bar_state(") {
                assert!(guard < set, "{} guards before it sets the bar", handler);
            }
        }
        // Started, submitted and streaming go through `show_agent_view`,
        // which remembers the state and shows it only with no dictation open.
        let start = src.find("async fn show_agent_view(").expect("exists");
        let body = &src[start..start + src[start..].find("\n    }\n").expect("ends")];
        assert!(body.contains("if self.is_dictation_mode {"));
        assert!(body.contains("self.agent_view = state.clone();"));
    }

    #[test]
    fn silence_reset_bypasses_the_throttle() {
        let mut folder = AudioLevelFolder::default();
        let t0 = Instant::now();
        assert_eq!(folder.fold(0.6, true, 0.0, t0), Some(0.6));
        // The plugin's end-of-recording 0.0 lands mid-window and still parks
        // the waveform immediately.
        assert_eq!(
            folder.fold(0.0, true, 0.6, t0 + Duration::from_millis(5)),
            Some(0.0)
        );
    }

    #[test]
    fn out_of_range_levels_are_clamped() {
        let mut folder = AudioLevelFolder::default();
        let t0 = Instant::now();
        assert_eq!(folder.fold(3.7, true, 0.0, t0), Some(1.0));
        assert_eq!(
            folder.fold(-0.5, true, 1.0, t0 + Duration::from_millis(60)),
            Some(0.0)
        );
    }
}

#[cfg(test)]
mod dispatch_order_tests {
    use super::dispatch_in_order;
    use std::sync::Mutex;

    fn log() -> Mutex<Vec<&'static str>> {
        Mutex::new(Vec::new())
    }

    #[tokio::test]
    async fn switch_then_send_then_finish() {
        let calls = log();
        let result = dispatch_in_order(
            Some("a".into()),
            Some("r".into()),
            |_| async {
                calls.lock().unwrap().push("switch");
                Ok(())
            },
            || async {
                calls.lock().unwrap().push("send");
                Ok(())
            },
            |_| calls.lock().unwrap().push("finish"),
        )
        .await;
        assert_eq!(result, Ok(()));
        assert_eq!(*calls.lock().unwrap(), vec!["switch", "send", "finish"]);
    }

    #[tokio::test]
    async fn a_refused_switch_sends_nothing_and_keeps_the_message() {
        let calls = log();
        let result = dispatch_in_order(
            Some("a".into()),
            Some("r".into()),
            |_| async { Err("gone".to_string()) },
            || async {
                calls.lock().unwrap().push("send");
                Ok(())
            },
            |_| calls.lock().unwrap().push("finish"),
        )
        .await;
        assert_eq!(result, Err("gone".to_string()));
        assert!(calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_deleted_conversation_spends_the_message_and_sends_nothing() {
        let calls = log();
        let result = dispatch_in_order(
            Some("a".into()),
            Some("r".into()),
            |_| async { Err(crate::commands::conversations::CONVERSATION_GONE.to_string()) },
            || async {
                calls.lock().unwrap().push("send");
                Ok(())
            },
            |_| calls.lock().unwrap().push("finish"),
        )
        .await;
        assert_eq!(
            result,
            Err(crate::commands::conversations::CONVERSATION_GONE.to_string())
        );
        assert_eq!(*calls.lock().unwrap(), vec!["finish"]);
    }

    #[tokio::test]
    async fn a_refused_send_keeps_the_message() {
        let calls = log();
        let result = dispatch_in_order(
            None,
            Some("r".into()),
            |_| async {
                calls.lock().unwrap().push("switch");
                Ok(())
            },
            || async { Err("no".to_string()) },
            |_| calls.lock().unwrap().push("finish"),
        )
        .await;
        assert_eq!(result, Err("no".to_string()));
        assert!(calls.lock().unwrap().is_empty());
    }
}
