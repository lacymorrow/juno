use crate::agent::core::AgentError;
use crate::constants::agent::config::CONTINUATION_REQUEST_TIMEOUT_SECONDS;
use crate::constants::events;
use crate::state::AppState;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
use tokio::sync::{oneshot, Mutex};
use tracing::{debug, error, info, warn};

/// Request for agent continuation when max iterations reached
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContinuationRequest {
    pub request_id: String,
    pub execution_id: String,
    pub current_step: u32,
    pub max_steps: u32,
    pub message: String,
    pub created_at: u64, // Unix timestamp in seconds
}

/// Response from user for continuation request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContinuationResponse {
    pub request_id: String,
    pub approved: bool,
    pub additional_steps: Option<u32>, // Optional: allow user to specify additional steps
}

/// Global continuation manager for handling iteration limit requests
pub struct ContinuationManager {
    /// Pending continuation requests
    pending_requests: Arc<Mutex<HashMap<String, ContinuationRequest>>>,
    /// Continuation responses (approved/denied)
    responses: Arc<Mutex<HashMap<String, ContinuationResponse>>>,
    /// Notify agents waiting for continuation decisions (using oneshot channels)
    continuation_notifiers:
        Arc<Mutex<HashMap<String, oneshot::Sender<Option<ContinuationResponse>>>>>,
}

