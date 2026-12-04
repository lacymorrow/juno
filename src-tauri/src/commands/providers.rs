// Commands for managing AI providers

use crate::agent::providers::config::{AgentMode, ProviderConfig};
use crate::agent::providers::factory::{BrainFactory, ProviderInfo};
use crate::constants::errors::{actions, components, templates};
use crate::settings::manager::SettingsManager;
use crate::settings::ProviderConfig as CentralizedProviderConfig;
use tracing::info;

// Helper function for error formatting - properly handles template substitution
fn format_error(template: &str, context: &str, error: impl std::fmt::Display) -> String {
    template
        .replacen("{}", context, 1)
        .replacen("{}", &error.to_string(), 1)
}

/// Get the list of available providers
#[tauri::command]
pub(crate) async fn get_providers() -> Result<Vec<ProviderInfo>, String> {
    // The listing is synchronous and reads Copilot's last known sign-in. Ask
    // GitHub once, the first time, so it is not "unknown" for the session.
    use crate::agent::providers::claude_cli::SignIn;
    use crate::agent::providers::copilot;
    if copilot::last_known_sign_in() == SignIn::Unknown {
        copilot::status(saved_copilot_token().as_deref()).await;
    }
    Ok(BrainFactory::list_providers())
}

/// The token saved for Copilot, when somebody pasted or imported one.
/// Usually `None`: the GitHub sign-in is found where it already lives.
fn saved_copilot_token() -> Option<String> {
    crate::secrets::provider_key(&crate::agent::providers::Provider::Copilot)
}

/// Whether GitHub Copilot can run, as whom, and on what plan.
///
/// Settings and onboarding call it on every window focus, so a `gh auth login`
/// done in Terminal a moment ago shows at once. Anything short of a confirmed
/// sign-in is asked afresh; a confirmed one is reused for a minute rather than
/// running `gh` and asking GitHub on each focus.
#[tauri::command]
pub(crate) async fn get_copilot_status(
    app_handle: tauri::AppHandle,
) -> Result<crate::agent::providers::copilot::CopilotStatus, String> {
    use crate::agent::providers::{copilot, Provider};
    let token = saved_copilot_token();
    let mut status = copilot::status_for_display(token.as_deref()).await;
    // The note is about a saved choice, so unreadable settings just mean none.
    if let Ok(manager) = SettingsManager::new(app_handle) {
        if let Ok(config) = ProviderConfig::load_from_centralized_settings(&manager).await {
            let wanted = config
                .providers
                .iter()
                .find(|p| p.id == Provider::Copilot.id())
                .and_then(|p| p.model.clone())
                .unwrap_or_else(|| Provider::Copilot.default_model().to_string());
            status.model_note = copilot::substitution_note(&wanted, &status.usable_models);
        }
    }
    Ok(status)
}

/// Use the Copilot CLI's sign-in: read its token from the Keychain (macOS
/// asks the person first), check it with GitHub, and save it for Copilot.
///
/// Only ever run from a button. Detection never touches the Keychain.
#[tauri::command]
pub(crate) async fn import_copilot_cli_sign_in(
    app_handle: tauri::AppHandle,
) -> Result<crate::agent::providers::copilot::CopilotStatus, String> {
    use crate::agent::providers::copilot;
    let token = copilot::import_copilot_cli_token().await?;
    let status = copilot::status(Some(&token)).await;
    if !status.signed_in {
        return Err(copilot::not_signed_in_message(&status));
    }
    update_provider_api_key(
        app_handle,
        crate::agent::providers::Provider::Copilot.id().to_string(),
        token,
    )
    .await?;
    info!("Imported the Copilot CLI sign-in for GitHub Copilot");
    Ok(status)
}

/// Get the current active provider
#[tauri::command]
pub(crate) async fn get_active_provider(app_handle: tauri::AppHandle) -> Result<String, String> {
    let settings_manager = SettingsManager::new(app_handle).map_err(|e| {
        format_error(
            templates::FAILED_TO_INITIALIZE,
            components::SETTINGS_MANAGER,
            e,
        )
    })?;

    let config = ProviderConfig::load_from_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_LOAD, actions::PROVIDER_SETTINGS, e))?;

    Ok(config.active_provider)
}

