//! # `juno://` links
//!
//! A link takes the person somewhere in Juno. It never changes anything.
//! Any web page, message or app can fire a `juno://` URL at this Mac, so the
//! grammar has no way to say "set": [`JunoLink`] has no value in it, and the
//! only code that runs for a link is navigation. A test pins both.
//!
//! ```text
//! juno://settings                           open Settings
//! juno://settings/<pane>                    open it on a pane (voice, ai, security ...)
//! juno://settings/<pane>?highlight=<id>     the pane that owns <id>, scrolled to it and flashed
//! juno://settings?highlight=<id>            the same, without naming the pane
//! juno://settings/<pane>?suggest=<option>   the same, with <option> offered as one button
//! ```
//!
//! Pane and setting ids come from [`crate::settings::registry`]. A highlight
//! resolves leniently: an exact setting id, then a setting id's last segment
//! or alias (`voice` is `audio.voice`), then a pane id, otherwise General.
//! An unknown id opens Settings on General, silently. Extra path segments and unknown
//! query keys (`?set=`, `?value=`) are ignored. Case does not matter.
//!
//! ## `?suggest=` offers; it does not set
//!
//! `juno://settings/models?suggest=balanced` opens Models with the Balanced
//! row offered and one button on it. **The link still only navigates.** The
//! option travels to the window as display state, and the write happens
//! through the window's own path when the person presses the button, exactly
//! as if they had picked the row by hand.
//!
//! What a link may offer is an allowlist in the registry
//! ([`SettingSpec::suggestible`]), per setting and opted into explicitly. The
//! link carries an **index into that compiled set, never a value**:
//! [`SettingsTarget::Suggest`] holds a `&'static str` borrowed from the
//! setting's own slice, so whatever a web page puts in the URL, the only
//! strings that can come out of [`parse`] are the ones compiled into this
//! app. A setting that does not opt in, an option it does not offer, or an
//! ambiguous link all parse to exactly the plain navigation link, silently.
//!
//! Suggestibility is **not** derived from the value kind. Three settings take
//! a fixed list of choices and one of them is `security.permission_mode`, so a
//! rule like "any `Choice` row is suggestible" would hand every web page a
//! button that turns auto-approval on.
//!
//! A link runs through the same functions the `settings` tool's `open` and
//! `highlight` actions use (`settings_tool::open_pane`, `settings_tool::highlight`),
//! including turning "Show advanced settings" on when the target needs it.
//!
//! ## Where links arrive
//!
//! - Cold launch: macOS starts Juno with the URL. `tauri-plugin-deep-link`
//!   keeps it for [`register`], which handles it once the app has settled.
//! - Running app: the plugin's `on_open_url` callback.
//! - A link clicked in a chat reply: the window forwards the href to the
//!   `open_juno_link` command, so it never reaches the browser.
//!
//! New routes are new [`JunoLink`] variants plus an arm in [`parse`] and [`handle`].

use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use tauri::AppHandle;
use tracing::{info, warn};

use crate::settings::registry::{self, resolve_target, Pane, Resolved, SettingKey};

const SCHEME: &str = "juno";

/// Longer than any real link; anything past it is not one.
const MAX_LINK_LEN: usize = 2048;

/// How long a link that launched the app waits, so the bar and the settings
/// store are up before a window is asked for.
pub(crate) const COLD_LAUNCH_SETTLE_MS: u64 = 1500;