#[allow(clippy::new_without_default)]
impl ContinuationManager {
    pub fn new() -> Self {
        Self {
            pending_requests: Arc::new(Mutex::new(HashMap::new())),
            responses: Arc::new(Mutex::new(HashMap::new())),
            continuation_notifiers: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Request continuation from user when max iterations reached.
    /// In headless mode, auto-denies continuation (returns None) since there is
    /// no GUI to present the dialog — prevents hanging on user input.
    ///
    /// A cancel on `cancel_rx` while the question is waiting ends the wait
    /// with `AgentError::Terminated`.
    pub async fn request_continuation(
        &self,
        execution_id: String,
        current_step: u32,
        max_steps: u32,
        app_handle: &AppHandle,
        cancel_rx: crate::state::CancelReceiver,
    ) -> Result<Option<ContinuationResponse>, AgentError> {
        // In headless mode, there is no user to approve continuation — auto-deny
        if crate::cli::headless::is_headless_mode() {
            info!(
                "Headless mode: auto-denying continuation for execution {} at step {}/{}",
                execution_id, current_step, max_steps
            );
            return Ok(None);
        }

        let request_id = uuid::Uuid::new_v4().to_string();
        let message = format!(
            "Agent has reached the maximum iteration limit ({} steps). Continue execution?",
            max_steps
        );

        let request = ContinuationRequest {
            request_id: request_id.clone(),
            execution_id: execution_id.clone(),
            current_step,
            max_steps,
            message: message.clone(),
            created_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        };

        let rx = self.register(request).await;

        // Emit event to frontend
        let event_data = serde_json::json!({
            "request_id": request_id,
            "execution_id": execution_id,
            "current_step": current_step,
            "max_steps": max_steps,
            "message": message
        });

        if let Err(e) = app_handle.emit(events::continuation::AGENT_REQUEST, event_data) {
            error!("Failed to emit agent-continuation-request event: {}", e);
            // Nobody saw the question, so nobody will answer it.
            self.cleanup_request(&request_id).await;
            return Err(AgentError::Unknown(format!(
                "Failed to request continuation: {}",
                e
            )));
        }

        info!(
            "Requested continuation for execution {} at step {}/{}",
            execution_id, current_step, max_steps
        );

        // Wait for user response (with timeout), or for the run to be stopped.
        // Escape used to leave this waiting out the full timeout, so the
        // stopped run held the bar and the next query for five minutes.
        let timeout_duration = std::time::Duration::from_secs(CONTINUATION_REQUEST_TIMEOUT_SECONDS);
        let reason = match self
            .await_answer(&request_id, rx, timeout_duration, cancel_rx)
            .await
        {
            // The answer was reported by the command that delivered it.
            Ended::Answered(response) => return Ok(response),
            Ended::Cancelled => {
                info!(
                    "Run stopped while asking to continue execution {}",
                    execution_id
                );
                // The question is over, so the row that asked it must settle.
                // Only an answer used to be reported; a stop left Stop and
                // Continue on screen with nothing behind them.
                emit_resolution(app_handle, &request_id, false, None, "cancelled");
                return Err(AgentError::Terminated);
            }
            Ended::Dropped => {
                error!("Oneshot channel error while waiting for continuation");
                "dropped"
            }
            Ended::TimedOut => {
                warn!(
                    "Timeout waiting for continuation response for execution {}",
                    execution_id
                );
                "timeout"
            }
        };
        // The entry is already gone (`await_answer` removes it on every path),
        // so a late answer finds no notifier and is reported as `expired`.
        // There is no grace period; a late answer is never honoured.
        emit_resolution(app_handle, &request_id, false, None, reason);
        Ok(None)
    }

    /// Store a question and the channel its answer will arrive on.
    async fn register(
        &self,
        request: ContinuationRequest,
    ) -> oneshot::Receiver<Option<ContinuationResponse>> {
        let (tx, rx) = oneshot::channel();
        let request_id = request.request_id.clone();
        {
            let mut pending = self.pending_requests.lock().await;
            pending.insert(request_id.clone(), request);
        }
        {
            let mut notifiers = self.continuation_notifiers.lock().await;
            notifiers.insert(request_id, tx);
        }
        rx
    }

    /// Wait for the question to end, then forget it, whichever way it ended.
    ///
    /// The forgetting is the point. A timed-out or dropped question used to
    /// stay in all three maps for good: the UI settles its row on `timeout`,
    /// so no late answer ever came to clean it up, and
    /// `has_pending_continuation_requests` read true from then on.
    async fn await_answer(
        &self,
        request_id: &str,
        rx: oneshot::Receiver<Option<ContinuationResponse>>,
        timeout: std::time::Duration,
        cancel_rx: crate::state::CancelReceiver,
    ) -> Ended {
        let ended = match wait_for_answer(rx, timeout, cancel_rx).await {
            None => Ended::Cancelled,
            Some(Ok(Ok(response))) => Ended::Answered(response),
            Some(Ok(Err(_))) => Ended::Dropped,
            Some(Err(_)) => Ended::TimedOut,
        };
        self.cleanup_request(request_id).await;
        ended
    }

    /// Respond to a continuation request.
    ///
    /// Returns whether a run was still waiting on the answer. `false` means
    /// the question had already ended (timed out, or the run was stopped) and
    /// the answer went nowhere; the caller reports that rather than a
    /// continuation that never happened.
    pub async fn respond_to_continuation(
        &self,
        request_id: String,
        approved: bool,
        additional_steps: Option<u32>,
    ) -> Result<bool, String> {
        let response = ContinuationResponse {
            request_id: request_id.clone(),
            approved,
            additional_steps,
        };

        // Store the response
        {
            let mut responses = self.responses.lock().await;
            responses.insert(request_id.clone(), response.clone());
        }

        // Take the waiting side out under the lock, then release it before
        // anything else: `cleanup_request` locks `continuation_notifiers`
        // too, and a tokio mutex is not reentrant. Holding it across that
        // call deadlocked every answer to a question that had already ended,
        // so the Tauri command never returned and the row never settled.
        let waiting = {
            let mut notifiers = self.continuation_notifiers.lock().await;
            notifiers.remove(&request_id)
        };

        // Notify waiting agent
        let delivered = match waiting {
            Some(tx) => {
                if tx.send(Some(response.clone())).is_err() {
                    warn!("Failed to send continuation response: receiver dropped (the wait ended as this answer arrived)");
                    // Not an error: the wait ended between this lookup and the
                    // send, and its own cleanup may not have run yet.
                    self.cleanup_request(&request_id).await;
                    false
                } else {
                    true
                }
            }
            None => {
                // Expected: the question ended (timed out or stopped) before
                // this answer arrived.
                info!(
                    "No waiting agent found for continuation request: {} (the question had ended)",
                    request_id
                );
                // Clean up orphaned request
                self.cleanup_request(&request_id).await;
                false
            }
        };

        info!(
            "Continuation response for request {}: approved={}, additional_steps={:?}, delivered={}",
            request_id, approved, additional_steps, delivered
        );
        Ok(delivered)
    }

    /// Get pending continuation requests
    pub async fn get_pending_requests(&self) -> Vec<ContinuationRequest> {
        let pending = self.pending_requests.lock().await;
        pending.values().cloned().collect()
    }

    /// Clean up a completed request
    async fn cleanup_request(&self, request_id: &str) {
        {
            let mut pending = self.pending_requests.lock().await;
            pending.remove(request_id);
        }
        {
            let mut responses = self.responses.lock().await;
            responses.remove(request_id);
        }
        {
            let mut notifiers = self.continuation_notifiers.lock().await;
            notifiers.remove(request_id);
        }
        debug!("Cleaned up continuation request {}", request_id);
    }
}

/// The event payload that settles a continuation row in every window.
///
/// `approved` is what the row shows (Continued or Stopped); `reason` says how
/// the question ended, for the log: `answered`, `cancelled` (the run was
/// stopped while asking), `timeout`, `dropped` (the waiting side went away),
/// or `expired` (an answer arrived after the question had ended).
fn resolution_payload(
    request_id: &str,
    approved: bool,
    additional_steps: Option<u32>,
    reason: &str,
) -> serde_json::Value {
    serde_json::json!({
        "request_id": request_id,
        "approved": approved,
        "additional_steps": additional_steps,
        "reason": reason,
    })
}

/// Tell every window how a continuation question ended. The frontend settles
/// the Stop / Continue row on this, so it has to fire on every path out of
/// the question, not only on an answer.
fn emit_resolution(
    app_handle: &AppHandle,
    request_id: &str,
    approved: bool,
    additional_steps: Option<u32>,
    reason: &str,
) {
    let payload = resolution_payload(request_id, approved, additional_steps, reason);
    if let Err(e) = app_handle.emit(events::continuation::AGENT_RESPONSE, payload) {
        warn!(
            "Failed to emit agent-continuation-response ({}) for {}: {}",
            reason, request_id, e
        );
    }
}

/// How the wait on a continuation question ended.
#[derive(Debug)]
enum Ended {
    /// The person answered (the run continues or stops on `Some`).
    Answered(Option<ContinuationResponse>),
    /// The run was stopped while the question was waiting.
    Cancelled,
    /// The answering side went away without an answer.
    Dropped,
    /// Nobody answered in time.
    TimedOut,
}

/// How a continuation question ended: answered, channel dropped, or timed out.
type Answer = Result<
    Result<Option<ContinuationResponse>, oneshot::error::RecvError>,
    tokio::time::error::Elapsed,
>;

/// The person's answer (or the timeout), or `None` when the run was stopped
/// while the question was waiting.
async fn wait_for_answer(
    rx: oneshot::Receiver<Option<ContinuationResponse>>,
    timeout: std::time::Duration,
    mut cancel_rx: crate::state::CancelReceiver,
) -> Option<Answer> {
    tokio::select! {
        answer = tokio::time::timeout(timeout, rx) => Some(answer),
        _ = async {
            // A sender that is gone can never cancel.
            let sender_gone = cancel_rx.wait_for(|&cancelled| cancelled).await.is_err();
            if sender_gone {
                std::future::pending::<()>().await;
            }
        } => None,
    }
}

/// Global continuation manager instance
static CONTINUATION_MANAGER: std::sync::OnceLock<ContinuationManager> = std::sync::OnceLock::new();

/// Get or initialize the global continuation manager
pub fn get_continuation_manager() -> &'static ContinuationManager {
    CONTINUATION_MANAGER.get_or_init(ContinuationManager::new)
}

/// Request continuation when agent reaches max iterations
pub async fn request_agent_continuation(
    execution_id: String,
    current_step: u32,
    max_steps: u32,
    app_handle: &AppHandle,
    cancel_rx: crate::state::CancelReceiver,
) -> Result<Option<ContinuationResponse>, AgentError> {
    let manager = get_continuation_manager();
    manager
        .request_continuation(execution_id, current_step, max_steps, app_handle, cancel_rx)
        .await
}

/// What became of an answer to a continuation question.
///
/// `delivered: false` means the question had already ended (timed out, or the
/// run was stopped) and the answer went nowhere. That is an expected outcome,
/// not a failure, so it is a field rather than an `Err`: the row settles on
/// it, while a real failure (IPC, serialization) leaves the row alone, since
/// the run may still be waiting.
#[derive(Debug, Clone, Serialize)]
pub struct ContinuationAnswer {
    pub delivered: bool,
}

/// Tauri command: Respond to a continuation request
#[tauri::command]
pub async fn respond_to_agent_continuation(
    request_id: String,
    approved: bool,
    additional_steps: Option<u32>,
    app_handle: AppHandle,
    _state: State<'_, AppState>,
) -> Result<ContinuationAnswer, String> {
    info!(
        "Received continuation response: request_id={}, approved={}, additional_steps={:?}",
        request_id, approved, additional_steps
    );

    let manager = get_continuation_manager();
    let delivered = manager
        .respond_to_continuation(request_id.clone(), approved, additional_steps)
        .await?;

    if !delivered {
        // The question had already ended (timed out, or the run was stopped),
        // so nothing continued. Settle the row as stopped in every window,
        // rather than reporting a continuation that never happened.
        emit_resolution(&app_handle, &request_id, false, None, "expired");
        return Ok(ContinuationAnswer { delivered: false });
    }

    // Tell every window the question was answered, and how.
    emit_resolution(
        &app_handle,
        &request_id,
        approved,
        additional_steps,
        "answered",
    );
    Ok(ContinuationAnswer { delivered: true })
}

/// Tauri command: Get pending continuation requests
#[tauri::command]
pub async fn get_pending_continuation_requests(
    _state: State<'_, AppState>,
) -> Result<Vec<ContinuationRequest>, String> {
    let manager = get_continuation_manager();
    let requests = manager.get_pending_requests().await;

    info!("Retrieved {} pending continuation requests", requests.len());
    Ok(requests)
}

/// Tauri command: Check if there are any pending continuation requests
#[tauri::command]
pub async fn has_pending_continuation_requests(
    _state: State<'_, AppState>,
) -> Result<bool, String> {
    let manager = get_continuation_manager();
    let requests = manager.get_pending_requests().await;
    Ok(!requests.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Escape while "Stop or continue?" is waiting ends the wait at once. It
    /// used to sit out the full five-minute timeout with the run still alive.
    #[tokio::test]
    async fn a_stop_ends_the_wait_for_an_answer() {
        let (_answer_tx, answer_rx) = oneshot::channel();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let started = std::time::Instant::now();
        let waiting = tokio::spawn(wait_for_answer(
            answer_rx,
            Duration::from_secs(300),
            cancel_rx,
        ));
        let _ = cancel_tx.send(true);
        let ended = waiting.await.expect("the wait task runs to completion");
        assert!(ended.is_none(), "a stop must read as a stop, not an answer");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn an_answer_still_arrives() {
        let (answer_tx, answer_rx) = oneshot::channel();
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let _ = answer_tx.send(Some(ContinuationResponse {
            request_id: "r".to_string(),
            approved: true,
            additional_steps: Some(5),
        }));
        let ended = wait_for_answer(answer_rx, Duration::from_secs(300), cancel_rx).await;
        assert!(matches!(ended, Some(Ok(Ok(Some(ref r)))) if r.approved));
    }

    /// A cancel channel whose sender is gone can never cancel, so it must
    /// not end the wait as if it had.
    #[tokio::test]
    async fn a_closed_cancel_channel_is_not_a_stop() {
        let (_answer_tx, answer_rx) = oneshot::channel::<Option<ContinuationResponse>>();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        drop(cancel_tx);
        let ended = wait_for_answer(answer_rx, Duration::from_millis(30), cancel_rx).await;
        assert!(matches!(ended, Some(Err(_))), "only the timeout ends it");
    }

    /// The row in every window settles on this payload, so the two fields it
    /// reads have to be there under these names on every path out.
    #[test]
    fn a_resolution_names_the_request_and_how_it_ended() {
        let v = resolution_payload("req-1", false, None, "timeout");
        assert_eq!(v["request_id"], "req-1");
        assert_eq!(v["approved"], false);
        assert!(v["additional_steps"].is_null());
        assert_eq!(v["reason"], "timeout");

        let v = resolution_payload("req-2", true, Some(20), "answered");
        assert_eq!(v["approved"], true);
        assert_eq!(v["additional_steps"], 20);
    }

    /// An answer to a question nobody is waiting on must say so. It used to
    /// return Ok and announce an approval, so a stale Continue read as
    /// "Continued" with no run behind it.
    ///
    /// Bounded, because the first version of this path did not return at all:
    /// `respond_to_continuation` held the notifiers lock while
    /// `cleanup_request` took it again, and the test sat for 86 minutes until
    /// CI killed the job. A regression here must fail, not hang.
    #[tokio::test]
    async fn an_answer_to_an_ended_question_is_not_delivered() {
        let manager = ContinuationManager::new();
        let delivered = tokio::time::timeout(
            Duration::from_secs(5),
            manager.respond_to_continuation("gone".to_string(), true, Some(20)),
        )
        .await
        .expect("an answer to an ended question returns instead of deadlocking")
        .expect("responding never errors");
        assert!(!delivered);
    }

    #[tokio::test]
    async fn an_answer_to_a_waiting_question_is_delivered() {
        let manager = ContinuationManager::new();
        let (tx, rx) = oneshot::channel();
        manager
            .continuation_notifiers
            .lock()
            .await
            .insert("live".to_string(), tx);
        let delivered = manager
            .respond_to_continuation("live".to_string(), false, None)
            .await
            .expect("responding never errors");
        assert!(delivered);
        let answer = rx.await.expect("the waiting side gets the answer");
        assert!(matches!(answer, Some(ref r) if !r.approved));
    }

    fn question(id: &str) -> ContinuationRequest {
        ContinuationRequest {
            request_id: id.to_string(),
            execution_id: "exec".to_string(),
            current_step: 25,
            max_steps: 25,
            message: "Continue?".to_string(),
            created_at: 0,
        }
    }

    async fn is_forgotten(manager: &ContinuationManager, id: &str) -> bool {
        manager.get_pending_requests().await.is_empty()
            && !manager.responses.lock().await.contains_key(id)
            && !manager.continuation_notifiers.lock().await.contains_key(id)
    }

    /// A question nobody answered is forgotten when its wait times out. It
    /// used to stay in all three maps, so `has_pending_continuation_requests`
    /// read true for the rest of the session. A late answer then finds
    /// nothing and is reported as expired.
    #[tokio::test]
    async fn a_timed_out_question_is_forgotten() {
        let manager = ContinuationManager::new();
        let rx = manager.register(question("slow")).await;
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let ended = manager
            .await_answer("slow", rx, Duration::from_millis(30), cancel_rx)
            .await;
        assert!(matches!(ended, Ended::TimedOut), "got {ended:?}");
        assert!(is_forgotten(&manager, "slow").await);

        let delivered = manager
            .respond_to_continuation("slow".to_string(), true, Some(20))
            .await
            .expect("responding never errors");
        assert!(!delivered, "a late answer is never honoured");
        assert!(is_forgotten(&manager, "slow").await);
    }

    #[tokio::test]
    async fn a_dropped_question_is_forgotten() {
        let manager = ContinuationManager::new();
        let rx = manager.register(question("dropped")).await;
        // Drop the answering side, as a lost sender would.
        drop(
            manager
                .continuation_notifiers
                .lock()
                .await
                .remove("dropped"),
        );
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let ended = manager
            .await_answer("dropped", rx, Duration::from_secs(5), cancel_rx)
            .await;
        assert!(matches!(ended, Ended::Dropped), "got {ended:?}");
        assert!(is_forgotten(&manager, "dropped").await);
    }

    #[tokio::test]
    async fn a_stopped_question_is_forgotten() {
        let manager = ContinuationManager::new();
        let rx = manager.register(question("stopped")).await;
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let _ = cancel_tx.send(true);
        let ended = manager
            .await_answer("stopped", rx, Duration::from_secs(300), cancel_rx)
            .await;
        assert!(matches!(ended, Ended::Cancelled), "got {ended:?}");
        assert!(is_forgotten(&manager, "stopped").await);
    }

    #[tokio::test]
    async fn an_answered_question_is_forgotten() {
        let manager = ContinuationManager::new();
        let rx = manager.register(question("answered")).await;
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        assert!(manager
            .respond_to_continuation("answered".to_string(), true, Some(10))
            .await
            .expect("responding never errors"));
        let ended = manager
            .await_answer("answered", rx, Duration::from_secs(5), cancel_rx)
            .await;
        assert!(
            matches!(ended, Ended::Answered(Some(ref r)) if r.approved && r.additional_steps == Some(10)),
            "got {ended:?}"
        );
        assert!(is_forgotten(&manager, "answered").await);
    }
}