/// Set the active provider and validate/reset model if needed
#[tauri::command]
pub(crate) async fn set_active_provider(
    app_handle: tauri::AppHandle,
    provider_id: String,
) -> Result<(), String> {
    let settings_manager = SettingsManager::new(app_handle).map_err(|e| {
        format_error(
            templates::FAILED_TO_INITIALIZE,
            components::SETTINGS_MANAGER,
            e,
        )
    })?;

    let mut config = ProviderConfig::load_from_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_LOAD, actions::PROVIDER_SETTINGS, e))?;

    // Get the new provider info to validate models
    let providers = BrainFactory::list_providers();
    let new_provider = providers
        .iter()
        .find(|p| p.id == provider_id)
        .ok_or_else(|| format!("Provider '{}' not found", provider_id))?;

    // Local's models are whatever the person's server lists, so the catalog
    // has nothing to validate against. `get_local_model_status` keeps the
    // saved model honest instead.
    if provider_id != crate::agent::providers::Provider::Local.id() {
        // Check if current model is valid for new provider
        if let Some(provider_settings) = config.get_provider_settings(&provider_id) {
            if let Some(current_model) = &provider_settings.model {
                let model_valid = new_provider
                    .model_info
                    .iter()
                    .any(|m| m.id == *current_model)
                    || new_provider.models.contains(current_model);

                if !model_valid {
                    // Reset to default model for this provider - use centralized update
                    if let Some(provider) =
                        config.providers.iter_mut().find(|p| p.id == provider_id)
                    {
                        provider.model = Some(new_provider.default_model.clone());
                    }
                    info!(
                        "Reset model to default '{}' for provider '{}'",
                        new_provider.default_model, provider_id
                    );
                }
            }
        }
    }

    // Update active provider. Goes through the setter rather than the field
    // because picking one here is a person's decision, and the setter is what
    // records that — from now on Juno's own default-picking leaves it alone.
    config
        .set_active_provider(provider_id.clone())
        .map_err(|e| e.to_string())?;

    // Save to centralized settings
    config
        .save_to_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_SAVE, actions::PROVIDER_SETTINGS, e))?;

    info!("Set active provider to: {}", provider_id);
    Ok(())
}

/// Validate if a model is available for the current provider
#[tauri::command]
pub(crate) async fn validate_provider_model(
    provider_id: String,
    model_id: String,
) -> Result<bool, String> {
    let providers = BrainFactory::list_providers();
    let provider = providers
        .iter()
        .find(|p| p.id == provider_id)
        .ok_or_else(|| format!("Provider '{}' not found", provider_id))?;

    if provider_id == crate::agent::providers::Provider::Local.id() {
        return Ok(!model_id.trim().is_empty());
    }

    let is_valid =
        provider.model_info.iter().any(|m| m.id == model_id) || provider.models.contains(&model_id);

    Ok(is_valid)
}

/// Get settings for a specific provider
#[tauri::command]
pub(crate) async fn get_provider_settings(
    app_handle: tauri::AppHandle,
    provider_id: String,
) -> Result<CentralizedProviderConfig, String> {
    let settings_manager = SettingsManager::new(app_handle).map_err(|e| {
        format_error(
            templates::FAILED_TO_INITIALIZE,
            components::SETTINGS_MANAGER,
            e,
        )
    })?;

    let config = ProviderConfig::load_from_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_LOAD, actions::PROVIDER_SETTINGS, e))?;

    match config.get_provider_settings(&provider_id) {
        Some(settings) => Ok(settings.clone()),
        None => Err(format!("Provider '{}' not found", provider_id)),
    }
}

/// The secret a provider's key is saved as, or why it has none.
fn provider_secret(provider_id: &str) -> Result<crate::secrets::Secret, String> {
    crate::secrets::Secret::for_provider_id(provider_id)
        .ok_or_else(|| format!("Provider '{}' does not take an API key", provider_id))
}