/// Where a link goes. Navigation only: there is deliberately no value here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JunoLink {
    Settings(SettingsTarget),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTarget {
    /// The window, on whatever pane it shows.
    Window,
    /// The window on one pane.
    Pane(Pane),
    /// The pane that owns the setting, scrolled to its row and flashed.
    Setting(SettingKey),
    /// The setting's row, with one of its options **offered**: the window
    /// draws a single button and nothing changes until the person presses it.
    ///
    /// The `&'static str` is borrowed from that setting's own
    /// [`registry::suggestible_option`] slice, never from the URL, so the set
    /// of things any link can propose is finite and compiled in. This is
    /// still navigation: following it reaches `settings_tool::suggest`, which
    /// opens and points, and the write runs from the window afterwards.
    Suggest(SettingKey, &'static str),
}

/// The link that opens Settings at `pane`, or at the pane that owns `key`
/// with the row highlighted. The inverse of [`parse`].
pub fn settings_link(pane: Option<Pane>, key: Option<SettingKey>) -> String {
    match (key, pane) {
        (Some(key), _) => {
            let spec = key.spec();
            format!(
                "{SCHEME}://settings/{}?highlight={}",
                spec.pane.id(),
                utf8_percent_encode(spec.id, NON_ALPHANUMERIC_KEEP_ID)
            )
        }
        (None, Some(pane)) => format!("{SCHEME}://settings/{}", pane.id()),
        (None, None) => format!("{SCHEME}://settings"),
    }
}

/// The link that opens Settings on `key`'s pane with `option` offered as one
/// button. `None` when that setting does not offer that option, so there is no
/// way to build a link naming something the allowlist would refuse to read
/// back. The inverse of the `?suggest=` half of [`parse`].
pub fn suggest_link(key: SettingKey, option: &str) -> Option<String> {
    let option = registry::suggestible_option(key, option)?;
    Some(format!(
        "{SCHEME}://settings/{}?highlight={}&suggest={}",
        key.spec().pane.id(),
        utf8_percent_encode(key.spec().id, NON_ALPHANUMERIC_KEEP_ID),
        utf8_percent_encode(option, NON_ALPHANUMERIC_KEEP_ID)
    ))
}

/// Setting ids are `group.name` with dots, dashes and underscores; leave those
/// readable and encode everything else.
const NON_ALPHANUMERIC_KEEP_ID: &percent_encoding::AsciiSet =
    &NON_ALPHANUMERIC.remove(b'.').remove(b'-').remove(b'_');

fn decode(part: &str) -> Option<String> {
    percent_decode_str(part)
        .decode_utf8()
        .ok()
        .map(|s| s.into_owned())
}

/// Read a URL. `None` means it is not a Juno link Juno knows (another scheme,
/// another route), and nothing happens. Never fails loudly.
pub fn parse(url: &str) -> Option<JunoLink> {
    let url = url.trim();
    if url.len() > MAX_LINK_LEN {
        return None;
    }
    let (scheme, rest) = url.split_once(':')?;
    if !scheme.eq_ignore_ascii_case(SCHEME) {
        return None;
    }
    let rest = rest.strip_prefix("//")?;
    let rest = rest.split('#').next().unwrap_or("");
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));

    let mut segments = path.split('/').filter(|s| !s.is_empty());
    let route = decode(segments.next()?)?.to_ascii_lowercase();
    match route.as_str() {
        "settings" => Some(JunoLink::Settings(parse_settings(segments.next(), query))),
        _ => None,
    }
}

/// The raw, still-encoded value of one query key, or `None` when it is absent
/// or empty. Only `highlight` and `suggest` are ever asked for; `set`,
/// `value` and the rest are not read. Decoding stays at the call site, so a
/// value that is not valid UTF-8 keeps meaning what it always meant for the
/// key that carried it.
fn query_value<'q>(query: &'q str, key: &str) -> Option<&'q str> {
    query
        .split('&')
        .map(|pair| pair.split_once('=').unwrap_or((pair, "")))
        .find(|(name, _)| decode(name).is_some_and(|n| n.eq_ignore_ascii_case(key)))
        .map(|(_, value)| value)
        .filter(|value| !value.is_empty())
}

fn parse_settings(pane: Option<&str>, query: &str) -> SettingsTarget {
    // Where the link goes with no `suggest` at all. Computed first and always,
    // so a `suggest` that resolves to nothing degrades to *this* rather than
    // to a second code path that has to be kept in step with it.
    let plain = plain_target(pane, query);
    match query_value(query, "suggest").and_then(decode) {
        Some(token) => offered(plain, &token).unwrap_or(plain),
        None => plain,
    }
}

