use crate::constants::errors::prefixes::STOP_COORDINATOR as STOP_COORDINATOR_PREFIX;
use crate::constants::errors::templates::FAILED_TO_EMIT;
use crate::constants::events;
use crate::state::AppState;
use once_cell::sync::Lazy;
use std::collections::HashSet;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::Instant;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::RwLock;
use tracing::{debug, info, warn};

/// Helper function to format error messages with proper template substitution
fn format_error(template: &str, context: &str, error: impl std::fmt::Display) -> String {
    template
        .replacen("{}", context, 1)
        .replacen("{}", &error.to_string(), 1)
}

/// Holds the "a cleanup is running" latch and puts it down on the way out,
/// however the way out happens.
///
/// `stop_all_operations` used to clear the latch on the line after the cleanup
/// returned. That line is not reached when the cleanup panics, and it is not
/// reached when the task is dropped mid-await (a cancelled spawn, an app
/// shutting down) — and the latch is what every later press of the stop key is
/// refused by. One such exit and Escape did nothing at all for the rest of the
/// run, with no error anywhere to say why: `try_start_cleanup` simply answered
/// "already in progress" forever.
///
/// A latch whose release is a statement can be skipped. One whose release is a
/// `Drop` cannot. Nothing calls this; holding it is the whole contract, which
/// is why it takes no methods and why the binding is `let _latch` rather than
/// `let _`: `let _` would drop it immediately and release the latch before the
/// cleanup it is guarding has run.
struct CleanupLatch(Arc<AtomicBool>);

impl Drop for CleanupLatch {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// What a coordinated stop ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopScope {
    /// Everything Escape can stop.
    Everything,
    /// Juno's work only; an open dictation carries on.
    KeepDictation,
}

/// Centralized stop coordinator to prevent race conditions and cascading cleanup operations
pub struct StopCoordinator {
    /// Track active operations to prevent redundant stops
    active_operations: Arc<RwLock<HashSet<String>>>,
    /// Track cleanup operations in progress
    cleanup_in_progress: Arc<AtomicBool>,
    /// Last cleanup timestamp to prevent rapid successive cleanups
    last_cleanup: Arc<Mutex<Option<Instant>>>,
    /// Operation counter for unique operation IDs
    operation_counter: Arc<AtomicU64>,
    /// Emergency stop flag
    emergency_stop_active: Arc<AtomicBool>,
}