/// Tell everything that follows provider settings that a key changed: the
/// connectivity dot, the Claude CLI warm spare, and open Settings windows. The
/// payload is the settings section, which holds no key.
async fn announce_key_change(app_handle: &tauri::AppHandle) {
    use tauri::Emitter;
    let settings = match SettingsManager::new(app_handle.clone()) {
        Ok(manager) => manager.get_provider_settings().await,
        Err(e) => Err(e),
    };
    match settings {
        Ok(settings) => {
            if let Err(e) = app_handle.emit(
                crate::constants::settings::events::PROVIDER_SETTINGS_CHANGED,
                &settings,
            ) {
                tracing::warn!("Could not announce the API key change: {}", e);
            }
        }
        Err(e) => tracing::warn!("Could not read provider settings after a key change: {}", e),
    }
}

/// Save a provider's API key in the credential store. The key arrives from
/// the page once, here, and never goes back to it.
#[tauri::command]
pub(crate) async fn update_provider_api_key(
    app_handle: tauri::AppHandle,
    provider_id: String,
    api_key: String,
) -> Result<(), String> {
    let secret = provider_secret(&provider_id)?;
    crate::secrets::save(secret, api_key)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_SAVE, "API key", e))?;
    info!("Saved an API key for provider: {}", provider_id);
    announce_key_change(&app_handle).await;
    Ok(())
}

/// Delete a provider's saved API key.
#[tauri::command]
pub(crate) async fn clear_provider_api_key(
    app_handle: tauri::AppHandle,
    provider_id: String,
) -> Result<(), String> {
    let secret = provider_secret(&provider_id)?;
    crate::secrets::delete(secret)
        .await
        .map_err(|e| format!("Could not remove the API key: {}", e))?;
    info!("Removed the API key for provider: {}", provider_id);
    announce_key_change(&app_handle).await;
    Ok(())
}

/// Whether Juno can already talk to a model without asking for anything.
///
/// Onboarding asks this to decide whether the "Connect Your AI" step is worth
/// showing. A signed-in Claude CLI counts: that person is not missing a
/// credential, they are holding one Juno can use, and putting an API key field
/// in front of them asks them to pay twice for what they have.
///
/// The CLI is asked last, and only once the cheap checks have all said no, so
/// the subprocess runs exactly in the case where the alternative is showing
/// somebody a wall.
#[tauri::command]
pub(crate) async fn check_api_keys_available() -> Result<bool, String> {
    use crate::secrets::Secret;
    use std::env;

    // Any provider's saved key
    if let Some(saved) = Secret::all()
        .into_iter()
        .find(|s| matches!(s, Secret::Provider(_)) && crate::secrets::is_saved(s))
    {
        info!("A saved API key was found: {:?}", saved);
        return Ok(true);
    }

    // A demo build carries its own key, so the onboarding key step is moot.
    if crate::demo::is_demo_build() {
        info!("Demo build: an Anthropic key is compiled in");
        return Ok(true);
    }

    // Fallback: check environment variables (loaded from .env files at startup)
    let env_keys = ["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "GEMINI_API_KEY"];

    for key in &env_keys {
        if env::var(key).is_ok_and(|v| !v.is_empty()) {
            info!("API key found in environment variable: {}", key);
            return Ok(true);
        }
    }

    // Last, and only now: the subscription they may already be paying for.
    // Proof required — this answer decides whether setup hides the key step
    // entirely, and hiding it on a maybe would leave somebody finished and
    // unable to ask Juno anything.
    if crate::agent::providers::claude_cli::cli_status()
        .await
        .is_signed_in()
    {
        info!("No API keys, but the Claude CLI is signed in");
        return Ok(true);
    }
    if crate::agent::providers::codex_cli::cli_status()
        .await
        .is_signed_in()
    {
        info!("No API keys, but the Codex CLI is signed in with ChatGPT");
        return Ok(true);
    }
    if crate::agent::providers::copilot::status(None)
        .await
        .signed_in
    {
        info!("No API keys, but GitHub Copilot is signed in");
        return Ok(true);
    }

    info!("No API keys found in store or environment, no signed-in CLI, and no GitHub Copilot");
    Ok(false)
}

/// Update model for a provider
#[tauri::command]
pub(crate) async fn update_provider_model(
    app_handle: tauri::AppHandle,
    provider_id: String,
    model: String,
) -> Result<(), String> {
    let settings_manager = SettingsManager::new(app_handle).map_err(|e| {
        format_error(
            templates::FAILED_TO_INITIALIZE,
            components::SETTINGS_MANAGER,
            e,
        )
    })?;

    let mut config = ProviderConfig::load_from_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_LOAD, actions::PROVIDER_SETTINGS, e))?;

    // Find the provider and update its model
    let mut found = false;
    for provider in &mut config.providers {
        if provider.id == provider_id {
            provider.model = Some(model.clone());
            found = true;
            break;
        }
    }

    if !found {
        return Err(format!("Provider '{}' not found", provider_id));
    }

    config
        .save_to_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_SAVE, "model", e))?;

    info!("Updated model for provider: {} to {}", provider_id, model);
    Ok(())
}

