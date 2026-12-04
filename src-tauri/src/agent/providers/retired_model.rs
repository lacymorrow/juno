//! # A saved model that has left the catalog (LAC-6399)
//!
//! A saved model string is sent to the API as written, so a model Anthropic
//! retires keeps failing every query for whoever had it selected, and Settings
//! meanwhile reads "Select model" because the catalog row is gone.
//!
//! The policy (Lacy, 2026-12-01): port the person to the latest model of the
//! same line, say so once in the chat, and save the new choice so it is not
//! decided again. [`Provider::port_retired_model`] holds the rule, a line to
//! latest mapping derived from the catalog, so shipping a new version needs no
//! edit here. This module is the I/O around it: the one-time notice and the
//! write-back.

use tauri::AppHandle;
use tracing::{info, warn};

use super::config::ProviderConfig;
use super::types::{display_name_from_id, Provider};
use crate::settings::manager::SettingsManager;

/// A saved model that was replaced, and what replaced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortedModel {
    pub provider_id: &'static str,
    pub from_id: String,
    pub to_id: &'static str,
    pub to_name: &'static str,
}

impl PortedModel {
    /// The one line the person sees in the chat. Deliberately tiny.
    pub fn notice(&self) -> String {
        format!(
            "{} is retired, so Juno switched you to {}.",
            display_name_from_id(&self.from_id),
            self.to_name
        )
    }
}

/// Decide which model to run for a saved choice, and whether it was ported.
pub fn resolve(catalog: &Provider, saved: &str) -> Option<PortedModel> {
    catalog.port_retired_model(saved).map(|def| PortedModel {
        provider_id: catalog.id(),
        from_id: saved.to_string(),
        to_id: def.id,
        to_name: def.name,
    })
}

/// Tell the person once, inline, then save the new choice.
///
/// The notice is its own tiny message with no spoken content, so a dictation
/// user is not read a model name aloud. The save is best effort: if it fails
/// the next query ports again, so the only cost is the notice repeating.
///
/// Only the streaming path calls this. A non-streaming turn still runs on the
/// ported model but says nothing and does not save it, so it ports again next
/// time. Settings can keep reading "Select model" until a streamed turn runs.
pub fn announce(app_handle: &AppHandle, ported: &PortedModel) {
    let message_id = uuid::Uuid::new_v4().to_string();
    let text = ported.notice();
    crate::agent::tool_logger::emit_stream_start(app_handle, message_id.clone());
    crate::agent::tool_logger::emit_streaming_text_chunk(
        app_handle,
        text.clone(),
        Some(message_id.clone()),
        None,
    );
    crate::agent::tool_logger::emit_stream_end(app_handle, message_id, text);

    let app_handle = app_handle.clone();
    let ported = ported.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = persist(&app_handle, &ported).await {
            warn!("[RetiredModel] Could not save the ported model: {e}");
        }
    });
}

async fn persist(app_handle: &AppHandle, ported: &PortedModel) -> Result<(), String> {
    let settings_manager = SettingsManager::new(app_handle.clone())
        .map_err(|e| format!("Settings unavailable: {e}"))?;
    let mut config = ProviderConfig::load_from_centralized_settings(&settings_manager)
        .await
        .map_err(|e| e.to_string())?;
    // Only replace the choice we ported from: it may have changed since.
    let still_saved = config
        .get_provider_settings(ported.provider_id)
        .and_then(|p| p.model.as_deref())
        == Some(ported.from_id.as_str());
    if !still_saved {
        return Ok(());
    }
    config
        .update_model(ported.provider_id, ported.to_id.to_string())
        .map_err(|e| e.to_string())?;
    config
        .save_to_centralized_settings(&settings_manager)
        .await
        .map_err(|e| e.to_string())?;
    info!(
        "[RetiredModel] {} saved model {} is retired, now {}",
        ported.provider_id, ported.from_id, ported.to_id
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retired_saved_model_resolves_to_its_replacement() {
        let ported = resolve(&Provider::Anthropic, "claude-sonnet-4-5-20250929")
            .expect("retired Sonnet must be ported");
        assert_eq!(ported.provider_id, "anthropic");
        assert!(Provider::Anthropic.knows_model(ported.to_id));
        assert_eq!(
            ported.notice(),
            format!(
                "Claude Sonnet 4.5 is retired, so Juno switched you to {}.",
                ported.to_name
            )
        );
    }

    #[test]
    fn a_catalog_model_resolves_to_nothing() {
        assert!(resolve(&Provider::Anthropic, Provider::Anthropic.default_model()).is_none());
    }
}