fn plain_target(pane: Option<&str>, query: &str) -> SettingsTarget {
    let general = SettingsTarget::Pane(Pane::General);

    if let Some(value) = query_value(query, "highlight") {
        // Lenient: an exact id, then an id's last segment or alias ("voice" is
        // `audio.voice`), then a pane, otherwise General. Still navigation only.
        return match decode(value).and_then(|name| resolve_target(&name)) {
            Some(Resolved::Setting(key)) => SettingsTarget::Setting(key),
            Some(Resolved::Pane(pane)) => SettingsTarget::Pane(pane),
            None => general,
        };
    }
    match pane {
        Some(name) => match decode(name).and_then(|n| Pane::from_name(&n)) {
            Some(pane) => SettingsTarget::Pane(pane),
            None => general,
        },
        None => SettingsTarget::Window,
    }
}

/// Upgrade a plain target to one that offers `token`, or `None` to leave it
/// exactly as it was.
///
/// Which setting the offer is for comes from where the link already points: a
/// `highlight` names it outright, and a bare pane names it when exactly one
/// setting on that pane offers the token. The token itself then has to be a
/// member of that setting's compiled option slice, and what comes back is the
/// slice's own string.
///
/// Every `None` here means "only navigate", silently: a setting that does not
/// opt in, an option it does not offer, an ambiguous pane, a bare
/// `juno://settings?suggest=`.
fn offered(plain: SettingsTarget, token: &str) -> Option<SettingsTarget> {
    let key = match plain {
        SettingsTarget::Setting(key) => key,
        SettingsTarget::Pane(pane) => registry::suggestible_on_pane(pane, token)?,
        SettingsTarget::Window | SettingsTarget::Suggest(..) => return None,
    };
    let option = registry::suggestible_option(key, token)?;
    Some(SettingsTarget::Suggest(key, option))
}

/// Go where the link says. Navigation through the settings tool's own paths.
pub async fn handle(app: &AppHandle, link: JunoLink) {
    use crate::agent::tools::settings_tool;
    let JunoLink::Settings(target) = link;
    let outcome = match target {
        SettingsTarget::Window => settings_tool::open_pane(app, None).await,
        SettingsTarget::Pane(pane) => settings_tool::open_pane(app, Some(pane)).await,
        SettingsTarget::Setting(key) => settings_tool::highlight(app, key).await,
        // Points at the row and hands the window one option to offer. The
        // option is display state; the person's press is what writes.
        SettingsTarget::Suggest(key, option) => settings_tool::suggest(app, key, option).await,
    };
    if let Err(e) = outcome {
        // Nothing to tell the person: a link that cannot be followed does nothing.
        warn!("[DeepLink] Could not follow {link:?}: {e}");
    }
}

/// Parse and follow one URL, off the caller's thread.
pub fn handle_url(app: &AppHandle, url: &str, settle_ms: u64) {
    let Some(link) = parse(url) else {
        return;
    };
    info!("[DeepLink] {link:?}");
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if settle_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(settle_ms)).await;
        }
        handle(&app, link).await;
    });
}