/// Save where the Local model provider is served. Accepts the address however
/// the person typed it and keeps the normal form, which it returns so the field
/// can show what was kept.
#[tauri::command]
pub(crate) async fn update_provider_endpoint(
    app_handle: tauri::AppHandle,
    provider_id: String,
    endpoint: String,
) -> Result<String, String> {
    if provider_id != crate::agent::providers::Provider::Local.id() {
        return Err(format!("Provider '{}' has no endpoint", provider_id));
    }
    let normalized = crate::agent::providers::local::normalize_endpoint(&endpoint);

    let settings_manager = SettingsManager::new(app_handle).map_err(|e| {
        format_error(
            templates::FAILED_TO_INITIALIZE,
            components::SETTINGS_MANAGER,
            e,
        )
    })?;
    let mut config = ProviderConfig::load_from_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_LOAD, actions::PROVIDER_SETTINGS, e))?;
    let provider = config
        .providers
        .iter_mut()
        .find(|p| p.id == provider_id)
        .ok_or_else(|| format!("Provider '{}' not found", provider_id))?;
    provider.endpoint = Some(normalized.clone());
    config
        .save_to_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_SAVE, "endpoint", e))?;

    crate::agent::providers::local::remember_endpoint(&normalized);
    info!("Updated endpoint for provider {}", provider_id);
    Ok(normalized)
}

/// Ask the saved Local endpoint which models it serves, and say whether it is
/// there. Also repairs the saved model: when it is not served any more, or
/// none was chosen, the first listed one is saved in its place.
#[tauri::command]
pub(crate) async fn get_local_model_status(
    app_handle: tauri::AppHandle,
) -> Result<crate::agent::providers::local::Status, String> {
    use crate::agent::providers::local;

    let settings_manager = SettingsManager::new(app_handle).map_err(|e| {
        format_error(
            templates::FAILED_TO_INITIALIZE,
            components::SETTINGS_MANAGER,
            e,
        )
    })?;
    let config = ProviderConfig::load_from_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_LOAD, actions::PROVIDER_SETTINGS, e))?;
    let local_id = crate::agent::providers::Provider::Local.id();
    let entry = config
        .get_provider_settings(local_id)
        .ok_or_else(|| format!("Provider '{}' not found", local_id))?;
    let endpoint = local::normalize_endpoint(entry.endpoint.as_deref().unwrap_or_default());
    let saved_model = entry.model.clone();

    let listing = local::list_models(&endpoint, local::api_key_from_env().as_deref()).await;
    let status = local::Status::from_listing(endpoint, saved_model.as_deref(), listing);
    local::record(&status);

    // The same unreachable state every provider shows, when this is the one
    // in use.
    if config.active_provider == local_id {
        if status.state == local::State::Unreachable {
            crate::connectivity::record_provider_failure();
        } else {
            crate::connectivity::record_provider_answer();
        }
    }

    if status.state == local::State::Ready && saved_model.as_deref() != Some(status.model.as_str())
    {
        // The probe above can take seconds, and the person may have changed the
        // endpoint, the active provider or another setting meanwhile. Saving the
        // snapshot taken before it would undo that. So read again now, write
        // only the model, and only if the entry is still the one that was
        // probed (same endpoint, same saved model).
        let mut fresh = ProviderConfig::load_from_centralized_settings(&settings_manager)
            .await
            .map_err(|e| {
                format_error(templates::FAILED_TO_LOAD, actions::PROVIDER_SETTINGS, e)
            })?;
        if let Some(entry) = fresh.providers.iter_mut().find(|p| p.id == local_id) {
            let current_endpoint =
                local::normalize_endpoint(entry.endpoint.as_deref().unwrap_or_default());
            let still_probed = current_endpoint == status.endpoint && entry.model == saved_model;
            if still_probed {
                entry.model = Some(status.model.clone());
                fresh
                    .save_to_centralized_settings(&settings_manager)
                    .await
                    .map_err(|e| format_error(templates::FAILED_TO_SAVE, "model", e))?;
            }
        }
    }
    Ok(status)
}