#[allow(clippy::new_without_default)]
impl StopCoordinator {
    pub fn new() -> Self {
        Self {
            active_operations: Arc::new(RwLock::new(HashSet::new())),
            cleanup_in_progress: Arc::new(AtomicBool::new(false)),
            last_cleanup: Arc::new(Mutex::new(None)),
            operation_counter: Arc::new(AtomicU64::new(1)),
            emergency_stop_active: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Atomically try to start cleanup, preventing concurrent runs.
    /// Returns true if cleanup was successfully started, false if already in progress.
    /// NOTE: No time-based debounce — the CAS guard prevents concurrent runs while
    /// allowing sequential ones. A user pressing Escape should never be silently dropped.
    async fn try_start_cleanup(&self) -> bool {
        // Atomically try to set cleanup_in_progress from false to true
        let was_already_in_progress = self
            .cleanup_in_progress
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err();

        if was_already_in_progress {
            debug!("[StopCoordinator] Cleanup already in progress, skipping");
            return false;
        }

        // Update timestamp for diagnostics only (not used for gating)
        if let Ok(mut last_cleanup_guard) = self.last_cleanup.lock() {
            *last_cleanup_guard = Some(Instant::now());
        }

        true
    }

    /// Register an operation to track its lifecycle
    pub async fn register_operation(&self, operation_type: &str) -> String {
        let operation_id = format!(
            "{}_{}",
            operation_type,
            self.operation_counter.fetch_add(1, Ordering::SeqCst)
        );
        let mut operations = self.active_operations.write().await;
        operations.insert(operation_id.clone());
        debug!("[StopCoordinator] Registered operation: {}", operation_id);
        operation_id
    }

    /// Unregister an operation when it completes
    pub async fn unregister_operation(&self, operation_id: &str) {
        let mut operations = self.active_operations.write().await;
        operations.remove(operation_id);
        debug!("[StopCoordinator] Unregistered operation: {}", operation_id);
    }

    /// Check if a specific operation type is already active
    pub async fn is_operation_active(&self, operation_type: &str) -> bool {
        let operations = self.active_operations.read().await;
        operations.iter().any(|op| op.starts_with(operation_type))
    }

    /// Atomically check if an operation type is active and register a new one if not
    /// Returns Some(operation_id) if successfully registered, None if already active
    pub async fn try_register_operation(&self, operation_type: &str) -> Option<String> {
        let mut operations = self.active_operations.write().await;

        // Check if operation type is already active
        if operations.iter().any(|op| op.starts_with(operation_type)) {
            debug!(
                "[StopCoordinator] Operation type '{}' already active, skipping registration",
                operation_type
            );
            return None;
        }

        // Register the new operation atomically
        let operation_id = format!(
            "{}_{}",
            operation_type,
            self.operation_counter.fetch_add(1, Ordering::SeqCst)
        );
        operations.insert(operation_id.clone());
        debug!(
            "[StopCoordinator] Atomically registered operation: {}",
            operation_id
        );
        Some(operation_id)
    }

    /// Coordinated stop all operations with deduplication
    pub async fn stop_all_operations(
        &self,
        app_handle: &AppHandle,
        reason: &str,
    ) -> Result<String, String> {
        self.stop(app_handle, reason, StopScope::Everything).await
    }

    /// Stop Juno's work and leave an open dictation running.
    ///
    /// Escape takes the newest layer off first. When Juno started a turn while
    /// the person was already dictating, the turn is that layer: her run, her
    /// voice and her monitors stop, and the microphone, the dictation's claim on
    /// the stop key and its place on the bar all stay.
    pub async fn stop_work_keeping_dictation(
        &self,
        app_handle: &AppHandle,
        reason: &str,
    ) -> Result<String, String> {
        self.stop(app_handle, reason, StopScope::KeepDictation)
            .await
    }

    async fn stop(
        &self,
        app_handle: &AppHandle,
        reason: &str,
        scope: StopScope,
    ) -> Result<String, String> {
        info!("[StopCoordinator] Stop requested ({:?}): {}", scope, reason);

        // Atomically try to start cleanup
        if !self.try_start_cleanup().await {
            return Ok("Cleanup skipped - already in progress".to_string());
        }

        // The latch is released by `Drop`, not by a statement further down.
        // See [`CleanupLatch`].
        let _latch = CleanupLatch(Arc::clone(&self.cleanup_in_progress));

        // Register this cleanup operation
        let cleanup_id = self.register_operation("cleanup").await;

        let result = self
            .perform_coordinated_cleanup(app_handle, reason, scope)
            .await;

        self.unregister_operation(&cleanup_id).await;

        result
    }

    /// Perform the actual coordinated cleanup
    async fn perform_coordinated_cleanup(
        &self,
        app_handle: &AppHandle,
        reason: &str,
        scope: StopScope,
    ) -> Result<String, String> {
        let keep_dictation = scope == StopScope::KeepDictation;
        info!(
            "[StopCoordinator] Performing coordinated cleanup: {}",
            reason
        );

        // Clear all non-cleanup operations to prevent stale entries from blocking critical steps
        {
            let mut operations = self.active_operations.write().await;
            let stale_ops: Vec<String> = operations
                .iter()
                .filter(|op| !op.starts_with("cleanup"))
                .cloned()
                .collect();
            for op in &stale_ops {
                debug!(
                    "[StopCoordinator] Clearing stale operation before cleanup: {}",
                    op
                );
                operations.remove(op);
            }
        }

        let app_state = app_handle.state::<AppState>();
        let mut cleanup_results = Vec::new();

        // 0. Queued messages go back to the text box, before anything is
        // cancelled: a stopped run ending must find nothing left to send.
        crate::message_queue::return_to_composer(app_handle);

        // 1. Stop TTS immediately (highest priority)
        if let Some(tts_op_id) = self.try_register_operation("tts_stop").await {
            info!("[StopCoordinator] Stopping TTS");
            crate::tts::stop_speech();
            // Every voice session ends below, and with it any hold on Juno's
            // voice. Released here too so a stop never leaves her held. A
            // dictation that stays open keeps its hold: her voice would
            // otherwise be recorded into it.
            if !keep_dictation {
                crate::tts::release_after_capture();
            }

            // Emit TTS stop event once
            self.emit_tts_stop_event(app_handle);
            cleanup_results.push("TTS stopped".to_string());
            self.unregister_operation(&tts_op_id).await;
        }

        // 2. Signal agent cancellation
        if let Some(agent_op_id) = self.try_register_operation("agent_stop").await {
            info!("[StopCoordinator] Signaling agent cancellation");

            // Parallel sessions (LAC-1432): escape/stop targets only the
            // FOCUSED session so background agents keep working. The global
            // cancel signal remains the fallback when no session is
            // registered (legacy paths, headless runs).
            let cancelled_focused = match app_state.agent_sessions().cancel_focused().await {
                Ok(cancelled) => cancelled,
                Err(e) => {
                    warn!("[StopCoordinator] Failed to cancel focused session: {}", e);
                    false
                }
            };
            if cancelled_focused {
                cleanup_results.push("Focused agent session cancelled".to_string());
            } else {
                let cancel_requested = *app_state.cancel_rx.borrow();
                if !cancel_requested {
                    app_state.signal_cancel();
                    cleanup_results.push("Agent cancellation signaled".to_string());
                }
            }

            // The global "is executing" flag serves the whole app, not just
            // the focused session. Only clear it when no OTHER session is
            // still running — the cancelled session itself may linger in the
            // registry until its run tears down, hence <= 1 rather than == 0.
            // (Its own run clears the flag again on exit.) Today the queue
            // serializes runs so this gate is a no-op, but once LAC-1432
            // lifts the cap, clearing unconditionally would switch off
            // execution UI while background agents are still working.
            if !cancelled_focused || app_state.agent_sessions().len().await <= 1 {
                app_state.mark_agent_execution_finished();
            }
            self.unregister_operation(&agent_op_id).await;
        }

        // 3. Stop dictation through state manager
        // Skipped when the dictation is the layer this press leaves in place.
        let dictation_op = if keep_dictation {
            None
        } else {
            self.try_register_operation("dictation_stop").await
        };
        if let Some(dictation_op_id) = dictation_op {
            info!("[StopCoordinator] Stopping dictation");

            if let Err(e) =
                crate::commands::dictation_state_manager::force_stop_dictation(app_handle).await
            {
                warn!("[StopCoordinator] Failed to stop dictation: {}", e);
            } else {
                cleanup_results.push("Dictation stopped".to_string());
            }
            self.unregister_operation(&dictation_op_id).await;
        }

        // 4. Stop always listening mode. Not while a dictation stays open: the
        // dictation holds the microphone, and step 9 would re-arm the wake
        // phrase on top of it.
        let al_op = if keep_dictation {
            None
        } else {
            self.try_register_operation("always_listening_stop").await
        };
        if let Some(al_op_id) = al_op {
            info!("[StopCoordinator] Stopping always listening mode");

            if let Err(e) = crate::commands::always_listening::stop_always_listening_mode(
                app_handle.clone(),
                app_state.clone(),
            )
            .await
            {
                warn!("[StopCoordinator] Failed to stop always listening: {}", e);
            } else {
                cleanup_results.push("Always listening stopped".to_string());
            }
            self.unregister_operation(&al_op_id).await;
        }

        // 5. Force reset monitoring states
        if let Some(monitor_op_id) = self.try_register_operation("monitor_reset").await {
            info!("[StopCoordinator] Resetting monitoring states");

            crate::agent_monitor::force_reset_agent_input_state().await;
            if !keep_dictation {
                crate::dictation_monitor::force_reset_dictation_input_state().await;
            }
            cleanup_results.push("Monitoring states reset".to_string());

            self.unregister_operation(&monitor_op_id).await;
        }

        // 6. Emit state update events (once only)
        self.emit_state_events(app_handle, keep_dictation).await;
        cleanup_results.push("State events emitted".to_string());

        // 7. Update floating bar
        crate::commands::ui_commands::handle_backend_response(
            app_handle,
            Some(format!("All operations stopped: {}", reason)),
            "Stopped".to_string(),
        )
        .await;
        cleanup_results.push("Floating bar updated".to_string());
        // The run's end put the bar to rest; the dictation is still going, so
        // the bar goes back to showing it.
        if keep_dictation {
            crate::commands::ui_commands::handle_dictation_mode_change(app_handle, true).await;
        }

        // 7b. Cancel every armed timer: screen monitors, file monitors and
        // pending delays alike.
        //
        // These poll the world and then call `submit_query` on their own
        // (`events/timer_handlers.rs`), so a person pressing Escape while one
        // is armed means stop it. Nothing outside `timer_tools.rs` used to
        // cancel them: the only cancel path was a tool the model could call,
        // so a watch capturing the screen every two seconds could not be
        // stopped by the person it was watching.
        //
        // Numbered 7b rather than renumbering the steps below it: this file is
        // shared, and a comment-only renumber is a conflict for nothing. It has
        // to run before step 8, which releases the stop key for every user,
        // including the one an armed monitor holds.
        if let Some(monitor_op_id) = self.try_register_operation("timer_monitor_stop").await {
            let cancelled = crate::agent::tools::timer_tools::timer_manager()
                .cancel_all_timers(Some(app_handle))
                .await;
            if !cancelled.is_empty() {
                info!(
                    "[StopCoordinator] Cancelled {} armed timer(s)",
                    cancelled.len()
                );
                cleanup_results.push(format!("{} armed timer(s) cancelled", cancelled.len()));
            }
            self.unregister_operation(&monitor_op_id).await;
        }

        // 8. CRITICAL: Cooperatively unregister all escape key users to release key to other apps
        // Uses unregister_all_users (not force_reset) so stale unregister calls from
        // agent cleanup paths safely no-op instead of decrementing a new operation's count.
        if let Some(escape_op_id) = self.try_register_operation("escape_key_cleanup").await {
            info!("[StopCoordinator] Cooperatively unregistering all escape key users");

            let escape_coordinator =
                crate::commands::escape_key_coordinator::get_escape_key_coordinator();
            let released = if keep_dictation {
                escape_coordinator
                    .unregister_all_but_dictation(app_handle)
                    .await
            } else {
                escape_coordinator.unregister_all_users(app_handle).await
            };
            if let Err(e) = released {
                warn!(
                    "[StopCoordinator] Failed to unregister all escape key users: {}",
                    e
                );
            } else {
                cleanup_results.push("Escape key released to other applications".to_string());
            }

            self.unregister_operation(&escape_op_id).await;
        }

        // 9. Re-arm the wake phrase.
        //
        // Step 4 stops the always-listening engine, which is the only thing
        // that can abort an utterance already being captured after a wake
        // phrase landed. That part is right. What is wrong is leaving it off:
        // an enabled voice trigger is a standing intent, so cancelling one
        // sentence must not silently revoke the wake phrase for the rest of
        // the run. Re-applying from the stored triggers puts it back exactly
        // as startup would, and re-emits the listening outcome so the bar's
        // dot follows. If no voice trigger is enabled this stops at the first
        // check and costs nothing.
        if !keep_dictation {
            crate::commands::triggers::apply_stored_voice_triggers(app_handle).await;
            cleanup_results.push("Voice triggers re-armed".to_string());
        }

        let result_summary = format!(
            "Coordinated cleanup completed: [{}]",
            cleanup_results.join(", ")
        );
        info!("[StopCoordinator] {}", result_summary);
        Ok(result_summary)
    }

    /// Emit state update events once only
    async fn emit_state_events(&self, app_handle: &AppHandle, keep_dictation: bool) {
        // A stop closes the microphone as well as the run, and the capture
        // phase keeps a flag now. Clear it here, next to the announcement, so
        // the two cannot part company: a capture flag left standing after a
        // stop would hold the menu bar on the agent icon for the rest of the
        // session, because every later recompute would read it and believe it.
        if let Some(app_state) = app_handle.try_state::<AppState>() {
            app_state.set_agent_capture_active(false);
        }

        let events = [
            (events::agent::ACTIVE, false),
            (events::agent::CAPTURE_ACTIVE, false),
            (events::dictation::ACTIVE, false),
            (events::always_listening::MODE_CHANGED, false),
        ];

        for (event_name, active) in events.iter() {
            if keep_dictation && *event_name == crate::constants::events::dictation::ACTIVE {
                continue;
            }
            self.emit_event(app_handle, event_name, *active);
        }
    }

    fn emit_tts_stop_event(&self, app_handle: &AppHandle) {
        if let Err(e) = app_handle.emit(events::tts::STOP_REQUESTED, ()) {
            warn!(
                "{} {}",
                STOP_COORDINATOR_PREFIX,
                format_error(FAILED_TO_EMIT, "TTS stop", e)
            );
        }
    }

    /// Announce that one subsystem is no longer active.
    ///
    /// The payload has to be the boolean. Listeners read these events as a
    /// bool, and an empty payload is not `false` to them, it is a value they
    /// cannot parse, so they drop the event and keep showing whatever they
    /// were showing. That is how the menu bar kept animating the agent icon
    /// after a stop: the event arrived and said nothing.
    fn emit_event(&self, app_handle: &AppHandle, event_name: &str, active: bool) {
        if let Err(e) = app_handle.emit(event_name, active) {
            warn!(
                "{} {}",
                STOP_COORDINATOR_PREFIX,
                format_error(FAILED_TO_EMIT, event_name, e)
            );
        }
    }

    /// Emergency stop with immediate effect
    pub async fn emergency_stop(
        &self,
        app_handle: &AppHandle,
        reason: &str,
    ) -> Result<String, String> {
        warn!("[StopCoordinator] EMERGENCY STOP requested: {}", reason);

        // Set emergency flag
        self.emergency_stop_active.store(true, Ordering::SeqCst);

        // Force immediate cleanup regardless of any prior state
        self.cleanup_in_progress.store(false, Ordering::SeqCst);

        // Clear active_operations so cleanup steps aren't blocked by stale entries
        {
            let mut operations = self.active_operations.write().await;
            operations.clear();
        }

        let result = self
            .stop_all_operations(app_handle, &format!("EMERGENCY: {}", reason))
            .await;

        // Reset emergency flag
        self.emergency_stop_active.store(false, Ordering::SeqCst);

        result
    }

    /// Get coordinator status for debugging
    pub async fn get_status(&self) -> serde_json::Value {
        let operations = self.active_operations.read().await;
        let cleanup_in_progress = self.cleanup_in_progress.load(Ordering::SeqCst);
        let emergency_active = self.emergency_stop_active.load(Ordering::SeqCst);

        let last_cleanup_time = if let Ok(guard) = self.last_cleanup.lock() {
            guard.map(|t| t.elapsed().as_millis())
        } else {
            None
        };

        serde_json::json!({
            "active_operations": operations.iter().collect::<Vec<_>>(),
            "cleanup_in_progress": cleanup_in_progress,
            "emergency_active": emergency_active,
            "last_cleanup_ms_ago": last_cleanup_time,
            "operation_count": operations.len()
        })
    }
}

// Global coordinator instance
static STOP_COORDINATOR: Lazy<StopCoordinator> = Lazy::new(StopCoordinator::new);

/// Get the global stop coordinator
pub fn get_stop_coordinator() -> &'static StopCoordinator {
    &STOP_COORDINATOR
}

/// Tauri command for coordinated stop operations
#[tauri::command]
pub async fn coordinated_stop_all_operations(
    app_handle: AppHandle,
    reason: Option<String>,
) -> Result<String, String> {
    let coordinator = get_stop_coordinator();
    let stop_reason = reason.unwrap_or_else(|| "Manual stop requested".to_string());
    coordinator
        .stop_all_operations(&app_handle, &stop_reason)
        .await
}

/// Tauri command for emergency stop via coordinator
#[tauri::command]
pub async fn coordinator_emergency_stop_all_operations(
    app_handle: AppHandle,
    reason: Option<String>,
) -> Result<String, String> {
    let coordinator = get_stop_coordinator();
    let stop_reason = reason.unwrap_or_else(|| "Emergency stop requested".to_string());
    coordinator.emergency_stop(&app_handle, &stop_reason).await
}

/// Tauri command to get coordinator status
#[tauri::command]
pub async fn get_stop_coordinator_status() -> Result<serde_json::Value, String> {
    let coordinator = get_stop_coordinator();
    Ok(coordinator.get_status().await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cleanup_latch_is_released_when_its_guard_goes_out_of_scope() {
        let latch = Arc::new(AtomicBool::new(true));
        {
            let _guard = CleanupLatch(Arc::clone(&latch));
            assert!(
                latch.load(Ordering::SeqCst),
                "the latch stays set while the guard is held"
            );
        }
        assert!(
            !latch.load(Ordering::SeqCst),
            "a cleanup that returned normally must leave the stop key usable"
        );
    }

    #[test]
    fn the_cleanup_latch_is_released_even_when_the_cleanup_panics() {
        // This is the case the old explicit release could not cover, and the
        // reason Escape could die for a whole run: a panic skipped the line
        // that put the latch down, and every later stop was refused as
        // "already in progress".
        let latch = Arc::new(AtomicBool::new(true));
        let held = Arc::clone(&latch);
        let outcome = std::panic::catch_unwind(move || {
            let _guard = CleanupLatch(held);
            panic!("a cleanup step blew up");
        });
        assert!(outcome.is_err(), "the panic is still a panic");
        assert!(
            !latch.load(Ordering::SeqCst),
            "the stop key must still work after a cleanup panics"
        );
    }
}