/// Listen for links, and follow the one that launched the app. Call from setup.
pub fn register(app: &AppHandle) {
    use tauri_plugin_deep_link::DeepLinkExt;

    let deep_link = app.deep_link();

    let running = app.clone();
    deep_link.on_open_url(move |event| {
        for url in event.urls() {
            handle_url(&running, url.as_str(), 0);
        }
    });

    // Cold launch: the URL that started the app.
    match deep_link.get_current() {
        Ok(Some(urls)) => {
            for url in urls {
                handle_url(app, url.as_str(), COLD_LAUNCH_SETTLE_MS);
            }
        }
        Ok(None) => {}
        Err(e) => warn!("[DeepLink] Could not read the launch URL: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::registry::all_specs;

    fn settings(url: &str) -> SettingsTarget {
        match parse(url) {
            Some(JunoLink::Settings(target)) => target,
            None => panic!("{url} did not parse"),
        }
    }

    const GENERAL: SettingsTarget = SettingsTarget::Pane(Pane::General);

    #[test]
    fn bare_settings_opens_the_window() {
        assert_eq!(settings("juno://settings"), SettingsTarget::Window);
        assert_eq!(settings("juno://settings/"), SettingsTarget::Window);
    }

    #[test]
    fn a_pane_by_sidebar_id() {
        assert_eq!(
            settings("juno://settings/voice"),
            SettingsTarget::Pane(Pane::Audio)
        );
        assert_eq!(
            settings("juno://settings/ai"),
            SettingsTarget::Pane(Pane::Providers)
        );
        assert_eq!(
            settings("juno://settings/advanced"),
            SettingsTarget::Pane(Pane::Advanced)
        );
    }

    #[test]
    fn a_pane_by_name_too() {
        assert_eq!(
            settings("juno://settings/audio"),
            SettingsTarget::Pane(Pane::Audio)
        );
    }

    #[test]
    fn highlight_names_the_pane_that_owns_the_setting() {
        let key = SettingKey::JunoVoice;
        let url = format!("juno://settings?highlight={}", key.spec().id);
        assert_eq!(settings(&url), SettingsTarget::Setting(key));
    }

    #[test]
    fn highlight_voice_lands_on_the_voice_setting_in_the_voice_pane() {
        let target = settings("juno://settings?highlight=voice");
        assert_eq!(target, SettingsTarget::Setting(SettingKey::JunoVoice));
        // The setting lives on the Voice pane (sidebar id "voice") and its row
        // is the one the window flashes.
        let spec = SettingKey::JunoVoice.spec();
        assert_eq!(spec.pane, Pane::Audio);
        assert_eq!(spec.pane.id(), "voice");
        assert_eq!(spec.row, "juno-voice");
    }

    #[test]
    fn highlight_resolves_leniently() {
        // Exact id, last segment, alias, in that order.
        assert_eq!(
            settings("juno://settings?highlight=audio.voice"),
            SettingsTarget::Setting(SettingKey::JunoVoice)
        );
        assert_eq!(
            settings("juno://settings?highlight=Speaking_Speed"),
            SettingsTarget::Setting(SettingKey::SpeakingSpeed)
        );
        assert_eq!(
            settings("juno://settings?highlight=mic"),
            SettingsTarget::Setting(SettingKey::InputDevice)
        );
        // A pane id when no setting answers to it.
        assert_eq!(
            settings("juno://settings?highlight=security"),
            SettingsTarget::Pane(Pane::Security)
        );
        assert_eq!(
            settings("juno://settings?highlight=providers"),
            SettingsTarget::Pane(Pane::Providers)
        );
    }

    #[test]
    fn highlight_wins_over_a_pane_that_disagrees() {
        let key = SettingKey::JunoVoice;
        let url = format!("juno://settings/security?highlight={}", key.spec().id);
        assert_eq!(settings(&url), SettingsTarget::Setting(key));
    }

    #[test]
    fn unknown_ids_open_general() {
        assert_eq!(settings("juno://settings/nope"), GENERAL);
        assert_eq!(settings("juno://settings?highlight=nope.nothing"), GENERAL);
        assert_eq!(settings("juno://settings/voice?highlight=nope"), GENERAL);
        assert_eq!(settings("juno://settings/%FF%FE"), GENERAL);
    }

    #[test]
    fn an_empty_highlight_is_no_highlight() {
        assert_eq!(
            settings("juno://settings/voice?highlight="),
            SettingsTarget::Pane(Pane::Audio)
        );
    }

    #[test]
    fn percent_encoding_is_decoded() {
        let key = SettingKey::JunoVoice;
        let id = key.spec().id.replace('.', "%2E");
        assert_eq!(
            settings(&format!("juno://settings?highlight={id}")),
            SettingsTarget::Setting(key)
        );
        assert_eq!(
            settings("juno://settings/%76oice"),
            SettingsTarget::Pane(Pane::Audio)
        );
        assert_eq!(
            settings("juno://settings/security%20%26%20privacy"),
            SettingsTarget::Pane(Pane::Security)
        );
        assert_eq!(
            settings("juno://%73ettings/voice"),
            SettingsTarget::Pane(Pane::Audio)
        );
    }

    #[test]
    fn extra_path_segments_are_ignored() {
        assert_eq!(
            settings("juno://settings/voice/extra/more"),
            SettingsTarget::Pane(Pane::Audio)
        );
    }

    #[test]
    fn a_fragment_is_ignored() {
        assert_eq!(
            settings("juno://settings/voice#anything"),
            SettingsTarget::Pane(Pane::Audio)
        );
    }

    #[test]
    fn case_does_not_matter() {
        assert_eq!(
            settings("JUNO://Settings/VOICE"),
            SettingsTarget::Pane(Pane::Audio)
        );
        let key = SettingKey::JunoVoice;
        let url = format!(
            "juno://settings?HighLight={}",
            key.spec().id.to_ascii_uppercase()
        );
        assert_eq!(settings(&url), SettingsTarget::Setting(key));
    }

    #[test]
    fn other_schemes_and_routes_do_nothing() {
        assert_eq!(parse("https://settings/voice"), None);
        assert_eq!(parse("juno://elsewhere"), None);
        assert_eq!(parse("juno:settings"), None);
        assert_eq!(parse("juno://"), None);
        assert_eq!(parse(""), None);
        assert_eq!(
            parse(&format!("juno://settings/{}", "a".repeat(3000))),
            None
        );
    }

    /// A link only navigates. `set` and `value` mean nothing in the grammar, so
    /// adding them changes nothing about where a link goes.
    #[test]
    fn a_link_cannot_ask_for_a_change() {
        let key = SettingKey::PlaySounds;
        let id = key.spec().id;
        let plain = format!("juno://settings/voice?highlight={id}");
        for extra in [
            "set=false",
            "value=false",
            "set=audio.play_sounds&value=true",
            "action=set",
            "key=audio.play_sounds&value=1",
            // `suggest` is in the grammar, but only as an offer, and only for
            // a setting that opted in. `audio.play_sounds` did not, so these
            // are as inert as `set=`. Without these cases a `suggest=` key
            // slipped past this test without ever being looked at.
            "suggest=true",
            "suggest=false",
            "suggest=balanced",
            "suggest=fast",
            "suggest=audio.play_sounds",
        ] {
            assert_eq!(
                parse(&format!("{plain}&{extra}")),
                parse(&plain),
                "{extra} changed what the link does"
            );
            assert_eq!(
                parse(&format!("juno://settings/voice?{extra}")),
                parse("juno://settings/voice"),
                "{extra} changed what the link does"
            );
        }
        // A `set` route does not exist either.
        assert_eq!(parse("juno://set/audio.play_sounds?value=false"), None);
        assert_eq!(
            parse("juno://settings/set?value=false"),
            Some(JunoLink::Settings(GENERAL))
        );
    }

    /// The pointed version of the case above: aimed squarely at the setting
    /// that must never be proposable, with its own real values. Permission
    /// mode is a `V::Choice` exactly like the dictation model, so this is the
    /// test that fails if suggestibility is ever keyed off the value kind
    /// instead of the per-setting opt-in.
    #[test]
    fn a_suggest_link_cannot_offer_auto_approval() {
        let key = SettingKey::PermissionMode;
        let id = key.spec().id;
        for option in ["dont_ask", "ask_when_risky", "ask_first", "DONT_ASK"] {
            let plain = format!("juno://settings/security?highlight={id}");
            assert_eq!(
                parse(&format!("{plain}&suggest={option}")),
                parse(&plain),
                "a link offered permission_mode={option}"
            );
            // And by the pane alone, which is the shape the first use takes.
            assert_eq!(
                parse(&format!("juno://settings/security?suggest={option}")),
                parse("juno://settings/security"),
                "a link offered permission_mode={option} by pane"
            );
        }
        assert!(
            key.spec().suggestible.is_empty(),
            "permission mode opted in to being suggestible"
        );
    }

    /// Every protected setting is also unsuggestible today. Not implied by the
    /// design (the two flags answer different questions and a suggest link
    /// never writes), so it is asserted rather than assumed: opening one of
    /// these to a link has to be a deliberate edit that fails here first.
    #[test]
    fn no_protected_setting_is_suggestible() {
        for spec in all_specs().filter(|s| s.protected) {
            assert!(
                spec.suggestible.is_empty(),
                "{} is protected and offers {:?} to a link",
                spec.id,
                spec.suggestible
            );
        }
    }

    /// `?suggest=` offers one of a compiled set, and the string it yields is
    /// the registry's own, by pointer. Nothing a URL carries can come out of
    /// [`parse`], so there is no path from link text to a value.
    #[test]
    fn a_parsed_option_is_the_registrys_own_string() {
        let mut offers = 0;
        for spec in all_specs() {
            for option in spec.suggestible {
                // Spelled differently in the URL every way the grammar allows,
                // so a parse that echoed the URL would be caught.
                for spelling in [
                    option.to_string(),
                    option.to_ascii_uppercase(),
                    option.replace('a', "%61"),
                ] {
                    let url = format!(
                        "juno://settings/{}?highlight={}&suggest={spelling}",
                        spec.pane.id(),
                        spec.id
                    );
                    match parse(&url) {
                        Some(JunoLink::Settings(SettingsTarget::Suggest(key, got))) => {
                            assert_eq!(key, spec.key, "{url}");
                            assert!(
                                std::ptr::eq(got, *option),
                                "{url} yielded a string that is not the registry's own"
                            );
                            offers += 1;
                        }
                        other => panic!("{url} did not offer anything: {other:?}"),
                    }
                }
            }
        }
        // Non-vacuity: the loop above proves nothing if no setting opts in.
        assert!(
            offers > 0,
            "no setting is suggestible, so nothing was checked"
        );
    }

    /// The stronger half of the statement above, from the other direction: for
    /// every setting and every token, an offer can only ever name a member of
    /// that setting's own slice.
    #[test]
    fn parse_never_offers_an_option_outside_the_slice() {
        let tokens = [
            "balanced",
            "fast",
            "accurate",
            "dont_ask",
            "true",
            "1",
            "BALANCED",
            " balanced ",
            "bal",
            "balanced2",
            "../balanced",
            "%2e%2e",
            "",
            "null",
        ];
        for spec in all_specs() {
            for token in tokens {
                for url in [
                    format!(
                        "juno://settings/{}?highlight={}&suggest={token}",
                        spec.pane.id(),
                        spec.id
                    ),
                    format!("juno://settings/{}?suggest={token}", spec.pane.id()),
                    format!("juno://settings?suggest={token}"),
                ] {
                    if let Some(JunoLink::Settings(SettingsTarget::Suggest(key, got))) = parse(&url)
                    {
                        assert!(
                            key.spec().suggestible.iter().any(|o| std::ptr::eq(*o, got)),
                            "{url} offered {got:?}, which {} does not list",
                            key.spec().id
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_suggest_link_offers_the_dictation_model() {
        let key = SettingKey::DictationModel;
        for option in crate::commands::stt_models::TIER_KEYS {
            assert_eq!(
                settings(&format!("juno://settings/models?suggest={option}")),
                SettingsTarget::Suggest(key, option),
                "the ticket's own link shape for {option}"
            );
            // Case and spacing do not matter, as everywhere else in the grammar.
            assert_eq!(
                settings(&format!(
                    "juno://settings/models?suggest={}",
                    option.to_ascii_uppercase()
                )),
                SettingsTarget::Suggest(key, option)
            );
        }
    }

    /// An option the setting does not offer, an empty one, and one aimed at a
    /// pane that offers nothing: each only navigates, silently, landing
    /// exactly where the same link without `suggest` lands.
    #[test]
    fn an_unknown_option_only_navigates() {
        for url in [
            "juno://settings/models?suggest=speedy",
            "juno://settings/models?suggest=",
            "juno://settings/models?suggest=parakeet-tdt", // a model id, not a tier
            "juno://settings/models?suggest=balanced%FF",  // not valid UTF-8
        ] {
            assert_eq!(
                settings(url),
                SettingsTarget::Pane(Pane::Models),
                "{url} did more than navigate"
            );
        }
        // A pane with no suggestible setting on it at all.
        assert_eq!(
            settings("juno://settings/voice?suggest=balanced"),
            SettingsTarget::Pane(Pane::Audio)
        );
        // And with no pane to pin it to.
        assert_eq!(
            settings("juno://settings?suggest=balanced"),
            SettingsTarget::Window
        );
    }

    /// A suggest link is still a navigation link: it points at the row the
    /// offer is for, so someone who ignores the button is looking at the
    /// setting it was about.
    #[test]
    fn an_offer_points_at_its_own_row() {
        let SettingsTarget::Suggest(key, _) = settings("juno://settings/models?suggest=balanced")
        else {
            panic!("the link did not offer anything");
        };
        let spec = key.spec();
        assert_eq!(spec.pane, Pane::Models);
        assert_eq!(spec.pane.id(), "models");
        assert_eq!(spec.row, "dictation-model");
    }

    #[test]
    fn every_suggestible_option_round_trips() {
        let mut checked = 0;
        for spec in all_specs() {
            for option in spec.suggestible {
                let link = suggest_link(spec.key, option).expect("a listed option builds a link");
                assert_eq!(
                    settings(&link),
                    SettingsTarget::Suggest(spec.key, option),
                    "{link} did not come back as {} = {option}",
                    spec.id
                );
                checked += 1;
            }
            // There is no way to build a link for something not on the list.
            assert_eq!(suggest_link(spec.key, "not-an-option"), None);
        }
        assert!(checked > 0, "nothing was round-tripped");
    }

    /// The code that follows a link must never reach the write path: it opens
    /// and highlights through the settings tool and nothing else. Reads this
    /// file, so a call added later to `authorize_set`, the advanced switch or
    /// the tool's `set` fails here.
    ///
    /// A source scan is only as good as the window it reads, so the window is
    /// checked before it is searched. It is the text before the first test
    /// fence, which is the whole production body only while that fence is the
    /// `mod tests` line below. A stray `cfg(test)` higher up the file would
    /// shrink the window, and every assertion here would then pass without
    /// reading any production code at all (LAC-9749).
    #[test]
    fn following_a_link_never_touches_a_write_path() {
        // The one place this file spells the fence. Bound once so the count
        // below can say exactly how often the spelling is allowed to appear.
        const TEST_FENCE: &str = "#[cfg(test)]";
        // The attribute on `mod tests`, and the literal above that names it.
        const TEST_FENCE_OCCURRENCES: usize = 2;

        let source = include_str!("deep_link.rs");
        let production = source.split(TEST_FENCE).next().unwrap_or(source);

        // The fence has not moved or been joined by another.
        assert_eq!(
            source.matches(TEST_FENCE).count(),
            TEST_FENCE_OCCURRENCES,
            "the test fence count changed, so the window this test reads is no \
             longer the production body: a second fence shrinks it and the \
             assertions below go vacuous"
        );
        // ... and the window really is the whole body: the query parser, the
        // hop into the settings tool, and the last item in the file, so a
        // fence inserted anywhere above the tests excludes one of them.
        for anchor in [
            "fn parse_settings(",
            "pub async fn handle(",
            "pub fn register(",
        ] {
            assert!(
                production.contains(anchor),
                "{anchor} is not in the scanned window, so the window is a \
                 prefix of the production body rather than all of it"
            );
        }

        for forbidden in [
            "authorize_set",
            "apply(",
            "set_advanced",
            "settings_tool::set",
            "AuthorizedChange",
            "NewValue",
            "SettingsManager",
        ] {
            assert!(
                !production.contains(forbidden),
                "deep_link.rs must only navigate, but mentions {forbidden}"
            );
        }
        for allowed in ["settings_tool::open_pane", "settings_tool::highlight"] {
            assert!(production.contains(allowed), "{allowed} is the one path");
        }
    }

    #[test]
    fn every_pane_round_trips() {
        for pane in Pane::ALL {
            let link = settings_link(Some(pane), None);
            assert_eq!(
                settings(&link),
                SettingsTarget::Pane(pane),
                "{link} did not come back as {pane:?}"
            );
        }
        assert_eq!(settings(&settings_link(None, None)), SettingsTarget::Window);
    }

    #[test]
    fn every_setting_round_trips() {
        for spec in all_specs() {
            let key = SettingKey::from_id(spec.id).expect("a registry id is a key");
            let link = settings_link(Some(spec.pane), Some(key));
            assert_eq!(
                settings(&link),
                SettingsTarget::Setting(key),
                "{link} did not come back as {}",
                spec.id
            );
            // Without the pane, the setting alone finds its way.
            assert_eq!(
                settings(&settings_link(None, Some(key))),
                SettingsTarget::Setting(key)
            );
        }
    }
}