/// Update max tokens for a provider
#[tauri::command]
pub(crate) async fn update_provider_max_tokens(
    app_handle: tauri::AppHandle,
    provider_id: String,
    max_tokens: u32,
) -> Result<(), String> {
    let settings_manager = SettingsManager::new(app_handle).map_err(|e| {
        format_error(
            templates::FAILED_TO_INITIALIZE,
            components::SETTINGS_MANAGER,
            e,
        )
    })?;

    let mut config = ProviderConfig::load_from_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_LOAD, actions::PROVIDER_SETTINGS, e))?;

    // Find the provider and update its max_tokens
    let mut found = false;
    for provider in &mut config.providers {
        if provider.id == provider_id {
            provider.max_tokens = Some(max_tokens);
            found = true;
            break;
        }
    }

    if !found {
        return Err(format!("Provider '{}' not found", provider_id));
    }

    config
        .save_to_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_SAVE, "max_tokens", e))?;

    info!("Updated max_tokens for provider: {}", provider_id);
    Ok(())
}

/// Update temperature for a provider
#[tauri::command]
pub(crate) async fn update_provider_temperature(
    app_handle: tauri::AppHandle,
    provider_id: String,
    temperature: f32,
) -> Result<(), String> {
    let settings_manager = SettingsManager::new(app_handle).map_err(|e| {
        format_error(
            templates::FAILED_TO_INITIALIZE,
            components::SETTINGS_MANAGER,
            e,
        )
    })?;

    let mut config = ProviderConfig::load_from_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_LOAD, actions::PROVIDER_SETTINGS, e))?;

    // Find the provider and update its temperature
    let mut found = false;
    for provider in &mut config.providers {
        if provider.id == provider_id {
            provider.temperature = Some(temperature);
            found = true;
            break;
        }
    }

    if !found {
        return Err(format!("Provider '{}' not found", provider_id));
    }

    config
        .save_to_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_SAVE, "temperature", e))?;

    info!("Updated temperature for provider: {}", provider_id);
    Ok(())
}

/// Update system prompt for a provider
#[tauri::command]
pub(crate) async fn update_provider_system_prompt(
    app_handle: tauri::AppHandle,
    provider_id: String,
    system_prompt: String,
) -> Result<(), String> {
    let settings_manager = SettingsManager::new(app_handle).map_err(|e| {
        format_error(
            templates::FAILED_TO_INITIALIZE,
            components::SETTINGS_MANAGER,
            e,
        )
    })?;

    let mut config = ProviderConfig::load_from_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_LOAD, actions::PROVIDER_SETTINGS, e))?;

    // Find the provider and update its system prompt
    let mut found = false;
    for provider in &mut config.providers {
        if provider.id == provider_id {
            provider.system_prompt = Some(system_prompt);
            found = true;
            break;
        }
    }

    if !found {
        return Err(format!("Provider '{}' not found", provider_id));
    }

    config
        .save_to_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_SAVE, "system prompt", e))?;

    info!("Updated system prompt for provider: {}", provider_id);
    Ok(())
}

