//! Where the app menu items that show something take the person.
//!
//! The menu bar is there whatever is on screen: the chat window may be closed,
//! and the Island never shows one. These items used to ask the chat window's
//! page to draw a view, so it opened where nobody could see it (LAC-9188).
//! Each one now goes to a surface Rust can open from any state.

use crate::agent::tools::settings_tool;
use crate::constants::{api::endpoints, app_menu_ids};
use crate::platform::file_panels;
use crate::settings::registry::Pane;
use crate::state::AppState;
use crate::{commands, conversation_history, updater, window_management};
use tauri::{AppHandle, Manager};
use tracing::error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Destination {
    /// The Settings window on a pane, with a row scrolled to and flashed.
    Settings(Pane, Option<&'static str>),
    /// Settings on the Updates row, with a check under way.
    UpdateCheck,
    /// The documentation, in the browser.
    Docs,
    /// A GitHub issue form, in the browser: `"bug"` or `"feature"`.
    IssueForm(&'static str),
    /// A save panel for the conversation on screen.
    ExportChat,
    /// An open panel, then the chat with the imported conversation.
    ImportChat,
}

/// The destination of a menu item, or `None` for an item that is not a way in
/// to something (New Chat, zoom and the like).
pub(crate) fn destination(event_id: &str) -> Option<Destination> {
    Some(match event_id {
        app_menu_ids::SHOW_PERMISSIONS => {
            Destination::Settings(Pane::Security, Some("macos-permission-accessibility"))
        }
        app_menu_ids::KEYBOARD_SHORTCUTS => Destination::Settings(Pane::Triggers, None),
        app_menu_ids::CHECK_FOR_UPDATES => Destination::UpdateCheck,
        app_menu_ids::HELP => Destination::Docs,
        app_menu_ids::SEND_FEEDBACK => Destination::IssueForm("feature"),
        app_menu_ids::REPORT_ISSUE => Destination::IssueForm("bug"),
        app_menu_ids::EXPORT_CHAT => Destination::ExportChat,
        app_menu_ids::IMPORT_CHAT => Destination::ImportChat,
        _ => return None,
    })
}

/// Take the person there, off the menu's thread. A failure is said in an
/// alert, because there may be no Juno window to say it in.
pub(crate) fn open(app: AppHandle, destination: Destination) {
    tauri::async_runtime::spawn(async move {
        let (failed, result) = match destination {
            Destination::Settings(pane, row) => (
                "Couldn't open Settings",
                settings_tool::show_pane(&app, pane, row).await,
            ),
            Destination::UpdateCheck => ("Couldn't check for updates", check_updates(&app).await),
            Destination::Docs => (
                "Couldn't open Juno Help",
                open::that(endpoints::DOCS_URL).map_err(|e| e.to_string()),
            ),
            Destination::IssueForm(kind) => (
                "Couldn't open the form",
                commands::issue_report::open_issue_report(
                    app.clone(),
                    app.state::<AppState>(),
                    kind.to_string(),
                    None,
                    None,
                )
                .await
                .map(drop),
            ),
            Destination::ExportChat => ("Couldn't export the chat", export_chat(&app).await),
            Destination::ImportChat => ("Couldn't import the chat", import_chat(&app).await),
        };
        if let Err(e) = result {
            error!("[Menu] {failed}: {e}");
            if let Err(alert) = file_panels::alert(app, failed, e).await {
                error!("[Menu] Couldn't show the alert: {alert}");
            }
        }
    });
}

async fn check_updates(app: &AppHandle) -> Result<(), String> {
    // A demo build must never update itself. The item is not built there, but
    // an id can still arrive.
    if crate::demo::is_demo_build() {
        return Ok(());
    }
    settings_tool::show_pane(app, Pane::General, Some("app-updates")).await?;
    let (_, channel) = updater::settings_for(app).await?;
    updater::check_and_install(app, channel).await;
    Ok(())
}

async fn export_chat(app: &AppHandle) -> Result<(), String> {
    let id = app
        .state::<AppState>()
        .current_conversation_id
        .lock()
        .await
        .clone();
    let messages = conversation_history::load_messages(app, &id)?;
    if messages.is_empty() {
        return Err("This chat has no messages yet".to_string());
    }
    let json = conversation_history::chat_export_json(&messages)?;
    match file_panels::save_chat_export(app.clone(), json)
        .await?
        .error
    {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

async fn import_chat(app: &AppHandle) -> Result<(), String> {
    if commands::conversations::import_chat(app, &app.state::<AppState>()).await? {
        // The chat window, or the Island's large chat.
        window_management::open_main_window(app.clone()).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_item_that_shows_something_has_a_destination() {
        for id in [
            app_menu_ids::SHOW_PERMISSIONS,
            app_menu_ids::KEYBOARD_SHORTCUTS,
            app_menu_ids::CHECK_FOR_UPDATES,
            app_menu_ids::HELP,
            app_menu_ids::SEND_FEEDBACK,
            app_menu_ids::REPORT_ISSUE,
            app_menu_ids::EXPORT_CHAT,
            app_menu_ids::IMPORT_CHAT,
        ] {
            assert!(destination(id).is_some(), "{id} goes nowhere");
            assert!(crate::menu::is_app_menu_event(id), "{id} is not routed");
        }
    }

    #[test]
    fn report_issue_and_send_feedback_open_different_forms() {
        assert_eq!(
            destination(app_menu_ids::REPORT_ISSUE),
            Some(Destination::IssueForm("bug"))
        );
        assert_eq!(
            destination(app_menu_ids::SEND_FEEDBACK),
            Some(Destination::IssueForm("feature"))
        );
    }

    /// The rows are anchored in the Settings page. A renamed anchor would open
    /// the right pane and point at nothing.
    #[test]
    fn the_rows_pointed_at_exist_in_the_settings_page() {
        let updates = include_str!("../../../src/components/settings/UpdatesGroup.tsx");
        assert!(updates.contains("id=\"app-updates\""));
        let security =
            include_str!("../../../src/components/settings/sections/SecuritySettings.tsx");
        assert!(security.contains("id: \"accessibility\""));
        assert!(security.contains("id={`macos-permission-${permission.id}`}"));
    }
}
