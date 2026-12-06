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

use super::types::{display_name_from_id, Provider};
use crate::settings::manager::SettingsManager;
use crate::settings::ProviderSettings;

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

/// Ports already announced in this process, as (provider, retired id).
///
/// Several brains can be built from the same saved model before the write
/// lands (specialists, sub-agents), and the write can fail; neither may say it
/// twice. A failed save stays in the set, so the person hears it once per
/// launch rather than once per turn.
static ANNOUNCED: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashSet<(String, String)>>,
> = std::sync::OnceLock::new();

/// True the first time this port is seen in the process.
fn first_announcement(ported: &PortedModel) -> bool {
    let set = ANNOUNCED.get_or_init(Default::default);
    match set.lock() {
        Ok(mut seen) => seen.insert((ported.provider_id.to_string(), ported.from_id.clone())),
        Err(poisoned) => poisoned
            .into_inner()
            .insert((ported.provider_id.to_string(), ported.from_id.clone())),
    }
}

/// The model a saved id actually runs on: its replacement when the catalog has
/// retired it, the id itself otherwise.
pub fn effective_model(catalog: &Provider, saved: &str) -> String {
    resolve(catalog, saved).map_or_else(|| saved.to_string(), |p| p.to_id.to_string())
}

/// Tell the person once, inline, then save the new choice.
///
/// The notice is its own tiny message with no spoken content, so a dictation
/// user is not read a model name aloud. It is a complete stream cycle without
/// an `agent_state`, which the chat treats as closing one message and not the
/// run (`useBackendEvents`: only a stream end carrying `agent_state` clears
/// "processing"), so the turn that follows is unaffected.
pub fn announce(app_handle: &AppHandle, ported: &PortedModel) {
    if !first_announcement(ported) {
        return;
    }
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
    save_in_background(app_handle, ported);
}

/// Save the ported choice without saying anything: the non-streaming path.
///
/// It deliberately does not touch the announce guard: a headless or specialist
/// brain that gets here first must not use up the notice a streamed turn owes
/// the person. The swap is a compare-and-swap, so repeating it is harmless.
pub fn save_quietly(app_handle: &AppHandle, ported: &PortedModel) {
    save_in_background(app_handle, ported);
}

fn save_in_background(app_handle: &AppHandle, ported: &PortedModel) {
    let app_handle = app_handle.clone();
    let ported = ported.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = persist(&app_handle, &ported).await {
            warn!(
                "[RetiredModel] Could not save {} -> {} for {}: {e}",
                ported.from_id, ported.to_id, ported.provider_id
            );
        }
    });
}

/// Swap the saved model for the ported one, only if it is still the one we
/// ported from. Returns whether anything changed.
pub fn swap_saved_model(settings: &mut ProviderSettings, ported: &PortedModel) -> bool {
    match settings
        .providers
        .iter_mut()
        .find(|p| p.id == ported.provider_id)
    {
        Some(p) if p.model.as_deref() == Some(ported.from_id.as_str()) => {
            p.model = Some(ported.to_id.to_string());
            true
        }
        _ => false,
    }
}

async fn persist(app_handle: &AppHandle, ported: &PortedModel) -> Result<(), String> {
    let settings_manager = SettingsManager::new(app_handle.clone())
        .map_err(|e| format!("Settings unavailable: {e}"))?;
    // One read-modify-write inside the writer's turn, so a settings change made
    // meanwhile is not overwritten.
    let changed = settings_manager
        .update_provider_settings(|s| swap_saved_model(s, ported))
        .await?;
    if changed {
        info!(
            "[RetiredModel] {} saved model {} is retired, now {}",
            ported.provider_id, ported.from_id, ported.to_id
        );
    }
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

    fn ported() -> PortedModel {
        resolve(&Provider::Anthropic, "claude-sonnet-4-5-20250929").expect("retired")
    }

    fn settings_with(model: Option<&str>) -> ProviderSettings {
        let mut s = ProviderSettings::default();
        for p in s.providers.iter_mut().filter(|p| p.id == "anthropic") {
            p.model = model.map(str::to_string);
        }
        s
    }

    fn saved(s: &ProviderSettings) -> Option<String> {
        s.providers
            .iter()
            .find(|p| p.id == "anthropic")
            .and_then(|p| p.model.clone())
    }

    #[test]
    fn the_saved_retired_model_is_swapped() {
        let p = ported();
        let mut s = settings_with(Some(&p.from_id));
        assert!(swap_saved_model(&mut s, &p));
        assert_eq!(saved(&s).as_deref(), Some(p.to_id));
    }

    #[test]
    fn a_model_changed_meanwhile_is_left_alone() {
        let p = ported();
        let mut s = settings_with(Some(Provider::Anthropic.default_model()));
        assert!(!swap_saved_model(&mut s, &p));
        assert_eq!(
            saved(&s).as_deref(),
            Some(Provider::Anthropic.default_model())
        );
        let mut none = settings_with(None);
        assert!(!swap_saved_model(&mut none, &p));
    }

    #[test]
    fn a_port_is_announced_once_per_process() {
        let p = PortedModel {
            from_id: "claude-test-announce-once-1".to_string(),
            ..ported()
        };
        assert!(first_announcement(&p));
        assert!(!first_announcement(&p));
        assert!(!first_announcement(&p.clone()));
    }

    #[test]
    fn the_effective_model_is_the_ported_one() {
        let p = ported();
        assert_eq!(effective_model(&Provider::Anthropic, &p.from_id), p.to_id);
        let current = Provider::Anthropic.default_model();
        assert_eq!(effective_model(&Provider::Anthropic, current), current);
    }

    #[test]
    fn an_undated_saved_id_is_ported() {
        assert!(resolve(&Provider::Anthropic, "claude-sonnet-4-5").is_some());
    }
}