/// Update whether a provider loads the MCP servers on the person's own
/// Claude account (claude.ai connectors, user-level servers). Claude CLI
/// only today; off makes the CLI run with `--strict-mcp-config` (LAC-4056).
#[tauri::command]
pub(crate) async fn update_provider_load_account_mcp(
    app_handle: tauri::AppHandle,
    provider_id: String,
    load_account_mcp: bool,
) -> Result<(), String> {
    let settings_manager = SettingsManager::new(app_handle).map_err(|e| {
        format_error(
            templates::FAILED_TO_INITIALIZE,
            components::SETTINGS_MANAGER,
            e,
        )
    })?;

    let mut config = ProviderConfig::load_from_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_LOAD, actions::PROVIDER_SETTINGS, e))?;

    let provider = config
        .providers
        .iter_mut()
        .find(|provider| provider.id == provider_id)
        .ok_or_else(|| format!("Provider '{}' not found", provider_id))?;
    provider.load_account_mcp = load_account_mcp;

    config
        .save_to_centralized_settings(&settings_manager)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_SAVE, "load_account_mcp", e))?;

    info!(
        "Updated load_account_mcp for provider {}: {}",
        provider_id, load_account_mcp
    );
    Ok(())
}

/// Get current agent mode
#[tauri::command]
pub(crate) async fn get_agent_mode(app_handle: tauri::AppHandle) -> Result<String, String> {
    let settings_manager = SettingsManager::new(app_handle).map_err(|e| {
        format_error(
            templates::FAILED_TO_INITIALIZE,
            components::SETTINGS_MANAGER,
            e,
        )
    })?;

    let app_settings = settings_manager
        .get_all_settings()
        .await
        .map_err(|e| format_error(templates::FAILED_TO_LOAD, actions::SETTINGS, e))?;

    Ok(app_settings.agent.execution_mode)
}

/// Set agent mode
#[tauri::command]
pub(crate) async fn set_agent_mode(
    app_handle: tauri::AppHandle,
    mode: String,
) -> Result<(), String> {
    let settings_manager = SettingsManager::new(app_handle).map_err(|e| {
        format_error(
            templates::FAILED_TO_INITIALIZE,
            components::SETTINGS_MANAGER,
            e,
        )
    })?;

    let _agent_mode = AgentMode::from_str(&mode).ok_or_else(|| {
        format!(
            "Invalid agent mode: '{}'. Must be 'single' or 'multi'",
            mode
        )
    })?;

    // Load current agent settings
    let mut app_settings = settings_manager
        .get_all_settings()
        .await
        .map_err(|e| format_error(templates::FAILED_TO_LOAD, actions::SETTINGS, e))?;

    // Update agent execution mode
    app_settings.agent.execution_mode = mode.clone();

    // Save updated settings
    settings_manager
        .save_all_settings(&app_settings)
        .await
        .map_err(|e| format_error(templates::FAILED_TO_SAVE, actions::AGENT_SETTINGS, e))?;

    info!("Set agent mode to: {}", mode);
    Ok(())
}

/// What one small call with a pasted key says about it.
///
/// Setup asks this the moment a key lands in the box, so a person who was
/// handed a key learns whether it works before they leave the step, in plain
/// words, instead of at their first question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KeyCheck {
    /// The provider answered with the key.
    Ok,
    /// The provider says this is not a key it knows.
    Rejected,
    /// The key is real and its account cannot spend: no credit left, a billing
    /// problem, or a spending limit already reached. Trying again will not help;
    /// whoever owns the account has to change something.
    NoCredit,
    /// No verdict: offline, a timeout, or an answer that is not about the key.
    /// Never shown as a failure.
    Unknown,
}

/// How long the check may take before it gives up and says nothing.
const KEY_CHECK_TIMEOUT_SECS: u64 = 8;

/// Error identifiers that mean the account cannot spend, wherever a provider
/// puts them: Anthropic `error.type` and `error.details.error_code`, OpenAI
/// `error.code` (its `error.type` "can still be" `insufficient_quota`, so both
/// are read).
/// <https://platform.claude.com/docs/en/api/errors>
/// <https://developers.openai.com/api/docs/guides/error-codes>
const CANNOT_SPEND_CODES: &[&str] = &[
    "billing_error",
    "enforced_spend_limit_reached",
    "insufficient_quota",
    "credit_balance_exhausted",
    "organization_spend_limit_exceeded",
    "project_spend_limit_exceeded",
    "organization_usage_limit_exceeded",
];

/// Whether an error body says the account behind the key cannot spend.
fn says_account_cannot_spend(status: u16, body: &str) -> bool {
    let coded = serde_json::from_str::<serde_json::Value>(body).is_ok_and(|json| {
        ["/error/type", "/error/code", "/error/details/error_code"]
            .iter()
            .filter_map(|path| json.pointer(path).and_then(|v| v.as_str()))
            .any(|code| CANNOT_SPEND_CODES.contains(&code))
    });
    if coded {
        return true;
    }
    // Some of these answers carry no code of their own, only the sentence. A
    // spend limit the account owner set is a plain `invalid_request_error`.
    // Only a client error can be about the account: a 5xx body is the provider's
    // own trouble, whatever words it carries.
    if !(400..500).contains(&status) {
        return false;
    }
    let body = body.to_ascii_lowercase();
    body.contains("credit balance")
        || body.contains("reached your specified api usage limits")
        || body.contains("reached your specified workspace api usage limits")
        // Gemini, past-due billing.
        || (status == 403 && body.contains("outstanding balance"))
}

/// Read a provider's answer. Only a definite statement about the key or its
/// balance counts against it; everything else (a retired model id, a rate
/// limit, a server error) is `Unknown`, because telling someone a good key is
/// bad is the worse mistake.
fn classify_key_response(status: u16, body: &str) -> KeyCheck {
    if (200..300).contains(&status) {
        return KeyCheck::Ok;
    }
    // Payment Required: Anthropic `billing_error`, Gemini with prepaid credit
    // used up.
    if status == 402 || says_account_cannot_spend(status, body) {
        return KeyCheck::NoCredit;
    }
    let body = body.to_ascii_lowercase();
    if status == 401 || body.contains("api key not valid") || body.contains("api_key_invalid") {
        return KeyCheck::Rejected;
    }
    KeyCheck::Unknown
}

/// Try a key against its provider without saving it. The key is sent only to
/// that provider and is never logged.
#[tauri::command]
pub(crate) async fn check_provider_api_key(
    provider_id: String,
    api_key: String,
) -> Result<KeyCheck, String> {
    let api_key = api_key.trim();
    if api_key.is_empty() {
        return Ok(KeyCheck::Unknown);
    }
    let Some(model) = BrainFactory::list_providers()
        .into_iter()
        .find(|p| p.id == provider_id)
        .map(|p| p.default_model)
    else {
        return Ok(KeyCheck::Unknown);
    };
    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(KEY_CHECK_TIMEOUT_SECS))
        .build()
    else {
        return Ok(KeyCheck::Unknown);
    };

    // The smallest request that makes each provider look at the key and the
    // balance behind it. Listing models would be free and would catch a bad key,
    // but it answers 200 for an account with no credit (Google says its model
    // list does not check billing), which is the failure a person handed a key
    // is most likely to meet. So each provider gets one real, tiny message. A
    // retired default model answers 404, which reads as `Unknown`, never as a
    // bad key.
    let request = match provider_id.as_str() {
        "anthropic" => client
            .post("https://api.anthropic.com/v1/messages")
            .header("x-api-key", api_key)
            .header("anthropic-version", "2023-06-01")
            .json(&serde_json::json!({
                "model": model,
                "max_tokens": 1,
                "messages": [{ "role": "user", "content": "hi" }],
            })),
        "openai" => client
            .post("https://api.openai.com/v1/chat/completions")
            .bearer_auth(api_key)
            .json(&serde_json::json!({
                "model": model,
                "max_completion_tokens": 16,
                "messages": [{ "role": "user", "content": "hi" }],
            })),
        "gemini" => client
            .post(format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
            ))
            .header("x-goog-api-key", api_key)
            .json(&serde_json::json!({
                "contents": [{ "role": "user", "parts": [{ "text": "hi" }] }],
                "generationConfig": { "maxOutputTokens": 16 },
            })),
        _ => return Ok(KeyCheck::Unknown),
    };

    let verdict = match request.send().await {
        Ok(response) => {
            let status = response.status().as_u16();
            let body = response.text().await.unwrap_or_default();
            classify_key_response(status, &body)
        }
        Err(_) => KeyCheck::Unknown,
    };
    info!("Key check for {}: {:?}", provider_id, verdict);
    Ok(verdict)
}

#[cfg(test)]
mod key_check_tests {
    use super::*;

    #[test]
    fn a_success_is_ok() {
        assert_eq!(classify_key_response(200, "{}"), KeyCheck::Ok);
    }

    #[test]
    fn an_unknown_key_is_rejected() {
        assert_eq!(
            classify_key_response(401, r#"{"error":{"type":"authentication_error"}}"#),
            KeyCheck::Rejected
        );
        assert_eq!(
            classify_key_response(400, "API key not valid. Please pass a valid API key."),
            KeyCheck::Rejected
        );
        assert_eq!(
            classify_key_response(
                400,
                r#"{"error":{"status":"INVALID_ARGUMENT","details":[{"reason":"API_KEY_INVALID"}]}}"#
            ),
            KeyCheck::Rejected
        );
        assert_eq!(
            classify_key_response(401, r#"{"error":{"code":"invalid_api_key"}}"#),
            KeyCheck::Rejected
        );
    }

    #[test]
    fn an_empty_account_is_no_credit() {
        assert_eq!(
            classify_key_response(400, "Your credit balance is too low to access the API."),
            KeyCheck::NoCredit
        );
        assert_eq!(
            classify_key_response(429, r#"{"error":{"type":"insufficient_quota"}}"#),
            KeyCheck::NoCredit
        );
    }

    /// LAC-9512: the documented ways each provider says the account cannot pay.
    #[test]
    fn documented_billing_answers_are_no_credit() {
        let cases = [
            (
                402,
                r#"{"type":"error","error":{"type":"billing_error","message":"There's an issue with your billing or payment information."}}"#,
            ),
            (
                400,
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"You have reached your specified API usage limits."}}"#,
            ),
            (
                400,
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"You have reached your specified workspace API usage limits."}}"#,
            ),
            (
                429,
                r#"{"type":"error","error":{"type":"rate_limit_error","details":{"error_code":"enforced_spend_limit_reached"}}}"#,
            ),
            (429, r#"{"error":{"code":"credit_balance_exhausted"}}"#),
            (
                429,
                r#"{"error":{"type":"x","code":"organization_spend_limit_exceeded"}}"#,
            ),
            (429, r#"{"error":{"code":"project_spend_limit_exceeded"}}"#),
            (
                429,
                r#"{"error":{"code":"organization_usage_limit_exceeded"}}"#,
            ),
            (
                402,
                r#"{"error":{"code":402,"message":"Your Prepay credit balance is depleted."}}"#,
            ),
            (
                403,
                r#"{"error":{"code":403,"status":"PERMISSION_DENIED","message":"Your project has an outstanding balance."}}"#,
            ),
        ];
        for (status, body) in cases {
            assert_eq!(
                classify_key_response(status, body),
                KeyCheck::NoCredit,
                "{status} {body}"
            );
        }
    }

    /// A limit that clears by waiting says nothing about the account's balance.
    #[test]
    fn a_passing_limit_is_not_no_credit() {
        for body in [
            r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#,
            r#"{"error":{"type":"requests","code":"rate_limit_exceeded"}}"#,
            r#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"Quota exceeded"}}"#,
        ] {
            assert_eq!(
                classify_key_response(429, body),
                KeyCheck::Unknown,
                "{body}"
            );
        }
    }

    #[test]
    fn a_server_error_is_not_no_credit_whatever_it_says() {
        assert_eq!(
            classify_key_response(500, "upstream: your credit balance lookup failed"),
            KeyCheck::Unknown
        );
    }

    #[test]
    fn anything_else_is_not_held_against_the_key() {
        assert_eq!(classify_key_response(403, "forbidden"), KeyCheck::Unknown);
        assert_eq!(
            classify_key_response(404, "model not found"),
            KeyCheck::Unknown
        );
        assert_eq!(
            classify_key_response(429, "rate limited"),
            KeyCheck::Unknown
        );
        assert_eq!(classify_key_response(500, ""), KeyCheck::Unknown);
    }
}
