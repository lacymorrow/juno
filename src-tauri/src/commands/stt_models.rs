//! Speech-to-text models: the catalog, what is on disk, what the engine is
//! really running, and the four things a person can do about it (download,
//! cancel, use, delete). The Settings > Models pane and the onboarding offer
//! are display-only over these commands: one status call answers everything,
//! and events carry download progress and switches. The UI never does
//! anything engine-specific; every command takes a catalog id and dispatches
//! by engine internally.
//!
//! Two engines, one list. Whisper models are single ggml files; Parakeet is a
//! directory of ONNX files (manifest in the voice plugin, next to its loader).
//! Every download streams into `<app data>/models/.partial/<id>/` and is moved
//! into place only once every byte is verified, so a loader never finds a
//! half file. A lost connection pauses the download and it resumes by itself
//! (see `model_download`); if the connection stays gone, the bytes so far are
//! kept and the next Download picks up where this one stopped.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager};
use tracing::{debug, error, info, warn};

use tauri_plugin_voice_transcription::{
    downloaded_models_dir, resolve_model_path, resolve_parakeet_model_dir,
    AlwaysListeningController, EngineManager, ParakeetVariant, SavedStt, SharedWhisperManager,
    SttProvider, TranscriptionEngine, VoiceController, VoiceTranscriptionConfig,
    PARAKEET_SUPPORTED,
};

use super::model_download::{fetch_resumable, FetchError, FetchEvent, FetchTarget, RetryPolicy};
use crate::constants::events::stt_models as events;
use crate::constants::settings::{store_keys, SETTINGS_STORE_FILE};
use crate::settings::manager::SettingsManager;
use crate::settings::VoiceTranscriptionSettings;
use tauri_plugin_store::StoreExt;

const WHISPER_BASE_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";

/// Catalog id of the recommended Parakeet model: TDT, which writes capitals
/// and punctuation itself. The Balanced row on Apple Silicon.
pub const PARAKEET_ID: &str = "parakeet-tdt";
/// Catalog id of the original Parakeet model (CTC, lowercase and unpunctuated).
/// Kept so people who downloaded it keep dictating on it; Advanced list only.
pub const PARAKEET_CTC_ID: &str = "parakeet-ctc";
/// Catalog id of the model that ships inside the app bundle.
pub const BUNDLED_ID: &str = "tiny-en";

/// Staging directory for in-flight downloads, inside the models dir.
const PARTIAL_DIR: &str = ".partial";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Whisper,
    Parakeet,
}

impl Engine {
    fn as_str(self) -> &'static str {
        match self {
            Engine::Whisper => "whisper",
            Engine::Parakeet => "parakeet",
        }
    }
}

/// One catalog entry. Speed and accuracy are 1..=5 pips, set from numbers,
/// not vibes:
/// - Accuracy: word error rate measured through Juno's own dictation path on
///   fixed clips (`docs/dictation-accuracy.md`; the numbers are in the voice
///   plugin's `tests/dictation/baseline.json`). A test below fails when the
///   pips contradict them. Models within a point of each other are a tie on
///   that set, so their order is judgement, informed by their model cards.
/// - Speed: relative decode cost on Apple Silicon. tiny.en is about a tenth of
///   turbo's compute; Parakeet is one encoder pass per utterance (CTC) or one
///   pass plus a cheap token-skipping decoder (TDT), 3000+ RTFx on GPU per
///   their cards, so both land with the small models despite their size;
///   large-v3 is roughly five times turbo.
#[derive(Debug, Clone, Copy)]
pub struct ModelDef {
    pub id: &'static str,
    pub engine: Engine,
    pub name: &'static str,
    /// ggml filename for Whisper models; the model directory's name under
    /// `<app data>/models/` for Parakeet (`ParakeetVariant::dir_leaf`).
    pub filename: &'static str,
    /// Shown to the person, and the floor a Whisper download must clear to
    /// count as a model file rather than a block page (`min_bytes_for`).
    /// There is no second place to keep in step: the floor is derived from
    /// this, so correcting a size corrects the floor with it.
    pub size_mb: u32,
    pub bundled: bool,
    /// Parakeet only builds on Apple Silicon (parakeet-rs / ort). Mirrors
    /// `PARAKEET_SUPPORTED` in the voice plugin, which is derived from the
    /// same `cfg` that decides whether the dependency links at all; a test
    /// below holds the two together.
    pub arm64_only: bool,
    pub speed: u8,
    pub accuracy: u8,
}

const CATALOG: &[ModelDef] = &[
    ModelDef {
        id: BUNDLED_ID,
        engine: Engine::Whisper,
        name: "Whisper tiny.en",
        filename: "ggml-tiny.en.bin",
        size_mb: 75,
        bundled: true,
        arm64_only: false,
        speed: 5,
        accuracy: 2,
    },
    ModelDef {
        id: PARAKEET_ID,
        engine: Engine::Parakeet,
        name: "Parakeet TDT 0.6B",
        filename: "parakeet-tdt",
        size_mb: 661,
        bundled: false,
        arm64_only: true,
        speed: 4,
        accuracy: 5,
    },
    ModelDef {
        id: PARAKEET_CTC_ID,
        engine: Engine::Parakeet,
        name: "Parakeet CTC 0.6B",
        filename: "parakeet-ctc",
        size_mb: 612,
        bundled: false,
        arm64_only: true,
        speed: 4,
        accuracy: 4,
    },
    ModelDef {
        id: "large-v3-turbo",
        engine: Engine::Whisper,
        name: "Whisper large-v3-turbo",
        filename: "ggml-large-v3-turbo-q5_0.bin",
        size_mb: 600,
        bundled: false,
        arm64_only: false,
        speed: 3,
        accuracy: 4,
    },
    ModelDef {
        id: "large-v3",
        engine: Engine::Whisper,
        name: "Whisper large-v3",
        filename: "ggml-large-v3.bin",
        size_mb: 3100,
        bundled: false,
        arm64_only: false,
        speed: 1,
        accuracy: 5,
    },
    ModelDef {
        id: "small-en",
        engine: Engine::Whisper,
        name: "Whisper small.en",
        filename: "ggml-small.en.bin",
        size_mb: 466,
        bundled: false,
        arm64_only: false,
        speed: 4,
        accuracy: 3,
    },
];

/// The three plain-language rows everyone sees. Advanced settings reveal the
/// rest of the catalog in the same list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tier {
    pub key: &'static str,
    pub name: &'static str,
    pub recommended: bool,
}

const FAST: Tier = Tier {
    key: "fast",
    name: "Fast",
    recommended: false,
};
const BALANCED: Tier = Tier {
    key: "balanced",
    name: "Balanced",
    recommended: true,
};
const ACCURATE: Tier = Tier {
    key: "accurate",
    name: "Most accurate",
    recommended: false,
};

/// The tier keys, in list order.
///
/// **One list.** These are the `Tier::key` values, and they are also the only
/// option strings `models.dictation_model` accepts in the settings registry,
/// and so the only ones a `juno://settings/models?suggest=` link can name. A
/// `static` rather than a `const` so `&TIER_KEYS` is plainly `'static` and
/// needs no promotion.
///
/// A tier, not a model id, is what travels: `tier_for` resolves a tier to a
/// different concrete model per architecture, so one link works on Intel and
/// on Apple Silicon. `tier_keys_are_the_tiers_tier_for_returns` pins the list
/// against `tier_for` on both architectures, so it cannot drift from it.
pub static TIER_KEYS: [&str; 3] = [FAST.key, BALANCED.key, ACCURATE.key];

/// The model a tier key names on this architecture, if the catalog has one.
/// Derived from [`tier_for`] rather than from a second table, so the two
/// directions cannot disagree.
pub fn model_for_tier(arch: &str, tier_key: &str) -> Option<&'static str> {
    catalog_for_arch(arch)
        .into_iter()
        .find(|m| tier_for(arch, m.id).is_some_and(|t| t.key == tier_key))
        .map(|m| m.id)
}

pub fn is_arm64(arch: &str) -> bool {
    arch == "aarch64" || arch == "arm64"
}

/// The CPU architecture the catalog is built for. Debug builds honour
/// `JUNO_DICTATION_ARCH=x86_64` so the Intel row set can be checked on an
/// Apple Silicon machine (the download and engine code paths are unaffected).
pub fn current_arch() -> String {
    #[cfg(debug_assertions)]
    if let Ok(forced) = std::env::var("JUNO_DICTATION_ARCH") {
        if !forced.is_empty() {
            return forced;
        }
    }
    std::env::consts::ARCH.to_string()
}

/// Which tier a model fills on this architecture, if any. Balanced is the
/// recommended default: Parakeet on Apple Silicon, large-v3-turbo on Intel.
pub fn tier_for(arch: &str, id: &str) -> Option<Tier> {
    let balanced_id = if is_arm64(arch) {
        PARAKEET_ID
    } else {
        "large-v3-turbo"
    };
    if id == BUNDLED_ID {
        Some(FAST)
    } else if id == balanced_id {
        Some(BALANCED)
    } else if id == "large-v3" {
        Some(ACCURATE)
    } else {
        None
    }
}

/// The catalog for an architecture: tier rows first (Fast, Balanced, Most
/// accurate), then the rest; Parakeet is absent on Intel.
pub fn catalog_for_arch(arch: &str) -> Vec<&'static ModelDef> {
    let mut models: Vec<&ModelDef> = CATALOG
        .iter()
        .filter(|m| !m.arm64_only || is_arm64(arch))
        .collect();
    let rank = |m: &ModelDef| match tier_for(arch, m.id).map(|t| t.key) {
        Some("fast") => 0,
        Some("balanced") => 1,
        Some("accurate") => 2,
        _ => 3,
    };
    models.sort_by_key(|m| rank(m));
    models
}

pub fn find_def(id: &str) -> Option<&'static ModelDef> {
    CATALOG.iter().find(|m| m.id == id)
}

/// The recommended (Balanced) model id for an architecture.
pub fn recommended_id(arch: &str) -> &'static str {
    if is_arm64(arch) {
        PARAKEET_ID
    } else {
        "large-v3-turbo"
    }
}

/// Whether setup should offer this Mac's Balanced model.
///
/// Rust decides this, not the UI: the offer screen only asks whether to draw
/// itself. Three ways it settles, and all three are remembered:
/// - the person said "Not now" (`declined`),
/// - the person already picked Parakeet by hand (`stt_provider`; picking
///   anything by hand in the Models pane also sets `declined`),
/// - the model is already on disk.
///
/// Nothing here is gated on the kind of Mac. A Mac that cannot run Parakeet
/// has a different Balanced row, not an empty offer: the failure mode this
/// replaced left those Macs dictating on the bundled model for good.
pub fn should_offer_recommended(
    arch: &str,
    declined: bool,
    stt_provider: &str,
    recommended_on_disk: bool,
) -> bool {
    !declined
        && !stt_provider.eq_ignore_ascii_case("parakeet")
        && !recommended_on_disk
        && find_def(recommended_id(arch)).is_some()
}

/// How long the active model has to sit below the Recommended row before
/// Settings says so. A day, because a deliberate downgrade for one task is
/// nobody's business and a week of it is.
pub const BELOW_RECOMMENDED_GRACE_SECS: u64 = 24 * 60 * 60;

/// The best model to dictate on out of the ids in `on_disk`, for this Mac.
///
/// **The bundled tiny.en is a last resort, never a choice** (LAC-6448). It is
/// the fastest row and the first one in the list, which is exactly why it
/// cannot be what Juno reaches for on its own: it has the worst word error
/// rate in the catalog by a wide margin (more than twice Recommended's on the
/// fixed clips), and the person who ends up on it is not told.
///
/// Recommended wins whenever it is on disk, because it is the Mac's best
/// *tradeoff* and not merely its highest pip count: on Intel, large-v3 scores
/// one more accuracy pip than large-v3-turbo and takes about five times the
/// compute to do it, which is why turbo is what that Mac is recommended.
/// Failing that, the highest accuracy, then the fastest at equal accuracy.
///
/// Ids the catalog does not list for this architecture are ignored: the files
/// can be present on a Mac that cannot run them (an Intel Mac restored from
/// an Apple Silicon backup).
pub fn best_available_id(arch: &str, on_disk: &[&str]) -> Option<&'static str> {
    let catalog = catalog_for_arch(arch);
    let available = || catalog.iter().filter(|def| on_disk.contains(&def.id));
    if let Some(def) = available().find(|def| def.id == recommended_id(arch)) {
        return Some(def.id);
    }
    available()
        .max_by_key(|def| (def.accuracy, def.speed))
        .map(|def| def.id)
}

/// Which model takes over when `removing` is deleted, given what is on disk.
/// `None` only when nothing at all would be left, which cannot happen while
/// the bundled model is undeletable.
pub fn fallback_after_removing(
    arch: &str,
    removing: &str,
    on_disk: &[&str],
) -> Option<&'static str> {
    let remaining: Vec<&str> = on_disk
        .iter()
        .copied()
        .filter(|id| *id != removing)
        .collect();
    best_available_id(arch, &remaining)
}

/// Whether `active_id` is less accurate than this Mac's Recommended row.
///
/// Accuracy pips, which come from measured word error rates (see
/// [`ModelDef`]), so this compares measurements and not preferences. "Most
/// accurate" is never below Recommended, and neither is Recommended itself.
/// An id the catalog does not list reads as not below: saying otherwise about
/// a model Juno cannot describe would be a guess.
pub fn below_recommended(arch: &str, active_id: &str) -> bool {
    let Some(active) = find_def(active_id).filter(|d| !d.arm64_only || is_arm64(arch)) else {
        return false;
    };
    let Some(recommended) = find_def(recommended_id(arch)) else {
        return false;
    };
    active.accuracy < recommended.accuracy
}

/// The one line Settings > Models shows when dictation has been running below
/// the Recommended row for more than [`BELOW_RECOMMENDED_GRACE_SECS`], or
/// `None`.
///
/// No popup and no badge: the Balanced row is already in the list with its own
/// Download button, so saying it once above the list is the whole fix. The row
/// is named the way the row names itself (its tier's outcome name, or the
/// model's own name for the Advanced rows that have no tier), so what the
/// notice points at is findable. It never names the hardware.
pub fn quality_notice_line(
    arch: &str,
    active_id: &str,
    since: Option<u64>,
    now: u64,
) -> Option<String> {
    if !below_recommended(arch, active_id) {
        return None;
    }
    // `checked_sub` rather than a subtraction: a clock that went backwards (a
    // timezone fix, a restored backup) must produce no notice, not a day
    // count that wrapped around.
    let elapsed = now.checked_sub(since?)?;
    if elapsed <= BELOW_RECOMMENDED_GRACE_SECS {
        return None;
    }
    let days = elapsed / BELOW_RECOMMENDED_GRACE_SECS;
    let active = find_def(active_id)?;
    let active_name = tier_for(arch, active_id)
        .map(|t| t.name)
        .unwrap_or(active.name);
    let recommended_name = tier_for(arch, recommended_id(arch)).map(|t| t.name)?;
    Some(format!(
        "Dictation has been on {} for {} day{}. {} is more accurate.",
        active_name,
        days,
        if days == 1 { "" } else { "s" },
        recommended_name
    ))
}

/// Why the active model is the active one.
///
/// The whole of LAC-9296 is this distinction. A model the person picked is
/// honoured for good, however far below Recommended it scores. A model Juno
/// landed on by itself — a fallback, a deletion, the bundled model it booted
/// because a path was missing — carries no such weight, and Juno may move
/// dictation up off it later without asking.
///
/// `parakeet_download_declined` cannot answer this question: one piece of
/// housekeeping set it (LAC-6448), which is exactly how a Mac stayed on
/// tiny.en for 31 days with the only recovery path switched off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// A tap on Use, a press of Download on a row, or accepting the setup
    /// offer. Settles the setup offer and is never overridden.
    ByHand,
    /// Juno had to move dictation because the model it was on went away: a
    /// deletion, or a saved path with nothing behind it. Records no choice,
    /// and is written even over a hand pick, because the alternative is
    /// settings naming a model that is not on the Mac.
    Automatic,
    /// The self-heal: Juno moving dictation *up*, unprompted, from a model
    /// that still works perfectly well.
    ///
    /// The only write that yields. Nothing is lost by skipping it — the
    /// person's model is on disk and running — so it is refused outright if a
    /// hand pick landed first, rather than merged. See [`heal_write_wanted`].
    Heal,
}

/// What the marker should read after a switch recorded as `choice`.
///
/// Only a write that *is* a choice records one. `Choice::Automatic` is
/// housekeeping — a deletion, a saved path with nothing behind it — and
/// returns `current` untouched.
///
/// LAC-6448's bug was housekeeping recording a choice nobody made. Writing
/// `Some(false)` on a fallback is that bug mirrored: housekeeping erasing a
/// choice somebody did make. Someone who picked `small-en` by hand and then
/// deleted it would have had their marker cleared and been healed upward, and
/// people delete a 466 MB model to free disk — so the answer to that must not
/// be fetching 661 MB.
pub fn marker_after(choice: Choice, current: Option<bool>) -> Option<bool> {
    match choice {
        Choice::ByHand => Some(true),
        Choice::Heal => Some(false),
        Choice::Automatic => current,
    }
}

/// Whether a `persist_choice` write should go ahead, asked *inside* the
/// settings turn.
///
/// A heal download is 661 MB and a Whisper load is seconds, and a tap on Use
/// can land in either window. Asking this before the switch only narrows the
/// gap; asking it here, in the closure the settings manager runs inside its
/// own turn, closes it — the read and the write cannot be split.
///
/// [`Choice::Automatic`] deliberately does not yield: it is only ever written
/// when the model the person picked has gone, and refusing it would leave
/// `model_path` pointing at a file that is not there.
pub fn heal_write_wanted(choice: Choice, chosen_by_hand: Option<bool>) -> bool {
    // Only a recorded `Some(true)` refuses. `None` is a file that predates
    // the marker: `self_heal_decision` has already decided whether that
    // counts as a choice, and if it let a heal through, this must not undo it.
    !(choice == Choice::Heal && chosen_by_hand == Some(true))
}

/// Why [`self_heal_decision`] is leaving dictation where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StayReason {
    /// The person picked this model. Nothing else matters.
    ChosenByHand,
    /// The settings file predates the marker and dictation is not on the
    /// bundled model, so Juno cannot tell a deliberate pick of a small model
    /// from one it landed on itself. Read as a choice and left alone.
    PredatesTheMarker,
    /// Dictation is already at or above this Mac's Recommended row.
    AtOrAboveRecommended,
    /// This architecture has no Recommended row to move to.
    NoRecommendedRow,
    /// Below Recommended, not on disk, and no route to fetch it. Waits for
    /// the network rather than failing a download nobody asked for.
    Offline,
}

/// What Juno should do about an active model that scores below Recommended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelfHeal {
    Stay(StayReason),
    /// Recommended is already on disk: switch to it.
    Activate(&'static str),
    /// Recommended is not on disk. Juno does **not** fetch it: a 661 MB
    /// download nobody asked for is not Juno's to start (Lacy, 2026-12-01: on
    /// a work Mac the host is sometimes blocked and an unprompted fetch alerts
    /// and retries forever). The row's own Download button is the ask, and it
    /// activates on landing, so the person's one press finishes the job.
    Offer(&'static str),
}

/// Whether to move dictation up to this Mac's Recommended row, and how.
///
/// LAC-6448 stopped a *new* install landing on tiny.en and deliberately left
/// the Macs already there alone, on the reasoning that silently changing
/// someone's model is the same sin as silently downgrading it. A month later
/// nothing had moved Lacy's Mac: the notice it shipped instead only appears
/// inside Settings > Models, and he had no reason to open it.
///
/// What makes the move safe now is `chosen_by_hand`, which did not exist
/// then. Juno only overrides a model it chose itself, so this never
/// contradicts a person — it finishes a job Juno started badly. Everything
/// else about it is quiet: no question, no toast, no dialog, and the switch
/// is handed to the controller, which installs it between recordings and
/// never mid-sentence (`VoiceController::update_engine`).
///
/// Pure on purpose: every input is read by the caller and every test below
/// exercises this function rather than an app.
pub fn self_heal_decision(
    arch: &str,
    active_id: &str,
    chosen_by_hand: Option<bool>,
    recommended_on_disk: bool,
    network_up: bool,
) -> SelfHeal {
    match chosen_by_hand {
        Some(true) => return SelfHeal::Stay(StayReason::ChosenByHand),
        // A file written before this change carries no record of who chose,
        // so a Mac the LAC-6448 trap dropped onto tiny.en and a Mac whose
        // owner picked a small model on purpose look the same. The bundled
        // model is the one Juno lands on with nobody choosing, so that is the
        // only ambiguous case it heals (LAC-9296 item 3). Anything else is
        // read as a choice.
        //
        // `parakeet_download_declined` deliberately does not appear here.
        // Gating on it would make the flag LAC-6448 set by accident
        // load-bearing again, and it reads false for a pre-LAC-6448 install
        // that nobody ever chose anything on.
        None if active_id != BUNDLED_ID => return SelfHeal::Stay(StayReason::PredatesTheMarker),
        _ => {}
    }
    if !below_recommended(arch, active_id) {
        return SelfHeal::Stay(StayReason::AtOrAboveRecommended);
    }
    let target = recommended_id(arch);
    if find_def(target).is_none() {
        return SelfHeal::Stay(StayReason::NoRecommendedRow);
    }
    if recommended_on_disk {
        return SelfHeal::Activate(target);
    }
    if !network_up {
        return SelfHeal::Stay(StayReason::Offline);
    }
    SelfHeal::Offer(target)
}

/// What a row calls itself: its tier's outcome name, or the model's own name
/// for the Advanced rows that have no tier. Never the hardware, never a
/// filename (the person has to be able to find the row this names).
fn row_name(arch: &str, id: &str) -> String {
    tier_for(arch, id)
        .map(|t| t.name.to_string())
        .or_else(|| find_def(id).map(|d| d.name.to_string()))
        .unwrap_or_else(|| id.to_string())
}

/// The log line for a switch Juno made itself, naming both rows the way the
/// list names them: `Moved from Fast to Balanced`.
pub fn move_line(arch: &str, from: &str, to: &str) -> String {
    format!(
        "Moved from {} to {}",
        row_name(arch, from),
        row_name(arch, to)
    )
}

/// Whether a finished download becomes the active model.
///
/// Rust decides, not the pane: which rows are worth one press is a product
/// decision, and the pane is display-only (`src-tauri/CLAUDE.md`). The
/// Recommended row activates, because pressing Download on the row Juno is
/// recommending already says what the person wants, and sending them to find
/// Use afterwards is the second press LAC-9296 was filed about. Every other
/// row waits for Use, so fetching a model to have it around does not move
/// dictation out from under anyone.
pub fn download_activates(arch: &str, model_id: &str, requested: bool) -> bool {
    requested || model_id == recommended_id(arch)
}

/// Seconds since the epoch, never panicking (see the root `CLAUDE.md`).
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_else(|_| std::time::Duration::from_secs(0))
        .as_secs()
}

/// Whether `def` can run on a Mac of this architecture. The one answer every
/// path that downloads, loads or records a model asks, so an Intel Mac never
/// fetches, loads or saves a model only Apple Silicon can run, even when the
/// files are already on disk (restored from an Apple Silicon backup).
pub fn runs_on(arch: &str, def: &ModelDef) -> bool {
    !def.arm64_only || is_arm64(arch)
}

/// What to say when something asks for a model this Mac's catalog does not
/// list. The row is absent from every pane, so nothing a person can tap
/// reaches this; it still never names the hardware, because naming a thing
/// the person cannot change only teaches them a word and a worry.
fn not_in_catalog_message(def: &ModelDef) -> String {
    format!("{} is not available on this Mac.", def.name)
}

// ---------------------------------------------------------------------------
// Serialized shapes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SttModelInfo {
    pub id: String,
    /// "whisper" | "parakeet"
    pub engine: String,
    pub name: String,
    pub size_mb: u32,
    pub downloaded: bool,
    /// Ships with the app; always present, never deletable.
    pub bundled: bool,
    /// The engine is running this model right now. Exactly one row is active.
    pub active: bool,
    /// "fast" | "balanced" | "accurate" for the three headline rows.
    pub tier: Option<String>,
    pub tier_name: Option<String>,
    pub recommended: bool,
    pub speed: u8,
    pub accuracy: u8,
    /// The name of the model that becomes active if this row is removed, for
    /// the active row only; `None` on every other row. The confirmation says
    /// it out loud, so removing the model you are dictating on cannot quietly
    /// drop you onto a worse one (LAC-6448).
    pub removal_activates: Option<String>,
    /// Juno keeps its own copy, so a network that blocks Hugging Face does not
    /// stop this row from downloading.
    pub mirrored: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub model_id: String,
    pub bytes_downloaded: u64,
    pub total_bytes: u64,
    pub percent: f32,
    /// The caller asked for the model to become active when it lands (the
    /// onboarding offer does; the Models pane waits for a tap on Use).
    pub activate_when_done: bool,
    /// The connection dropped and the download is waiting to try again. It
    /// resumes by itself; the UI says so in one plain line.
    #[serde(default)]
    pub waiting: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SttModelsStatus {
    pub arch: String,
    pub models: Vec<SttModelInfo>,
    pub active_id: String,
    /// The one download in flight, if any.
    pub download: Option<DownloadProgress>,
    /// Onboarding should offer the Balanced (recommended) download for this
    /// Mac: it is not on disk, and the person has not declined or chosen a
    /// model by hand. Parakeet on Apple Silicon, large-v3-turbo on Intel.
    pub offer_recommended: bool,
    /// One plain line to show above the list when dictation has been running
    /// below this Mac's Recommended row for more than a day, else `None`.
    /// Rust decides the wording and the threshold; the UI prints it verbatim.
    pub quality_notice: Option<String>,
    /// Whether model weights can be fetched from Hugging Face on this
    /// network. The pane prints a line for it and decides nothing.
    pub network: crate::model_host::HostStatus,
    /// The line that goes with `network`, or `None` when there is nothing to
    /// say. Rust owns the wording here too.
    pub network_note: Option<String>,
}

// ---------------------------------------------------------------------------
// Download state (managed by Tauri)
// ---------------------------------------------------------------------------

struct ActiveDownload {
    model_id: String,
    /// `Some` when this model becomes active the moment it lands, and how
    /// that is recorded: the setup offer and a press of Download are a
    /// choice, the self-heal is not.
    activate: Option<Choice>,
    cancel: Arc<AtomicBool>,
    last_progress: Option<DownloadProgress>,
}

#[derive(Default)]
pub struct SttDownloadState {
    active: Option<ActiveDownload>,
}

pub type SharedDownloadState = Arc<Mutex<SttDownloadState>>;

/// A press for the model already being fetched (usually by the self-heal)
/// joins that download: it lands as the person's choice and is not fetched
/// twice. Returns whether the request was absorbed.
fn join_active_download(
    active: &mut ActiveDownload,
    model_id: &str,
    requested: Option<Choice>,
) -> bool {
    if active.model_id != model_id || requested != Some(Choice::ByHand) {
        return false;
    }
    active.activate = requested;
    true
}

impl SttDownloadState {
    pub fn new() -> Self {
        Self::default()
    }
}

fn download_state(app: &AppHandle) -> Result<SharedDownloadState, String> {
    app.try_state::<SharedDownloadState>()
        .map(|s| s.inner().clone())
        .ok_or_else(|| "Download state not initialized".to_string())
}

fn active_download_id(state: &SharedDownloadState) -> Option<String> {
    state
        .lock()
        .ok()
        .and_then(|s| s.active.as_ref().map(|a| a.model_id.clone()))
}

// ---------------------------------------------------------------------------
// Paths and on-disk state
// ---------------------------------------------------------------------------

fn models_dir(app: &AppHandle) -> Result<PathBuf, String> {
    downloaded_models_dir(app).ok_or_else(|| "Failed to resolve app data dir".to_string())
}

/// Where a Parakeet catalog entry's files live (or will, once downloaded).
fn parakeet_dir(app: &AppHandle, def: &ModelDef) -> String {
    resolve_parakeet_model_dir(app, &parakeet_dir_setting(def))
}

/// The value `VoiceTranscriptionSettings::parakeet_model_dir` holds for a
/// Parakeet catalog entry: the config-style relative path, which the plugin
/// resolves by its last component.
fn parakeet_dir_setting(def: &ModelDef) -> String {
    format!("models/{}", def.filename)
}

/// The Parakeet manifest a catalog entry downloads and is checked against.
fn parakeet_variant(def: &ModelDef) -> ParakeetVariant {
    ParakeetVariant::for_leaf(def.filename).unwrap_or(ParakeetVariant::Ctc)
}

/// The Parakeet catalog entry whose directory `dir` is, if it is one of ours.
fn parakeet_id_for_dir(dir: &str) -> Option<&'static str> {
    let leaf = Path::new(dir).file_name()?.to_str()?;
    CATALOG
        .iter()
        .find(|m| m.engine == Engine::Parakeet && m.filename == leaf)
        .map(|m| m.id)
}

/// Absolute path of a Whisper model if it is on disk (bundled or downloaded).
fn whisper_path_on_disk(app: &AppHandle, def: &ModelDef) -> Option<PathBuf> {
    if def.bundled {
        let resolved = resolve_model_path(app, &format!("models/{}", def.filename));
        let path = PathBuf::from(resolved);
        if path.is_file() {
            return Some(path);
        }
    }
    let path = models_dir(app).ok()?.join(def.filename);
    path.is_file().then_some(path)
}

fn is_downloaded(app: &AppHandle, def: &ModelDef) -> bool {
    match def.engine {
        Engine::Whisper => whisper_path_on_disk(app, def).is_some(),
        Engine::Parakeet => parakeet_variant(def)
            .missing_files(Path::new(&parakeet_dir(app, def)))
            .is_empty(),
    }
}

/// Every catalog id this Mac has on disk, in catalog order. The input to
/// [`best_available_id`], kept separate so that choice stays pure.
fn downloaded_ids(app: &AppHandle, arch: &str) -> Vec<&'static str> {
    catalog_for_arch(arch)
        .into_iter()
        .filter(|def| is_downloaded(app, def))
        .map(|def| def.id)
        .collect()
}

fn whisper_id_for_path(path: &str) -> Option<&'static str> {
    let filename = Path::new(path).file_name()?.to_str()?;
    CATALOG
        .iter()
        .find(|m| m.engine == Engine::Whisper && m.filename == filename)
        .map(|m| m.id)
}

/// The model the engine is really running. Asks the engine first; before it
/// has finished booting, falls back to what settings ask for, provided that
/// model is on disk (otherwise the plugin will have fallen back to tiny.en).
fn active_model_id(app: &AppHandle, settings: &VoiceTranscriptionSettings) -> String {
    match EngineManager::current_provider_name() {
        "parakeet" => {
            // Both Parakeet models answer to the same engine name; the
            // directory it loaded says which one is running.
            return EngineManager::current_model_dir()
                .as_deref()
                .and_then(parakeet_id_for_dir)
                .or_else(|| parakeet_id_for_dir(&settings.parakeet_model_dir))
                .unwrap_or(PARAKEET_CTC_ID)
                .to_string();
        }
        "whisper" => {
            if let Some(id) = SharedWhisperManager::current_model_path()
                .as_deref()
                .and_then(whisper_id_for_path)
            {
                return id.to_string();
            }
        }
        _ => {}
    }

    // The model files can be present on a Mac that cannot run them (an Intel
    // Mac restored from an Apple Silicon backup). Reporting Parakeet active
    // there would name a row the catalog does not even list.
    if PARAKEET_SUPPORTED && settings.stt_provider.eq_ignore_ascii_case("parakeet") {
        if let Some(def) = saved_parakeet_def(settings) {
            if is_downloaded(app, def) {
                return def.id.to_string();
            }
        }
    }
    if let Some(id) = whisper_id_for_path(&settings.model_path) {
        if find_def(id).is_some_and(|d| is_downloaded(app, d)) {
            return id.to_string();
        }
    }
    BUNDLED_ID.to_string()
}

/// The Parakeet catalog entry the saved settings name. A saved directory the
/// catalog does not know reads as CTC, the only Parakeet older installs had.
fn saved_parakeet_def(settings: &VoiceTranscriptionSettings) -> Option<&'static ModelDef> {
    find_def(parakeet_id_for_dir(&settings.parakeet_model_dir).unwrap_or(PARAKEET_CTC_ID))
}

async fn load_voice_settings(app: &AppHandle) -> Result<VoiceTranscriptionSettings, String> {
    let settings_manager = SettingsManager::new(app.clone())
        .map_err(|e| format!("Failed to create settings manager: {}", e))?;
    settings_manager
        .get_voice_transcription_settings()
        .await
        .map_err(|e| format!("Failed to get voice settings: {}", e))
}

async fn save_voice_settings(
    app: &AppHandle,
    settings: &VoiceTranscriptionSettings,
) -> Result<(), String> {
    let settings_manager = SettingsManager::new(app.clone())
        .map_err(|e| format!("Failed to create settings manager: {}", e))?;
    settings_manager
        .set_voice_transcription_settings(settings)
        .await
        .map_err(|e| format!("Failed to save voice settings: {}", e))
}

/// Build the whole status in one pass; the UI never polls per model.
pub async fn stt_models_status(app: &AppHandle) -> Result<SttModelsStatus, String> {
    let settings = load_voice_settings(app).await?;
    let arch = current_arch();
    let active_id = active_model_id(app, &settings);

    let download = download_state(app).ok().and_then(|state| {
        state.lock().ok().and_then(|s| {
            s.active.as_ref().map(|a| {
                a.last_progress.clone().unwrap_or(DownloadProgress {
                    model_id: a.model_id.clone(),
                    bytes_downloaded: 0,
                    total_bytes: expected_total_bytes(&a.model_id),
                    percent: 0.0,
                    activate_when_done: a.activate.is_some(),
                    waiting: false,
                })
            })
        })
    });

    let on_disk = downloaded_ids(app, &arch);
    let models = catalog_for_arch(&arch)
        .into_iter()
        .map(|def| {
            let tier = tier_for(&arch, def.id);
            let removal_activates = (def.id == active_id && !def.bundled)
                .then(|| fallback_after_removing(&arch, def.id, &on_disk))
                .flatten()
                .and_then(find_def)
                .map(|next| {
                    tier_for(&arch, next.id)
                        .map(|t| t.name)
                        .unwrap_or(next.name)
                        .to_string()
                });
            SttModelInfo {
                id: def.id.to_string(),
                engine: def.engine.as_str().to_string(),
                name: def.name.to_string(),
                size_mb: def.size_mb,
                downloaded: on_disk.contains(&def.id),
                bundled: def.bundled,
                active: def.id == active_id,
                tier: tier.map(|t| t.key.to_string()),
                tier_name: tier.map(|t| t.name.to_string()),
                recommended: tier.is_some_and(|t| t.recommended),
                speed: def.speed,
                accuracy: def.accuracy,
                removal_activates,
                mirrored: crate::model_mirror::dictation_model(def.id).is_some(),
            }
        })
        .collect::<Vec<_>>();

    // Offer whatever this Mac's Balanced row is, not Parakeet specifically.
    // The gate used to be `is_arm64`, from when Intel had no build at all; an
    // Intel Mac that is offered nothing dictates on the bundled tiny.en
    // forever. `recommended_id` is Parakeet on Apple Silicon (unchanged) and
    // large-v3-turbo on Intel, which the offer UI already renders.
    let recommended_on_disk =
        find_def(recommended_id(&arch)).is_some_and(|d| is_downloaded(app, d));
    let offer_recommended = should_offer_recommended(
        &arch,
        settings.parakeet_download_declined,
        &settings.stt_provider,
        recommended_on_disk,
    );

    let quality_notice = run_quality_clock(app, &arch, &active_id, &settings).await;

    // Opening Models is someone asking what they can get, so this is a fair
    // moment to settle the question if it has never been asked. The answer is
    // read, never waited for: this call is what draws the pane, and a pane
    // that spends six seconds blank on a blocked network is the symptom this
    // ticket is about wearing a different hat. The probe arrives as
    // `model-host-changed` and the pane redraws then. `ensure` probes only
    // when nothing is known, so leaving Models open costs one probe and not
    // one per redraw.
    let network = crate::model_host::status();
    if network == crate::model_host::HostStatus::Unknown
        && on_disk.len() != catalog_for_arch(&arch).len()
    {
        // Something here is still downloadable, so the question is live.
        crate::model_host::ensure_in_background();
    }

    let network_note = network_note_for(network, &models);

    Ok(SttModelsStatus {
        arch,
        models,
        active_id,
        download,
        offer_recommended,
        quality_notice,
        network,
        network_note,
    })
}

/// Keep `below_recommended_since` true to what is really running, and return
/// the line Settings should show.
///
/// This writes from inside a read command on purpose: the status call is the
/// one thing that runs at startup, on every Settings open and after every
/// switch, and the clock has to start somewhere. It writes **only** on a
/// transition, so a Settings pane left open does not rewrite the store, and
/// it writes through `update_voice_transcription_settings` so it cannot
/// clobber a concurrent change to another field. A failure to write is logged
/// and nothing else: a missing notice is not worth an error in front of
/// someone.
async fn run_quality_clock(
    app: &AppHandle,
    arch: &str,
    active_id: &str,
    settings: &VoiceTranscriptionSettings,
) -> Option<String> {
    let now = unix_now();
    let since = match (
        below_recommended(arch, active_id),
        settings.below_recommended_since,
    ) {
        (true, Some(since)) => Some(since),
        (true, None) => {
            write_below_recommended_since(app, Some(now)).await;
            Some(now)
        }
        (false, Some(_)) => {
            write_below_recommended_since(app, None).await;
            None
        }
        (false, None) => None,
    };
    quality_notice_line(arch, active_id, since, now)
}

async fn write_below_recommended_since(app: &AppHandle, value: Option<u64>) {
    let manager = match SettingsManager::new(app.clone()) {
        Ok(m) => m,
        Err(e) => {
            warn!(
                "[SttModels] Could not open settings for the model clock: {}",
                e
            );
            return;
        }
    };
    if let Err(e) = manager
        .update_voice_transcription_settings(|s| s.below_recommended_since = value)
        .await
    {
        warn!("[SttModels] Could not record the model clock: {}", e);
    }
}

/// The line above the Models list for the current network state.
///
/// While the network is blocked, any row still missing is either one whose
/// Download works (mirrored) or one that cannot be fetched here at all. The
/// blanket "Not available on this network." is wrong about the first kind and
/// reads as a verdict on whatever the person just installed, so it appears
/// only when nothing is missing to be scoped to. Keying this on `mirrored`
/// alone made the soft line vanish the moment the last mirrored row landed,
/// leaving "Balanced is now active. Not available on this network." (LAC-10422).
fn network_note_for(
    network: crate::model_host::HostStatus,
    models: &[SttModelInfo],
) -> Option<String> {
    if network == crate::model_host::HostStatus::Blocked {
        // Nothing left to fetch means no verdict to give (LAC-10534).
        return models
            .iter()
            .any(|m| !m.downloaded)
            .then(|| SOME_NOT_ON_THIS_NETWORK.to_string());
    }
    network.note().map(str::to_string)
}

#[tauri::command]
pub async fn get_stt_models_status(app: AppHandle) -> Result<SttModelsStatus, String> {
    stt_models_status(&app).await
}

// ---------------------------------------------------------------------------
// Download
// ---------------------------------------------------------------------------

/// The line above the list when some rows download here and some do not.
const SOME_NOT_ON_THIS_NETWORK: &str = "Some models aren't available on this network.";

struct FetchFile {
    url: String,
    name: String,
    /// Exact size when the manifest knows it; the server's Content-Length
    /// otherwise.
    expected_bytes: Option<u64>,
    /// Smallest honest size, when only an approximate one is known.
    min_bytes: Option<u64>,
    /// Checked once the file is complete. Set for mirrored files.
    sha256: Option<&'static str>,
}

/// The smallest a model file could honestly be, for the files the catalog
/// sizes only approximately. Half the advertised size: far enough below any
/// real variation to never fire on a genuine download, far enough above an
/// interception page (a few kilobytes) to always fire on one.
fn min_bytes_for(def: &ModelDef) -> Option<u64> {
    (def.size_mb > 0).then(|| u64::from(def.size_mb) * 1024 * 1024 / 2)
}

fn fetch_plan(def: &ModelDef) -> Vec<FetchFile> {
    match def.engine {
        Engine::Whisper => vec![FetchFile {
            url: format!("{}/{}", WHISPER_BASE_URL, def.filename),
            name: def.filename.to_string(),
            expected_bytes: None,
            min_bytes: min_bytes_for(def),
            sha256: None,
        }],
        Engine::Parakeet => {
            let variant = parakeet_variant(def);
            variant
                .files()
                .iter()
                .map(|f| FetchFile {
                    url: variant.file_url(f),
                    name: f.name.to_string(),
                    // Pinned exactly by the manifest, so a floor adds nothing.
                    expected_bytes: Some(f.bytes),
                    min_bytes: None,
                    sha256: None,
                })
                .collect()
        }
    }
}

fn mirror_plan(files: &[crate::model_mirror::MirrorFile]) -> Vec<FetchFile> {
    files
        .iter()
        .map(|f| FetchFile {
            url: f.url(),
            name: f.path.to_string(),
            expected_bytes: Some(f.bytes),
            min_bytes: None,
            sha256: Some(f.sha256),
        })
        .collect()
}

fn expected_total_bytes(model_id: &str) -> u64 {
    match find_def(model_id) {
        Some(def) if def.engine == Engine::Parakeet => parakeet_variant(def).total_bytes(),
        Some(def) => u64::from(def.size_mb) * 1024 * 1024,
        None => 0,
    }
}

/// Clears the in-flight slot when the download task ends, however it ends
/// (a panic included), so the pane can never be left showing a download that
/// no longer exists. It only clears its own download: a new one started after
/// the explicit clear is left alone.
struct ClearActiveOnDrop {
    state: SharedDownloadState,
    cancel: Arc<AtomicBool>,
}

impl Drop for ClearActiveOnDrop {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.lock() {
            if guard
                .active
                .as_ref()
                .is_some_and(|a| Arc::ptr_eq(&a.cancel, &self.cancel))
            {
                guard.active = None;
            }
        }
    }
}

/// Start a download in the background. Returns as soon as it is queued; progress
/// and completion arrive as events. With `activate` set the engine switches to
/// the model as soon as it lands (the setup offer, the Recommended row, the
/// self-heal), recording the switch as that kind of [`Choice`]; `None` leaves
/// it to a tap on Use.
pub fn start_download(
    app: &AppHandle,
    model_id: &str,
    activate: Option<Choice>,
) -> Result<(), String> {
    let activate_when_done = activate.is_some();
    let def = find_def(model_id).ok_or_else(|| format!("Unknown dictation model: {}", model_id))?;
    if !runs_on(&current_arch(), def) {
        return Err(not_in_catalog_message(def));
    }
    if is_downloaded(app, def) {
        // Nothing to fetch. An activating caller still gets its switch: a
        // press of Download on a row that had quietly finished downloading
        // otherwise does nothing at all, which is the one-press bug again.
        if let Some(choice) = activate {
            let app = app.clone();
            let model_id = model_id.to_string();
            tauri::async_runtime::spawn(async move {
                let activated = activate_after_download(&app, &model_id, choice).await;
                let _ = app.emit(
                    events::DOWNLOAD_COMPLETE,
                    serde_json::json!({ "model_id": model_id, "activated": activated }),
                );
            });
            return Ok(());
        }
        let _ = app.emit(
            events::DOWNLOAD_COMPLETE,
            serde_json::json!({ "model_id": model_id, "activated": false }),
        );
        return Ok(());
    }

    let state = download_state(app)?;
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut guard = state
            .lock()
            .map_err(|e| format!("Download state lock poisoned: {}", e))?;
        if let Some(active) = &mut guard.active {
            if join_active_download(active, model_id, activate) {
                return Ok(());
            }
            return Err(format!(
                "{} is still downloading. Wait for it or cancel it first.",
                find_def(&active.model_id)
                    .map(|d| d.name)
                    .unwrap_or("Another model")
            ));
        }
        guard.active = Some(ActiveDownload {
            model_id: model_id.to_string(),
            activate,
            cancel: cancel.clone(),
            last_progress: None,
        });
    }

    let app = app.clone();
    let model_id = model_id.to_string();
    tauri::async_runtime::spawn(async move {
        let _clear = ClearActiveOnDrop {
            state: state.clone(),
            cancel: cancel.clone(),
        };
        info!(
            "[SttModels] Downloading {} ({}, {} MB){}",
            model_id,
            def.name,
            def.size_mb,
            if activate_when_done {
                " [activate when done]"
            } else {
                ""
            }
        );
        let outcome =
            match download_from_any_host(&app, def, &state, &cancel, activate_when_done).await {
                Ok(()) => Ok(()),
                Err(_) if cancel.load(Ordering::SeqCst) => {
                    info!("[SttModels] Download of {} cancelled", model_id);
                    Err(FetchError::Cancelled)
                }
                Err(e) => {
                    error!(
                        "[SttModels] Download of {} failed: {}",
                        model_id,
                        e.detail()
                    );
                    Err(e)
                }
            };

        // Read back, not the value this task started with: a press may have
        // joined the download while it ran (`join_active_download`). Taken
        // under the same lock, so a later press finds no active download and
        // takes the already-downloaded path instead.
        let activate = match state.lock() {
            Ok(mut guard) => guard.active.take().and_then(|a| a.activate),
            Err(_) => activate,
        };

        match outcome {
            Ok(()) => {
                let activated = match activate {
                    Some(choice) => activate_after_download(&app, &model_id, choice).await,
                    None => false,
                };
                let _ = app.emit(
                    events::DOWNLOAD_COMPLETE,
                    serde_json::json!({ "model_id": model_id, "activated": activated }),
                );
            }
            Err(e) => {
                // `error` is the one plain line the pane prints; the detail
                // went to the log above.
                let _ = app.emit(
                    events::DOWNLOAD_ERROR,
                    serde_json::json!({
                        "model_id": model_id,
                        "error": e.human_message(),
                        "cancelled": e == FetchError::Cancelled,
                    }),
                );
            }
        }
    });

    Ok(())
}

/// Where a download remembers each file's server validator between attempts,
/// next to (not inside) the staging directory, so a Parakeet staging dir that
/// is renamed into place carries only model files.
fn validator_dir(models_dir: &Path, def: &ModelDef) -> PathBuf {
    models_dir
        .join(PARTIAL_DIR)
        .join(format!("{}.validators", def.id))
}

async fn remove_staging(staging: &Path, validators: &Path) {
    let _ = tokio::fs::remove_dir_all(staging).await;
    let _ = tokio::fs::remove_dir_all(validators).await;
}

/// Download a model from Hugging Face, or from Juno's own copy when this
/// network blocks Hugging Face and the model has one.
async fn download_from_any_host(
    app: &AppHandle,
    def: &ModelDef,
    state: &SharedDownloadState,
    cancel: &AtomicBool,
    activate_when_done: bool,
) -> Result<(), FetchError> {
    use crate::model_host::{self, HostStatus};

    let mirror = crate::model_mirror::dictation_model(def.id);
    // Pressing Download is the person asking, so a stale "no" is never allowed
    // to stand: it is re-checked before it refuses anything, and a network
    // that has since been fixed works from this button alone. A known-good
    // network is not probed at all, because the download about to start is
    // the better probe. One nobody has asked about is probed only when there
    // is a second host to choose: finding out from the download can take
    // fifteen minutes of retries.
    let known = model_host::status();
    let host = match known {
        HostStatus::Unknown if mirror.is_some() => model_host::settle().await,
        known if known.may_fetch() => known,
        _ => model_host::recheck().await,
    };
    let outcome = if host.may_fetch() {
        let files = fetch_plan(def);
        let outcome = run_download(app, def, state, cancel, activate_when_done, files).await;
        // The download is the most faithful probe there is, so what it ran
        // into settles the question for every other model fetch, Kokoro's
        // voice included.
        if matches!(
            outcome,
            Err(FetchError::Network(_) | FetchError::HostUnavailable)
        ) && !cancel.load(Ordering::SeqCst)
        {
            model_host::recheck_in_background();
        }
        outcome
    } else {
        info!(
            "[SttModels] Not downloading {} from Hugging Face: {:?}",
            def.id, host
        );
        // Which refusal this is matters to the person reading it: a machine
        // with no route is not a machine behind a proxy. See
        // `FetchError::for_host`.
        Err(FetchError::for_host(host))
    };

    let Some(files) = mirror else {
        return outcome;
    };
    if !mirror_may_help(&outcome, cancel.load(Ordering::SeqCst))
        || !crate::model_mirror::answers().await
    {
        return outcome;
    }
    info!("[SttModels] Downloading {} from Juno's own copy", def.id);
    // Start clean: whatever the Hugging Face attempt left half-finished came
    // from a different host, and its saved validators mean nothing to this
    // one. Resuming across hosts is not worth being right about.
    if let Ok(models_dir) = models_dir(app) {
        let staging = models_dir.join(PARTIAL_DIR).join(def.id);
        remove_staging(&staging, &validator_dir(&models_dir, def)).await;
    }
    let files = mirror_plan(files);
    run_download(app, def, state, cancel, activate_when_done, files).await
}

/// Whether Juno's own copy is worth trying after this Hugging Face outcome.
/// Only for a network that blocks Hugging Face: any other failure would fail
/// the same way from the copy, and a cancel means stop.
fn mirror_may_help(outcome: &Result<(), FetchError>, cancelled: bool) -> bool {
    !cancelled && *outcome == Err(FetchError::HostUnavailable)
}

async fn run_download(
    app: &AppHandle,
    def: &ModelDef,
    state: &SharedDownloadState,
    cancel: &AtomicBool,
    activate_when_done: bool,
    files: Vec<FetchFile>,
) -> Result<(), FetchError> {
    let models_dir = models_dir(app).map_err(FetchError::Permanent)?;
    if models_dir
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(FetchError::Permanent(
            "Invalid models directory: path traversal not allowed".to_string(),
        ));
    }
    // The staging dir is kept between attempts: whatever a lost connection
    // left there is resumed, not thrown away.
    let staging = models_dir.join(PARTIAL_DIR).join(def.id);
    let validators = validator_dir(&models_dir, def);
    tokio::fs::create_dir_all(&staging)
        .await
        .map_err(|e| FetchError::Permanent(format!("create download directory: {}", e)))?;

    let plan = DownloadPlan {
        model_id: def.id,
        files,
        staging: &staging,
        validators: &validators,
    };
    if let Err(e) = fetch_all(app, plan, state, cancel, activate_when_done).await {
        if !e.keeps_partial() {
            remove_staging(&staging, &validators).await;
        }
        return Err(e);
    }
    let _ = tokio::fs::remove_dir_all(&validators).await;

    // Every file is complete and the right size: move into place in one step.
    match def.engine {
        Engine::Whisper => {
            let dest = models_dir.join(def.filename);
            tokio::fs::rename(staging.join(def.filename), &dest)
                .await
                .map_err(|e| FetchError::Permanent(format!("move into place: {}", e)))?;
            let _ = tokio::fs::remove_dir_all(&staging).await;
        }
        Engine::Parakeet => {
            let dest = PathBuf::from(parakeet_dir(app, def));
            if dest.exists() {
                tokio::fs::remove_dir_all(&dest).await.map_err(|e| {
                    FetchError::Permanent(format!("replace old Parakeet files: {}", e))
                })?;
            }
            if let Some(parent) = dest.parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            tokio::fs::rename(&staging, &dest)
                .await
                .map_err(|e| FetchError::Permanent(format!("move into place: {}", e)))?;
        }
    }
    info!("[SttModels] {} is on disk", def.id);
    Ok(())
}

/// One progress stream per download, however many files it has.
struct Reporter<'a> {
    app: &'a AppHandle,
    state: &'a SharedDownloadState,
    model_id: &'static str,
    activate_when_done: bool,
    /// Sum of the manifest sizes (Parakeet), plus what servers announced for
    /// files the manifest does not size (Whisper).
    total_bytes: u64,
    /// Bytes of the files already finished.
    done_bytes: u64,
    last_percent: f32,
    last_report: std::time::Instant,
    waiting: bool,
}

impl Reporter<'_> {
    fn emit(&mut self, current_file_bytes: u64, waiting: bool, force: bool) {
        let bytes_downloaded = self.done_bytes + current_file_bytes;
        let percent = if self.total_bytes > 0 {
            (bytes_downloaded as f32 / self.total_bytes as f32) * 100.0
        } else {
            0.0
        };
        let due = waiting != self.waiting
            || percent - self.last_percent >= 1.0
            || self.last_report.elapsed() >= std::time::Duration::from_millis(500);
        if !(force || due) {
            return;
        }
        let progress = DownloadProgress {
            model_id: self.model_id.to_string(),
            bytes_downloaded,
            total_bytes: self.total_bytes,
            percent,
            activate_when_done: self.activate_when_done,
            waiting,
        };
        if let Ok(mut guard) = self.state.lock() {
            if let Some(active) = guard.active.as_mut() {
                active.last_progress = Some(progress.clone());
            }
        }
        let _ = self.app.emit(events::DOWNLOAD_PROGRESS, progress);
        self.last_percent = percent;
        self.last_report = std::time::Instant::now();
        self.waiting = waiting;
    }
}

/// What one download fetches, and where it is put while it arrives.
struct DownloadPlan<'a> {
    model_id: &'static str,
    files: Vec<FetchFile>,
    staging: &'a Path,
    validators: &'a Path,
}

async fn fetch_all(
    app: &AppHandle,
    plan: DownloadPlan<'_>,
    state: &SharedDownloadState,
    cancel: &AtomicBool,
    activate_when_done: bool,
) -> Result<(), FetchError> {
    let DownloadPlan {
        model_id,
        files,
        staging,
        validators,
    } = plan;
    // No overall timeout: a 3 GB model on slow Wi-Fi is legitimately long.
    // A stalled body is caught per chunk by the policy's idle timeout.
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| FetchError::Permanent(format!("HTTP client: {}", e)))?;
    let policy = RetryPolicy::MODELS;

    let mut reporter = Reporter {
        app,
        state,
        model_id,
        activate_when_done,
        total_bytes: files.iter().filter_map(|f| f.expected_bytes).sum(),
        done_bytes: 0,
        last_percent: -1.0,
        last_report: std::time::Instant::now(),
        waiting: false,
    };
    reporter.emit(0, false, true);

    for file in &files {
        if cancel.load(Ordering::SeqCst) {
            return Err(FetchError::Cancelled);
        }
        let path = staging.join(&file.name);
        let validator_path = validators.join(&file.name);
        let target = FetchTarget {
            url: &file.url,
            path: &path,
            expected_bytes: file.expected_bytes,
            min_bytes: file.min_bytes,
            validator_path: &validator_path,
        };
        let unsized_file = file.expected_bytes.is_none();
        let base_total = reporter.total_bytes;
        let mut current: u64 = 0;
        let mut on_event = |event: FetchEvent| match event {
            FetchEvent::Progress {
                file_bytes,
                file_total,
            } => {
                if unsized_file {
                    reporter.total_bytes = base_total + file_total.unwrap_or(0);
                }
                current = file_bytes;
                reporter.emit(file_bytes, false, false);
            }
            FetchEvent::Waiting => reporter.emit(current, true, true),
        };
        let size = fetch_resumable(&client, &target, &policy, cancel, &mut on_event).await?;
        if let Some(sha256) = file.sha256 {
            crate::model_mirror::verify(&path, sha256).await?;
        }
        if unsized_file {
            reporter.total_bytes = base_total + size;
        }
        reporter.done_bytes += size;
    }

    let done = reporter.done_bytes;
    reporter.done_bytes = 0;
    reporter.emit(done, false, true);
    Ok(())
}

/// Download a model. `activate` asks for it to become the active model as
/// soon as it lands (the setup offer); the Models pane asks for nothing and
/// Juno decides, which on the Recommended row means one press and no trip to
/// the Use button (see [`download_activates`]).
#[tauri::command]
pub async fn download_stt_model(
    model_id: String,
    activate: Option<bool>,
    app: AppHandle,
) -> Result<(), String> {
    let activate = download_activates(&current_arch(), &model_id, activate.unwrap_or(false))
        .then_some(Choice::ByHand);
    start_download(&app, &model_id, activate)
}

/// The person said "Not now" to the Parakeet offer. Remembered so onboarding
/// never asks again; the Models pane still offers Download.
#[tauri::command]
pub async fn decline_stt_model_offer(app: AppHandle) -> Result<(), String> {
    let mut settings = load_voice_settings(&app).await?;
    settings.parakeet_download_declined = true;
    save_voice_settings(&app, &settings).await
}

#[tauri::command]
pub async fn cancel_stt_model_download(app: AppHandle) -> Result<(), String> {
    let state = download_state(&app)?;
    let guard = state
        .lock()
        .map_err(|e| format!("Download state lock poisoned: {}", e))?;
    match &guard.active {
        Some(active) => {
            active.cancel.store(true, Ordering::SeqCst);
            Ok(())
        }
        None => Ok(()),
    }
}

// ---------------------------------------------------------------------------
// Activation
// ---------------------------------------------------------------------------

fn apply_engine_to_controllers(app: &AppHandle, engine: Arc<dyn TranscriptionEngine>) {
    // A busy or recording controller takes it at its next start, never by
    // ending the recording in progress.
    if let Some(vc_state) = app.try_state::<Arc<Mutex<VoiceController>>>() {
        tauri_plugin_voice_transcription::controller::offer_engine(&vc_state, engine.clone());
    }
    if let Some(al_state) = app.try_state::<Arc<Mutex<AlwaysListeningController>>>() {
        match al_state.try_lock() {
            Ok(mut al) => {
                if let Err(e) = al.update_engine(engine) {
                    warn!(
                        "[SttModels] AlwaysListeningController engine swap failed: {}",
                        e
                    );
                }
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                warn!("[SttModels] AlwaysListeningController busy; new engine applies on next session");
            }
            Err(std::sync::TryLockError::Poisoned(e)) => {
                error!(
                    "[SttModels] AlwaysListeningController mutex poisoned: {}",
                    e
                );
            }
        }
    }
}

/// Load `model_id` into the engine (blocking work runs off the async runtime)
/// and hand it to the controllers. Errors name the model and the reason.
async fn switch_engine_to(app: &AppHandle, model_id: &str) -> Result<(), String> {
    let def = find_def(model_id).ok_or_else(|| format!("Unknown dictation model: {}", model_id))?;
    if !runs_on(&current_arch(), def) {
        return Err(not_in_catalog_message(def));
    }
    let engine = match def.engine {
        Engine::Whisper => {
            let path = whisper_path_on_disk(app, def)
                .ok_or_else(|| format!("{} is not downloaded yet.", def.name))?;
            let path_str = path.to_string_lossy().to_string();
            tokio::task::spawn_blocking(move || EngineManager::reload_whisper(&path_str))
                .await
                .map_err(|e| format!("Model load task failed: {}", e))?
                .map_err(|e| format!("{} could not be loaded: {}", def.name, e))?
        }
        Engine::Parakeet => {
            let dir = parakeet_dir(app, def);
            let whisper_path =
                resolve_model_path(app, &VoiceTranscriptionConfig::default().model_path);
            tokio::task::spawn_blocking(move || {
                EngineManager::switch(SttProvider::Parakeet, &whisper_path, Some(&dir))
            })
            .await
            .map_err(|e| format!("Model load task failed: {}", e))?
            .map_err(|e| format!("{} could not be loaded: {}", def.name, e))?
        }
    };
    apply_engine_to_controllers(app, engine);
    // The swap stops the wake-phrase engine and nothing restarted it, so it
    // stayed off behind a flag that still said "listening". Re-apply the
    // triggers: it comes back on the new engine if it is wanted, and the flag
    // is put right if it is not.
    crate::commands::triggers::reapply_voice_triggers(app).await;
    Ok(())
}

/// Record which model dictation is on, and whether the person said so.
///
/// Read-modify-write inside the settings manager's turn, not
/// `load` then `save`: the self-heal, the quality clock and a tap on Use can
/// all land at once, and two callers that each read the old copy lose one of
/// the two writes (`src-tauri/CLAUDE.md`, "Shared Settings").
///
/// Returns whether it wrote. `false` is not a failure: it means this was a
/// [`Choice::Heal`] and a hand pick got there first, so the write was
/// refused by [`heal_write_wanted`] inside the turn. The caller has usually
/// already loaded its model by then and has an engine to put back.
async fn persist_choice(app: &AppHandle, def: &ModelDef, choice: Choice) -> Result<bool, String> {
    let manager = SettingsManager::new(app.clone())
        .map_err(|e| format!("Failed to create settings manager: {}", e))?;
    let engine = def.engine;
    let filename = def.filename;
    let parakeet_dir = parakeet_dir_setting(def);
    let wrote = Arc::new(AtomicBool::new(false));
    let wrote_inner = wrote.clone();
    manager
        .update_voice_transcription_settings(move |settings| {
            if !heal_write_wanted(choice, settings.stt_model_chosen_by_hand) {
                return;
            }
            wrote_inner.store(true, Ordering::SeqCst);
            match engine {
                Engine::Whisper => {
                    settings.stt_provider = "whisper".to_string();
                    settings.model_path = format!("models/{}", filename);
                }
                Engine::Parakeet => {
                    settings.stt_provider = "parakeet".to_string();
                    settings.parakeet_model_dir = parakeet_dir;
                }
            }
            // Only a write that *is* a choice records one. `Automatic`
            // deliberately leaves the marker exactly as it was.
            //
            // LAC-6448's bug was housekeeping recording a choice nobody
            // made. Writing `Some(false)` on a fallback is the same bug
            // mirrored: housekeeping erasing a choice somebody did make.
            // Someone who picked small.en by hand and then deleted it would
            // have had their marker cleared and been healed upward — and
            // people delete a 466 MB model to free disk, so the answer to
            // that must not be fetching 661 MB.
            settings.stt_model_chosen_by_hand =
                marker_after(choice, settings.stt_model_chosen_by_hand);
            if choice == Choice::ByHand {
                settings.parakeet_download_declined = true;
            }
        })
        .await
        .map_err(|e| format!("Failed to save voice settings: {}", e))?;
    Ok(wrote.load(Ordering::SeqCst))
}

/// Put the live engine back on whatever the settings now name.
///
/// Called when a heal's write was refused: the person tapped Use while the
/// heal's model was loading, so their choice is already saved but the engine
/// the heal loaded is the one running. One more load, only in that race,
/// and the engine and the saved choice agree again.
async fn restore_saved_engine(app: &AppHandle, instead_of: &str) {
    let Ok(settings) = load_voice_settings(app).await else {
        return;
    };
    let saved = active_model_id(app, &settings);
    if saved == instead_of {
        return;
    }
    info!(
        "[SttModels] A pick landed while {} was loading; putting {} back",
        instead_of, saved
    );
    if let Err(e) = switch_engine_to(app, &saved).await {
        warn!("[SttModels] Could not put {} back: {}", saved, e);
    }
}

/// Make `model_id` the active dictation model: load it, hand it to the
/// controllers, persist the choice. Choosing a model by hand also settles the
/// Parakeet offer, so onboarding never asks again, and marks the choice as
/// the person's, so the self-heal leaves it alone for good.
#[tauri::command]
pub async fn use_stt_model(model_id: String, app: AppHandle) -> Result<(), String> {
    let def =
        find_def(&model_id).ok_or_else(|| format!("Unknown dictation model: {}", model_id))?;
    if !is_downloaded(&app, def) {
        return Err(format!("{} is not downloaded yet.", def.name));
    }
    switch_engine_to(&app, &model_id).await?;
    persist_choice(&app, def, Choice::ByHand).await?;
    let _ = app.emit(
        events::CHANGED,
        serde_json::json!({ "model_id": model_id, "automatic": false }),
    );
    info!("[SttModels] Active model is now {}", model_id);
    Ok(())
}

/// A download the caller asked to activate has landed: switch to it, persist
/// the choice. Returns whether the switch happened; a failure leaves the row
/// at Use with the reason in the log, never a dialog.
///
/// `automatic` on the event stays true for every caller here: it means "not a
/// tap on Use", which is what the pane needs in order to say which row is now
/// active. Whether it counts as the *person's* choice is a different question
/// and the one `choice` answers.
///
/// **An automatic switch asks again here, not only where it was decided.** A
/// heal download is 661 MB and runs for minutes, and in that window the person
/// can tap Use. Switching anyway would overwrite the one thing this feature
/// promises never to overwrite, so the same [`self_heal_decision`] that
/// started the download has to still want the switch now that it has landed.
/// A `ByHand` activation never re-asks: the person is waiting for it.
async fn activate_after_download(app: &AppHandle, model_id: &str, choice: Choice) -> bool {
    let def = match find_def(model_id) {
        Some(d) => d,
        None => return false,
    };
    let arch = current_arch();
    let settings = load_voice_settings(app).await.ok();
    let before = settings
        .as_ref()
        .map(|settings| active_model_id(app, settings));

    if choice == Choice::Heal {
        // Unreadable settings are "unknown", not "no marker": the second
        // reads as Juno's own choice and would move a model someone picked.
        let Some(settings) = settings.as_ref() else {
            warn!(
                "[SttModels] {} has landed; voice settings are unreadable, so dictation is not moved",
                model_id
            );
            return false;
        };
        // The model is on disk (it just landed) and the network plainly
        // worked, so the only input that can have changed is the marker.
        let chosen_by_hand = settings.stt_model_chosen_by_hand;
        let active = before.clone().unwrap_or_else(|| BUNDLED_ID.to_string());
        let again = self_heal_decision(&arch, &active, chosen_by_hand, true, true);
        if !matches!(again, SelfHeal::Activate(id) if id == model_id) {
            info!(
                "[SttModels] {} has landed and stays on disk; dictation is not moved ({:?})",
                model_id, again
            );
            return false;
        }
        // The heavy Whisper load is not worth interrupting a recording for
        // (see the `Activate` branch of `heal_to_recommended`). The file is
        // downloaded now, so the next end of dictation moves it with no
        // further fetch.
        if def.engine == Engine::Whisper && dictation_in_progress(app) {
            info!(
                "[SttModels] {} has landed; the move waits for the recording to end",
                model_id
            );
            return false;
        }
    }

    match switch_engine_to(app, model_id).await {
        Ok(()) => {
            match persist_choice(app, def, choice).await {
                // A tap on Use landed while this model was loading. The
                // re-ask above could not see it, because it ran before the
                // load. Their choice is saved; put their engine back.
                Ok(false) => {
                    restore_saved_engine(app, model_id).await;
                    return false;
                }
                Ok(true) => {}
                Err(e) => warn!("[SttModels] Could not persist model choice: {}", e),
            }
            let _ = app.emit(
                events::CHANGED,
                serde_json::json!({ "model_id": model_id, "automatic": true }),
            );
            match before.filter(|from| from != model_id) {
                Some(from) => info!("[SttModels] {}", move_line(&arch, &from, model_id)),
                None => info!("[SttModels] {} downloaded and now active", model_id),
            }
            true
        }
        Err(e) => {
            warn!(
                "[SttModels] Switch to {} after download failed: {}",
                model_id, e
            );
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Delete
// ---------------------------------------------------------------------------

/// Remove a downloaded model from disk. Refuses the bundled model and a model
/// that is still downloading. Removing the **active** model is allowed: it
/// moves dictation to the best model still on disk first.
///
/// Refusing it is what caused LAC-6448. Reclaiming the 612 MB a model occupies
/// meant tapping Use on another row first, the Fast row is the first one in
/// the list, and `use_stt_model` settles the Parakeet offer — so one piece of
/// housekeeping put dictation on the catalog's worst model, switched off the
/// offer that would have moved it back, and said nothing. Juno owns this
/// choice now, and [`best_available_id`] never answers tiny.en while anything
/// better is there.
#[tauri::command]
pub async fn delete_stt_model(model_id: String, app: AppHandle) -> Result<(), String> {
    let def =
        find_def(&model_id).ok_or_else(|| format!("Unknown dictation model: {}", model_id))?;
    if def.bundled {
        return Err(format!(
            "{} ships with Juno and can't be removed.",
            def.name
        ));
    }
    if download_state(&app)
        .ok()
        .and_then(|s| active_download_id(&s))
        .as_deref()
        == Some(model_id.as_str())
    {
        return Err(format!(
            "{} is still downloading. Cancel it first.",
            def.name
        ));
    }

    let settings = load_voice_settings(&app).await?;
    if active_model_id(&app, &settings) == model_id {
        let arch = current_arch();
        let on_disk = downloaded_ids(&app, &arch);
        let next = fallback_after_removing(&arch, &model_id, &on_disk)
            .and_then(find_def)
            .ok_or_else(|| format!("{} is the only dictation model on this Mac.", def.name))?;
        // Load the replacement before deleting anything: a failure here must
        // leave the person on a working model, with their files intact.
        switch_engine_to(&app, next.id).await?;
        // `Automatic`. Removing a model is housekeeping, not an answer to the
        // Parakeet offer and not a choice of what to dictate on. Recording it
        // as either is how the offer that would have put this right got
        // switched off (LAC-6448), and how the model it landed on then looked
        // like a decision for 31 days (LAC-9296).
        persist_choice(&app, next, Choice::Automatic).await?;
        let _ = app.emit(
            events::CHANGED,
            serde_json::json!({ "model_id": next.id, "automatic": true }),
        );
        info!(
            "[SttModels] {} is being removed; dictation moved to {}",
            model_id, next.id
        );
    }

    match def.engine {
        Engine::Whisper => {
            let path = models_dir(&app)?.join(def.filename);
            if path.is_file() {
                tokio::fs::remove_file(&path)
                    .await
                    .map_err(|e| format!("Could not remove {}: {}", def.name, e))?;
            }
        }
        Engine::Parakeet => {
            let dir = PathBuf::from(parakeet_dir(&app, def));
            if dir.is_dir() {
                tokio::fs::remove_dir_all(&dir)
                    .await
                    .map_err(|e| format!("Could not remove {}: {}", def.name, e))?;
            }
        }
    }
    info!("[SttModels] Removed {}", model_id);
    Ok(())
}

// ---------------------------------------------------------------------------
// Startup
// ---------------------------------------------------------------------------

/// The STT provider the person saved, read straight out of the settings store.
///
/// Handed to the voice plugin at registration (`init_with_saved_provider`) so
/// it boots the right engine instead of loading Whisper — 77 MB of weights,
/// Metal buffers, a warm-up pass — and freeing all of it seconds later when
/// [`apply_persisted_stt_model`] corrects the choice.
///
/// Requires the store plugin to be registered *before* the voice plugin:
/// plugin setup hooks run in registration order, and this reads the store from
/// inside the voice plugin's hook. Any problem reading it returns `None`, and
/// the plugin then boots Whisper exactly as it always has.
pub fn saved_stt_provider<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> SavedStt {
    let Ok(store) = app.store(SETTINGS_STORE_FILE) else {
        return SavedStt::default();
    };
    stt_provider_from_settings(store.get(store_keys::VOICE_TRANSCRIPTION).as_ref())
}

/// Pure half of [`saved_stt_provider`]: pull `stt_provider` and the Parakeet
/// directory out of the stored voice-transcription blob. Both are passed
/// through as written; deciding what an unrecognised one means belongs to the
/// plugin, which is the only place that knows which engines exist.
fn stt_provider_from_settings(value: Option<&serde_json::Value>) -> SavedStt {
    let Some(value) = value else {
        return SavedStt::default();
    };
    let string_at = |key: &str| {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    };
    SavedStt {
        provider: string_at("stt_provider"),
        parakeet_model_dir: string_at("parakeet_model_dir"),
    }
}

/// Honour the saved model at startup. The plugin boots the saved *engine*
/// already (see [`saved_stt_provider`]); this covers the rest — a saved
/// Whisper model file that is not the plugin's default — and is a no-op when
/// the plugin got there first. Nothing is downloaded here: the Parakeet offer
/// is an onboarding step, and the Models pane is the only other place a
/// download starts. A saved model that is not on disk is replaced in settings
/// by the model actually running, so Settings never names a model dictation
/// is not using.
///
/// Also starts (or clears) the below-Recommended clock, so the notice in
/// Settings counts from when dictation was actually downgraded rather than
/// from the first time someone happened to open the Models pane. Lacy went
/// three days without opening it (LAC-6448) — and then 31 more, which is why
/// this now ends by moving dictation up itself rather than only saying so
/// (LAC-9296, [`heal_to_recommended`]).
pub async fn apply_persisted_stt_model(app: &AppHandle) {
    honour_saved_model(app).await;
    clear_stale_parakeet_dir(app).await;

    if let Ok(settings) = load_voice_settings(app).await {
        let arch = current_arch();
        let active_id = active_model_id(app, &settings);
        if let Some(line) = run_quality_clock(app, &arch, &active_id, &settings).await {
            info!("[SttModels] {}", line);
        }
    }

    watch_for_heal_opportunities(app);
    heal_to_recommended(app).await;
}

/// Point `parakeet_model_dir` at a Parakeet that exists.
///
/// An install that never downloaded Parakeet still carries the CTC directory
/// this setting defaults to (`models/parakeet-ctc`, the only Parakeet older
/// installs had). Nothing is there, so the name is a pointer to a model that
/// has never existed on the Mac, and the first thing to read it — a switch to
/// "parakeet", a status call — resolves the wrong row. Rewritten to the
/// Recommended Parakeet only while the saved one is absent *and* dictation is
/// not running Parakeet, so a Mac that really does have CTC on disk, or is
/// dictating on it right now, is never touched (LAC-9296 item 4).
async fn clear_stale_parakeet_dir(app: &AppHandle) {
    let arch = current_arch();
    if !is_arm64(&arch) {
        return;
    }
    let Ok(settings) = load_voice_settings(app).await else {
        return;
    };
    if settings.stt_provider.eq_ignore_ascii_case("parakeet") {
        return;
    }
    let Some(saved) = saved_parakeet_def(&settings) else {
        return;
    };
    let Some(recommended) = find_def(recommended_id(&arch)) else {
        return;
    };
    if saved.id == recommended.id || is_downloaded(app, saved) {
        return;
    }
    let wanted = parakeet_dir_setting(recommended);
    info!(
        "[SttModels] Saved Parakeet directory '{}' holds nothing; pointing it at {}",
        settings.parakeet_model_dir, wanted
    );
    let manager = match SettingsManager::new(app.clone()) {
        Ok(m) => m,
        Err(e) => {
            warn!("[SttModels] Could not open settings to clear it: {}", e);
            return;
        }
    };
    // Only if it is still the value this decision was made about. The
    // decision rests on that directory holding nothing, and a tap on Use or
    // a Parakeet download landing in between makes it hold something.
    let stale = settings.parakeet_model_dir.clone();
    if let Err(e) = manager
        .update_voice_transcription_settings(move |s| {
            if s.parakeet_model_dir == stale {
                s.parakeet_model_dir = wanted;
            }
        })
        .await
    {
        warn!("[SttModels] Could not clear the Parakeet directory: {}", e);
    }
}

static OFFER_LOGGED: AtomicBool = AtomicBool::new(false);
static HEAL_PASSES: Coalesced = Coalesced::new();
static HEAL_WATCHING: AtomicBool = AtomicBool::new(false);

/// Re-check after the two things that can change the answer: the network
/// coming back (a download becomes possible) and a recording ending (a switch
/// becomes possible). Event-driven; nothing here polls, and
/// [`heal_to_recommended`] is a settings read and a pure decision when there
/// is nothing to do, which is the common case.
fn watch_for_heal_opportunities(app: &AppHandle) {
    use tauri::Listener;

    if HEAL_WATCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    // **Both spellings of the stop, on purpose.** Dictation ending is
    // announced twice under two names, and the difference is the one that
    // matters here:
    //
    // - `voice-transcription:dictation-stopped` comes off the audio thread
    //   (`process_final_audio`, the `Discard` arm, `give_up_on_capture`), so
    //   it covers a normal end, a cancel and a capture that never opened —
    //   but it can land while `end_dictation` is still unwinding, and
    //   `dictation_in_progress` then reads the controller as busy and defers.
    // - `plugin:voice-transcription:dictation-stopped` is emitted by
    //   `cancel_dictation` / `stop_dictation` / `toggle_dictation` *after*
    //   `end_dictation(...).await` has returned, so the lock is released and
    //   `is_dictating` is false by then.
    //
    // Listening to the first alone is what made "the next trigger is the only
    // retry" lean on a race (raised on #1107 twice). The second is a strictly
    // later trigger for the same stop, so a Whisper move deferred by the
    // first is picked up by the second rather than waiting for a
    // connectivity change or a relaunch. `heal_to_recommended` is safe to
    // call repeatedly and overlapping triggers collapse into one more pass
    // (`Coalesced`), so the duplicate costs one settings read.
    for event in [
        crate::constants::events::system::CONNECTIVITY_CHANGED,
        crate::constants::events::voice_transcription::DICTATION_STOPPED,
        crate::constants::events::plugin::VOICE_TRANSCRIPTION_DICTATION_STOPPED,
    ] {
        let listener_app = app.clone();
        app.listen_any(event, move |_| {
            let app = listener_app.clone();
            tauri::async_runtime::spawn(async move { heal_to_recommended(&app).await });
        });
    }
}

/// Whether a recording is running right now.
///
/// A lock someone else holds counts as busy: whoever holds it is in the middle
/// of a controller operation, and guessing "idle" there is the guess that
/// costs someone a sentence. A *poisoned* lock is a different thing and must
/// not read as busy forever — it would switch the self-heal off for the rest
/// of the run — so it is recovered the way the rest of the controller code
/// recovers it (`offer_engine`, `end_dictation_waiting`).
fn dictation_in_progress(app: &AppHandle) -> bool {
    match app.try_state::<Arc<Mutex<VoiceController>>>() {
        Some(controller) => match controller.try_lock() {
            Ok(guard) => guard.is_dictating(),
            Err(std::sync::TryLockError::WouldBlock) => {
                // Read as busy, which is the safe default. Logged because a
                // lock held for good would otherwise switch Whisper-target
                // heals off for the rest of the run with no trace.
                debug!("[SttModels] Controller is locked; treating dictation as in progress");
                true
            }
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner().is_dictating(),
        },
        None => false,
    }
}

/// Move dictation up to this Mac's Recommended row when Juno is the reason it
/// is below it, **if the model is already on disk**. No question, no toast, no
/// dialog: the decision is [`self_heal_decision`] and the only trace is a log
/// line. It never downloads: a missing Recommended model is offered on its row
/// in Settings > Models and fetched only when the person presses Download.
///
/// Called at launch once the engine has settled, and again on the events
/// [`watch_for_heal_opportunities`] watches. Safe to call repeatedly: it is a
/// settings read and a pure decision, and every path that changes anything
/// also changes the decision's inputs.
pub async fn heal_to_recommended(app: &AppHandle) {
    HEAL_PASSES.run(move || heal_pass(app)).await;
}

/// One read, decide and act. Only [`heal_to_recommended`] calls it.
async fn heal_pass(app: &AppHandle) {
    let Ok(settings) = load_voice_settings(app).await else {
        return;
    };
    let arch = current_arch();
    let active_id = active_model_id(app, &settings);
    let recommended_on_disk =
        find_def(recommended_id(&arch)).is_some_and(|def| is_downloaded(app, def));
    let decision = self_heal_decision(
        &arch,
        &active_id,
        settings.stt_model_chosen_by_hand,
        recommended_on_disk,
        crate::connectivity::network_up(),
    );

    match decision {
        SelfHeal::Stay(_) => {}
        SelfHeal::Activate(target) => {
            // The controller never swaps an engine inside a recording: a busy
            // one holds the new engine and installs it at the next start
            // (`VoiceController::update_engine`). So the *switch* is already
            // safe for either engine, and a recording in progress finishes on
            // the model it started with.
            //
            // What is still worth waiting for is the *load*, and only for a
            // Whisper target. `SharedWhisperManager::reinitialize` builds a
            // new context and swaps it, leaving the running decode holding
            // its own `Arc` — correct, but for a moment two multi-gigabyte
            // contexts are resident and the load competes for CPU with the
            // decode someone is waiting on. Nothing Juno chose by itself is
            // worth that. Parakeet needs no such wait: it is a separate
            // engine and the Whisper context is untouched.
            //
            // Every end of dictation re-runs this, so waiting costs at most
            // one recording, and reading a merely-locked controller as busy
            // delays the move rather than skipping it.
            //
            // **The next trigger is the only retry.** Nothing is scheduled
            // here: returning early means the move waits for the next
            // `DICTATION_STOPPED`, connectivity change, or launch. That is
            // deliberate (no polling, LAC-9296 item 5) and it is why the
            // triggers are the three commonest events in a dictation
            // session rather than one narrow hook.
            if find_def(target).is_some_and(|def| def.engine == Engine::Whisper)
                && dictation_in_progress(app)
            {
                info!(
                    "[SttModels] Dictation is running; the move to {} waits for it",
                    target
                );
                return;
            }
            if let Err(e) = switch_engine_to(app, target).await {
                warn!("[SttModels] Could not move dictation to {}: {}", target, e);
                return;
            }
            // The marker was read before the load, and a Whisper load is
            // seconds. `persist_choice` asks again inside the settings turn,
            // which is the only place the question cannot be split by a tap
            // on Use, and refuses the write if one landed.
            if let Some(def) = find_def(target) {
                match persist_choice(app, def, Choice::Heal).await {
                    Ok(false) => {
                        restore_saved_engine(app, target).await;
                        return;
                    }
                    Ok(true) => {}
                    Err(e) => {
                        warn!("[SttModels] Could not record the move to {}: {}", target, e);
                    }
                }
            }
            let _ = app.emit(
                events::CHANGED,
                serde_json::json!({ "model_id": target, "automatic": true }),
            );
            info!("[SttModels] {}", move_line(&arch, &active_id, target));
        }
        SelfHeal::Offer(target) => {
            // Logged once per run, not per trigger: this pass runs on every
            // end of dictation. Nothing is fetched and nothing is retried, so
            // a blocked host costs nothing.
            if !OFFER_LOGGED.swap(true, Ordering::SeqCst) {
                info!(
                    "[SttModels] Dictation is on {}; {} is one Download press away in Settings > Models",
                    row_name(&arch, &active_id),
                    row_name(&arch, target)
                );
            }
        }
    }
}

/// Runs one pass at a time, and one more for any triggers that arrived while
/// it ran. Dropping them instead loses news: the running pass has already read
/// its inputs, so a recording that ends mid-pass would go unnoticed until the
/// next event.
struct Coalesced {
    running: AtomicBool,
    requested: AtomicBool,
}

impl Coalesced {
    const fn new() -> Self {
        Self {
            running: AtomicBool::new(false),
            requested: AtomicBool::new(false),
        }
    }

    async fn run<F, Fut>(&self, pass: F)
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        self.requested.store(true, Ordering::SeqCst);
        // Asked again after the flag is released: a trigger can land between
        // the last pass and the release, see `running`, and leave.
        while self.requested.load(Ordering::SeqCst) {
            if self.running.swap(true, Ordering::SeqCst) {
                return;
            }
            let _release = ReleaseOnDrop(&self.running);
            while self.requested.swap(false, Ordering::SeqCst) {
                pass().await;
            }
        }
    }
}

/// Clears a flag however the scope ends, early return and error included.
struct ReleaseOnDrop<'a>(&'a AtomicBool);

impl Drop for ReleaseOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

async fn honour_saved_model(app: &AppHandle) {
    let settings = match load_voice_settings(app).await {
        Ok(s) => s,
        Err(e) => {
            warn!(
                "[SttModels] Could not read voice settings at startup: {}",
                e
            );
            return;
        }
    };

    let wanted = if settings.stt_provider.eq_ignore_ascii_case("parakeet") {
        saved_parakeet_def(&settings).map(|d| d.id)
    } else {
        whisper_id_for_path(&settings.model_path)
    };
    let Some(id) = wanted else {
        return;
    };
    let running = active_model_id(app, &settings);
    if id == running {
        return;
    }
    // A saved model this Mac cannot run counts as gone: the setting moves to
    // what really runs instead of naming Parakeet on an Intel Mac forever.
    if !find_def(id).is_some_and(|d| runs_on(&current_arch(), d) && is_downloaded(app, d)) {
        // The saved model is gone: deleted outside the app, or an install that
        // never had it. The setting has to name the model that is really
        // running, or Settings shows one model while dictation uses another —
        // and what runs has to be the best model on disk. `running` is
        // whatever the voice plugin booted, and when the saved path is missing
        // the plugin boots the bundled tiny.en regardless of a large-v3 next
        // to it; recording that as the choice is how a fallback became
        // permanent (LAC-6448).
        let arch = current_arch();
        let on_disk = downloaded_ids(app, &arch);
        let target = best_available_id(&arch, &on_disk).unwrap_or(BUNDLED_ID);
        warn!(
            "[SttModels] Saved model '{}' is not on disk; moving dictation to {}",
            id, target
        );
        if target != running {
            if let Err(e) = switch_engine_to(app, target).await {
                warn!(
                    "[SttModels] Could not load {} ({}); recording {} instead",
                    target, e, running
                );
                if let Some(def) = find_def(&running) {
                    if let Err(e) = persist_choice(app, def, Choice::Automatic).await {
                        warn!("[SttModels] Could not save fallback model: {}", e);
                    }
                    let _ = app.emit(
                        events::CHANGED,
                        serde_json::json!({ "model_id": running, "automatic": true }),
                    );
                }
                return;
            }
        }
        if let Some(def) = find_def(target) {
            if let Err(e) = persist_choice(app, def, Choice::Automatic).await {
                warn!("[SttModels] Could not save fallback model: {}", e);
                return;
            }
            let _ = app.emit(
                events::CHANGED,
                serde_json::json!({ "model_id": target, "automatic": true }),
            );
        }
        return;
    }
    match switch_engine_to(app, id).await {
        Ok(()) => info!("[SttModels] Honouring saved model '{}' at startup", id),
        Err(e) => warn!(
            "[SttModels] Saved model '{}' unavailable at startup ({}); staying on {}",
            id, e, running
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, mirrored: bool, downloaded: bool) -> SttModelInfo {
        SttModelInfo {
            id: id.to_string(),
            engine: "whisper".to_string(),
            name: id.to_string(),
            size_mb: 1,
            downloaded,
            bundled: false,
            active: false,
            tier: None,
            tier_name: None,
            recommended: false,
            speed: 1,
            accuracy: 1,
            removal_activates: None,
            mirrored,
        }
    }

    #[test]
    fn blocked_network_note_stays_soft_while_any_row_is_missing() {
        use crate::model_host::{HostStatus, NOT_ON_THIS_NETWORK};
        // A mirrored row still downloadable.
        let pending_mirrored = [row("a", true, false), row("b", false, false)];
        assert_eq!(
            network_note_for(HostStatus::Blocked, &pending_mirrored).as_deref(),
            Some(SOME_NOT_ON_THIS_NETWORK)
        );
        // LAC-10422: every mirrored row on disk, unmirrored rows still missing.
        let only_unmirrored_missing = [
            row("a", true, true),
            row("b", false, false),
            row("c", false, false),
        ];
        assert_eq!(
            network_note_for(HostStatus::Blocked, &only_unmirrored_missing).as_deref(),
            Some(SOME_NOT_ON_THIS_NETWORK)
        );
        assert_ne!(SOME_NOT_ON_THIS_NETWORK, NOT_ON_THIS_NETWORK);
        // Not blocked: the soft line never appears.
        assert_eq!(
            network_note_for(HostStatus::Reachable, &only_unmirrored_missing),
            HostStatus::Reachable.note().map(str::to_string)
        );
        // LAC-10534: blocked with nothing missing has nothing to say.
        let all_here = [row("a", true, true), row("b", false, true)];
        assert_eq!(network_note_for(HostStatus::Blocked, &all_here), None);
    }

    #[test]
    fn an_intel_mac_never_downloads_loads_or_keeps_parakeet() {
        let tdt = find_def(PARAKEET_ID).expect("Parakeet is in the catalog");
        let ctc = find_def(PARAKEET_CTC_ID).expect("Parakeet CTC is in the catalog");
        for def in [tdt, ctc] {
            assert!(!runs_on("x86_64", def), "{}", def.id);
            assert!(runs_on("aarch64", def), "{}", def.id);
            assert!(!catalog_for_arch("x86_64").iter().any(|m| m.id == def.id));
        }
        // Nothing Juno picks by itself on Intel is a model Intel cannot run.
        assert!(runs_on(
            "x86_64",
            find_def(recommended_id("x86_64")).expect("recommended")
        ));
        assert_eq!(
            best_available_id("x86_64", &[PARAKEET_ID, BUNDLED_ID]),
            Some(BUNDLED_ID)
        );
        for def in CATALOG.iter().filter(|d| !d.arm64_only) {
            assert!(runs_on("x86_64", def), "{}", def.id);
        }
    }

    fn ids(arch: &str) -> Vec<&'static str> {
        catalog_for_arch(arch).into_iter().map(|m| m.id).collect()
    }

    /// `TIER_KEYS` is the settings registry's option list for
    /// `models.dictation_model`, and so the set of things a
    /// `juno://settings/models?suggest=` link can name. It has to stay exactly
    /// the tiers `tier_for` hands out, on both architectures: a key here that
    /// `tier_for` never returns is a link that silently does nothing, and a
    /// tier missing from here is a row no link can reach.
    #[test]
    fn tier_keys_are_the_tiers_tier_for_returns() {
        for arch in ["aarch64", "x86_64"] {
            let mut reachable: Vec<&str> = CATALOG
                .iter()
                .filter(|m| !m.arm64_only || is_arm64(arch))
                .filter_map(|m| tier_for(arch, m.id))
                .map(|tier| tier.key)
                .collect();
            reachable.sort_unstable();
            reachable.dedup();
            let mut declared: Vec<&str> = TIER_KEYS.to_vec();
            declared.sort_unstable();
            assert_eq!(reachable, declared, "on {arch}");
        }
        // Order is the list order people see, not alphabetical.
        assert_eq!(TIER_KEYS, ["fast", "balanced", "accurate"]);
    }

    /// The inverse of `tier_for`, and the reason a link names a tier: the same
    /// three keys resolve to different models on the two architectures.
    #[test]
    fn a_tier_resolves_to_this_macs_model() {
        assert_eq!(model_for_tier("aarch64", "balanced"), Some(PARAKEET_ID));
        assert_eq!(
            model_for_tier("x86_64", "balanced"),
            Some("large-v3-turbo"),
            "Intel has no Parakeet row, so Balanced is a different model"
        );
        for arch in ["aarch64", "x86_64"] {
            assert_eq!(model_for_tier(arch, "fast"), Some(BUNDLED_ID));
            assert_eq!(model_for_tier(arch, "accurate"), Some("large-v3"));
            // Not a tier, and a model id is not one either.
            assert_eq!(model_for_tier(arch, "speedy"), None);
            assert_eq!(model_for_tier(arch, PARAKEET_ID), None);
            // Round trip: every tier resolves to a model that fills it.
            for key in TIER_KEYS {
                let id = model_for_tier(arch, key).expect("a tier names a model");
                assert_eq!(tier_for(arch, id).map(|t| t.key), Some(key), "{arch} {key}");
            }
        }
    }

    #[test]
    fn apple_silicon_gets_parakeet_as_the_recommended_balanced_row() {
        assert_eq!(
            ids("aarch64"),
            [
                "tiny-en",
                "parakeet-tdt",
                "large-v3",
                "parakeet-ctc",
                "large-v3-turbo",
                "small-en"
            ]
        );
        assert_eq!(tier_for("aarch64", "tiny-en"), Some(FAST));
        assert_eq!(tier_for("aarch64", "parakeet-tdt"), Some(BALANCED));
        assert_eq!(tier_for("aarch64", "large-v3"), Some(ACCURATE));
        assert_eq!(tier_for("aarch64", "large-v3-turbo"), None);
        // The original Parakeet stays for the people who have it, in the
        // Advanced list, never as a headline row.
        assert_eq!(tier_for("aarch64", "parakeet-ctc"), None);
        assert_eq!(recommended_id("aarch64"), PARAKEET_ID);
        assert_eq!(PARAKEET_ID, "parakeet-tdt");
    }

    /// Each Parakeet row downloads into, and is checked against, its own
    /// directory; the directory name is the manifest key the plugin uses.
    #[test]
    fn each_parakeet_row_names_its_own_directory() {
        let tdt = find_def(PARAKEET_ID).unwrap();
        let ctc = find_def(PARAKEET_CTC_ID).unwrap();
        assert_eq!(parakeet_variant(tdt), ParakeetVariant::Tdt);
        assert_eq!(parakeet_variant(ctc), ParakeetVariant::Ctc);
        assert_eq!(parakeet_dir_setting(tdt), "models/parakeet-tdt");
        assert_eq!(parakeet_dir_setting(ctc), "models/parakeet-ctc");
        assert_eq!(
            parakeet_id_for_dir("/x/Application Support/juno/models/parakeet-tdt"),
            Some(PARAKEET_ID)
        );
        assert_eq!(
            parakeet_id_for_dir("models/parakeet-ctc"),
            Some(PARAKEET_CTC_ID)
        );
        assert_eq!(parakeet_id_for_dir("models/ggml-tiny.en.bin"), None);
    }

    /// An install from before TDT has `stt_provider = "parakeet"` and no
    /// directory saved. That has to keep meaning the model it has on disk.
    #[test]
    fn a_saved_parakeet_with_no_directory_is_the_original_ctc() {
        let settings: VoiceTranscriptionSettings = serde_json::from_value(serde_json::json!({
            "model_path": "models/x.bin", "sample_rate": 16000, "channels": 1,
            "buffer_duration_ms": 1500, "partial_interval_ms": 500,
            "enable_partial_transcription": true, "enable_playback": true,
            "stt_provider": "parakeet"
        }))
        .unwrap();
        assert_eq!(settings.parakeet_model_dir, "models/parakeet-ctc");
        assert_eq!(
            saved_parakeet_def(&settings).map(|d| d.id),
            Some(PARAKEET_CTC_ID)
        );

        let mut chose_tdt = settings.clone();
        chose_tdt.parakeet_model_dir = "models/parakeet-tdt".to_string();
        assert_eq!(
            saved_parakeet_def(&chose_tdt).map(|d| d.id),
            Some(PARAKEET_ID)
        );
    }

    /// The catalog's `arm64_only` flag and the plugin's build gate are the
    /// same fact written twice. Let them drift and Settings > Models shows a
    /// Parakeet row on a build that does not contain Parakeet: a Download
    /// button, a Use button and an engine switch that cannot work. That is the
    /// dead-control defect, so it is pinned here rather than left to review.
    #[test]
    fn the_catalog_offers_parakeet_exactly_where_the_build_can_run_it() {
        // The real arch, not `current_arch()`: that one honours
        // JUNO_DICTATION_ARCH in debug builds, which is every test run.
        let offered = catalog_for_arch(std::env::consts::ARCH)
            .iter()
            .any(|m| m.id == PARAKEET_ID);
        assert_eq!(
            offered, PARAKEET_SUPPORTED,
            "Models must offer Parakeet if and only if this build links it"
        );
        // And the flag the filter reads, pinned directly: on an Apple Silicon
        // runner the check above cannot tell `arm64_only: true` from `false`.
        assert!(
            find_def(PARAKEET_ID).is_some_and(|d| d.arm64_only),
            "Parakeet stays arm64_only while parakeet-rs is gated to aarch64 \
             in tauri-plugin-voice-transcription/Cargo.toml"
        );
    }

    #[test]
    fn intel_never_sees_parakeet_and_recommends_turbo() {
        assert_eq!(
            ids("x86_64"),
            ["tiny-en", "large-v3-turbo", "large-v3", "small-en"]
        );
        assert_eq!(tier_for("x86_64", "large-v3-turbo"), Some(BALANCED));
        assert_eq!(tier_for("x86_64", "parakeet-ctc"), None);
        assert_eq!(tier_for("x86_64", "parakeet-tdt"), None);
        assert_eq!(recommended_id("x86_64"), "large-v3-turbo");
    }

    /// The defect this guards: the offer used to be gated on the kind of Mac,
    /// so a Mac without Parakeet was offered nothing and kept dictating on the
    /// bundled model, which makes more than twice the errors of the one it can
    /// actually run (`docs/dictation-accuracy.md`).
    #[test]
    fn every_mac_is_offered_the_best_model_it_can_actually_run() {
        for arch in ["aarch64", "x86_64"] {
            assert!(
                should_offer_recommended(arch, false, "whisper", false),
                "{arch} must be offered its Balanced model on a fresh install"
            );
            let offered = find_def(recommended_id(arch)).expect("recommended is in the catalog");
            let bundled = find_def(BUNDLED_ID).expect("bundled is in the catalog");
            assert!(
                offered.accuracy > bundled.accuracy,
                "{arch} is offered a model more accurate than the bundled one"
            );
            assert!(
                catalog_for_arch(arch).iter().any(|m| m.id == offered.id),
                "{arch} is only offered a model its own catalog lists"
            );
        }
    }

    #[test]
    fn an_offer_once_settled_is_never_made_again() {
        for arch in ["aarch64", "x86_64"] {
            // "Not now".
            assert!(
                !should_offer_recommended(arch, true, "whisper", false),
                "{arch}"
            );
            // Already on disk.
            assert!(
                !should_offer_recommended(arch, false, "whisper", true),
                "{arch}"
            );
        }
        // Parakeet picked by hand, before the declined flag was written.
        assert!(!should_offer_recommended(
            "aarch64", false, "parakeet", false
        ));
    }

    /// A person cannot change which Mac they own, so nothing they read names
    /// it. This is the one string left on an architecture-gated path.
    #[test]
    fn nothing_a_person_reads_names_the_hardware() {
        let message = not_in_catalog_message(find_def(PARAKEET_ID).unwrap());
        for word in [
            "Apple Silicon",
            "Apple silicon",
            "Intel",
            "arm64",
            "aarch64",
            "x86_64",
            "architecture",
            "Neural Engine",
        ] {
            assert!(
                !message.contains(word),
                "{message:?} must not contain {word:?}"
            );
        }
        for tier in [FAST, BALANCED, ACCURATE] {
            assert!(!tier.name.contains("Intel"), "{}", tier.name);
            assert!(!tier.name.contains("Apple"), "{}", tier.name);
        }
    }

    #[test]
    fn exactly_one_recommended_tier_per_arch() {
        for arch in ["aarch64", "x86_64"] {
            let recommended = catalog_for_arch(arch)
                .iter()
                .filter(|m| tier_for(arch, m.id).is_some_and(|t| t.recommended))
                .count();
            assert_eq!(recommended, 1, "{arch}");
            let tiers = catalog_for_arch(arch)
                .iter()
                .filter(|m| tier_for(arch, m.id).is_some())
                .count();
            assert_eq!(tiers, 3, "{arch}");
        }
    }

    #[test]
    fn only_tiny_en_is_bundled_and_it_is_whisper() {
        let bundled: Vec<_> = CATALOG.iter().filter(|m| m.bundled).collect();
        assert_eq!(bundled.len(), 1);
        assert_eq!(bundled[0].id, BUNDLED_ID);
        assert_eq!(bundled[0].engine, Engine::Whisper);
    }

    #[test]
    fn parakeet_fetch_plan_is_the_pinned_manifest_with_exact_sizes() {
        let def = find_def(PARAKEET_ID).unwrap();
        let plan = fetch_plan(def);
        assert_eq!(plan.len(), 3);
        assert!(plan.iter().all(|f| f.expected_bytes.is_some()));
        assert!(plan.iter().all(|f| f.url.contains("/resolve/0bbb45a3")));
        // Juno's own copy is the same files, each with a checksum.
        let mirrored = mirror_plan(crate::model_mirror::dictation_model(PARAKEET_ID).unwrap());
        assert_eq!(mirrored.len(), plan.len());
        for (copy, original) in mirrored.iter().zip(&plan) {
            assert_eq!(copy.expected_bytes, original.expected_bytes);
            assert_eq!(copy.name, original.name);
            assert!(copy.sha256.is_some());
        }
        assert_eq!(expected_total_bytes(PARAKEET_ID), 661_191_684);
        // The pane shows the same number the download verifies.
        assert_eq!(def.size_mb, 661);

        let ctc = find_def(PARAKEET_CTC_ID).unwrap();
        let plan = fetch_plan(ctc);
        assert_eq!(plan.len(), 3);
        assert!(plan.iter().all(|f| f.url.contains("/resolve/7df2cab7")));
        assert_eq!(expected_total_bytes(PARAKEET_CTC_ID), 612_689_838);
        assert_eq!(ctc.size_mb, 612);
    }

    #[test]
    fn the_copy_is_tried_only_when_this_network_blocks_hugging_face() {
        use crate::model_host::HostStatus;
        // A refusal before the download and a block found by it both count.
        assert!(mirror_may_help(
            &Err(FetchError::for_host(HostStatus::Blocked)),
            false
        ));
        assert!(mirror_may_help(&Err(FetchError::HostUnavailable), false));
        assert!(!mirror_may_help(&Err(FetchError::HostUnavailable), true));
        assert!(!mirror_may_help(&Ok(()), false));
        assert!(!mirror_may_help(
            &Err(FetchError::for_host(HostStatus::Offline)),
            false
        ));
        assert!(!mirror_may_help(&Err(FetchError::NoSpace), false));
        assert!(!mirror_may_help(&Err(FetchError::Cancelled), false));
    }

    #[test]
    fn whisper_fetch_plan_learns_its_size_from_the_server() {
        let def = find_def("large-v3").unwrap();
        let plan = fetch_plan(def);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].name, "ggml-large-v3.bin");
        assert!(plan[0].expected_bytes.is_none());
    }

    #[test]
    fn whisper_ids_resolve_from_any_path_shape() {
        assert_eq!(
            whisper_id_for_path("models/ggml-tiny.en.bin"),
            Some("tiny-en")
        );
        assert_eq!(
            whisper_id_for_path(
                "/Users/x/Library/Application Support/juno/models/ggml-large-v3.bin"
            ),
            Some("large-v3")
        );
        assert_eq!(whisper_id_for_path("models/unknown.bin"), None);
    }

    #[test]
    fn accuracy_pips_do_not_contradict_the_measured_scores() {
        /// Closer than this is a tie. On the set's 621 words, one model at 3%
        /// word error has a standard error of about 0.7 points
        /// (sqrt(0.03 * 0.97 / 621)), and the difference between two models,
        /// treated as unpaired, about 1.0.
        const TIE_POINTS: f64 = 1.0;
        let baseline: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tauri-plugin-voice-transcription/tests/dictation/baseline.json"
        ))
        .expect("the dictation baseline is JSON");
        let measured: Vec<(&ModelDef, f64)> = CATALOG
            .iter()
            .map(|def| {
                let wer = baseline["rows"][def.id]["cut_wer"].as_f64();
                (
                    def,
                    wer.unwrap_or_else(|| panic!("{} has no measured score", def.id)),
                )
            })
            .collect();
        for (better, better_wer) in &measured {
            for (worse, worse_wer) in &measured {
                if worse_wer - better_wer > TIE_POINTS {
                    assert!(
                        better.accuracy > worse.accuracy,
                        "{} measures {better_wer}% and {} {worse_wer}%, but their pips are {} and {}",
                        better.id,
                        worse.id,
                        better.accuracy,
                        worse.accuracy
                    );
                }
            }
        }
    }

    #[test]
    fn pips_keep_their_order() {
        let acc = |id: &str| find_def(id).unwrap().accuracy;
        let spd = |id: &str| find_def(id).unwrap().speed;
        // The ties and the order within them, which the measured set cannot
        // decide.
        assert_eq!(acc("parakeet-tdt"), acc("large-v3"));
        assert!(acc("large-v3") > acc("parakeet-ctc"));
        assert_eq!(acc("parakeet-ctc"), acc("large-v3-turbo"));
        assert!(acc("large-v3-turbo") > acc("small-en"));
        assert!(acc("small-en") > acc("tiny-en"));
        // Speed: tiny.en fastest, large-v3 slowest, both Parakeets with the
        // small models.
        assert!(spd("tiny-en") > spd("parakeet-tdt"));
        assert_eq!(spd("parakeet-tdt"), spd("parakeet-ctc"));
        assert!(spd("parakeet-ctc") > spd("large-v3-turbo"));
        assert!(spd("large-v3-turbo") > spd("large-v3"));
    }

    #[test]
    fn saved_provider_is_read_out_of_the_stored_blob() {
        let stored =
            serde_json::json!({ "model_path": "models/x.bin", "stt_provider": "parakeet" });
        let saved = stt_provider_from_settings(Some(&stored));
        assert_eq!(saved.provider.as_deref(), Some("parakeet"));
        // No directory saved: the plugin falls back to its CTC default.
        assert_eq!(saved.parakeet_model_dir, None);

        let stored = serde_json::json!({
            "stt_provider": "parakeet",
            "parakeet_model_dir": "models/parakeet-tdt"
        });
        let saved = stt_provider_from_settings(Some(&stored));
        assert_eq!(saved.provider.as_deref(), Some("parakeet"));
        assert_eq!(
            saved.parakeet_model_dir.as_deref(),
            Some("models/parakeet-tdt")
        );
    }

    #[test]
    fn a_blob_without_the_key_reads_as_no_preference() {
        let stored = serde_json::json!({ "model_path": "models/x.bin" });
        assert_eq!(
            stt_provider_from_settings(Some(&stored)),
            SavedStt::default()
        );
        assert_eq!(stt_provider_from_settings(None), SavedStt::default());
    }

    #[test]
    fn a_non_string_provider_reads_as_no_preference() {
        for bad in [
            serde_json::json!({ "stt_provider": 7 }),
            serde_json::json!({ "stt_provider": null }),
            serde_json::json!({ "stt_provider": ["parakeet"] }),
            serde_json::json!("not an object"),
        ] {
            assert_eq!(
                stt_provider_from_settings(Some(&bad)).provider,
                None,
                "{bad}"
            );
        }
    }

    #[test]
    fn an_unknown_name_survives_the_read_and_the_plugin_falls_back() {
        let stored = serde_json::json!({ "stt_provider": "banana" });
        assert_eq!(
            stt_provider_from_settings(Some(&stored))
                .provider
                .as_deref(),
            Some("banana")
        );
        // The plugin owns the decision, and it does not guess.
        assert_eq!(
            tauri_plugin_voice_transcription::startup_provider(Some("banana"), true),
            SttProvider::Whisper
        );
    }

    // -----------------------------------------------------------------------
    // LAC-6448: tiny.en is a last resort, never a fallback choice
    // -----------------------------------------------------------------------

    #[test]
    fn the_best_model_on_disk_is_preferred_over_the_bundled_one() {
        // Lacy's Mac on 10-30: tiny.en bundled, large-v3 downloaded 10-23,
        // parakeet-ctc being removed. Nothing here may answer "tiny-en".
        assert_eq!(
            best_available_id("aarch64", &["tiny-en", "large-v3"]),
            Some("large-v3")
        );
        assert_eq!(
            best_available_id("aarch64", &["tiny-en", "small-en", "large-v3-turbo"]),
            Some("large-v3-turbo")
        );
    }

    #[test]
    fn the_recommended_model_wins_even_when_another_row_scores_the_same() {
        // large-v3 and Parakeet TDT both carry 5 accuracy pips. Balanced is
        // the recommendation for this Mac, so it is the one chosen.
        assert_eq!(
            best_available_id("aarch64", &["tiny-en", "large-v3", "parakeet-tdt"]),
            Some("parakeet-tdt")
        );
        // On Intel the Balanced row is turbo, and Parakeet is not in the
        // catalog at all even if its files are on disk.
        assert_eq!(
            best_available_id("x86_64", &["tiny-en", "large-v3", "large-v3-turbo"]),
            Some("large-v3-turbo")
        );
        assert_eq!(
            best_available_id("x86_64", &["tiny-en", "parakeet-tdt"]),
            Some("tiny-en")
        );
    }

    #[test]
    fn tiny_en_is_only_chosen_when_it_is_the_last_thing_left() {
        assert_eq!(best_available_id("aarch64", &["tiny-en"]), Some("tiny-en"));
        assert_eq!(best_available_id("aarch64", &[]), None);
        // An id the catalog does not know never becomes the answer.
        assert_eq!(best_available_id("aarch64", &["ggml-whatever"]), None);
    }

    #[test]
    fn removing_the_active_model_names_what_takes_over() {
        // The whole incident in one assertion: removing Parakeet lands on the
        // best model still on disk, not on the smallest one in the list.
        assert_eq!(
            fallback_after_removing(
                "aarch64",
                "parakeet-ctc",
                &["tiny-en", "large-v3", "parakeet-ctc"]
            ),
            Some("large-v3")
        );
        // Removing a model that is not active changes nothing.
        assert_eq!(
            fallback_after_removing(
                "aarch64",
                "large-v3",
                &["tiny-en", "large-v3", "parakeet-tdt"]
            ),
            Some("parakeet-tdt")
        );
    }

    #[test]
    fn a_model_below_the_recommended_tier_is_recognised_as_such() {
        // tiny.en (2 pips) against Parakeet TDT (5): plainly below.
        assert!(below_recommended("aarch64", BUNDLED_ID));
        assert!(below_recommended("aarch64", "small-en"));
        assert!(below_recommended("aarch64", "large-v3-turbo"));
        // Recommended itself, and anything that matches it, is not below.
        assert!(!below_recommended("aarch64", PARAKEET_ID));
        assert!(!below_recommended("aarch64", "large-v3"));
        // Intel's Balanced row is turbo, so turbo is not below there.
        assert!(below_recommended("x86_64", BUNDLED_ID));
        assert!(!below_recommended("x86_64", "large-v3-turbo"));
        assert!(!below_recommended("x86_64", "large-v3"));
        // An unknown id is never reported as below; it would be a guess.
        assert!(!below_recommended("aarch64", "ggml-whatever"));
    }

    #[test]
    fn the_quality_notice_waits_a_full_day_and_then_says_it_plainly() {
        let day = 24 * 60 * 60;
        // Under a day: nothing is shown. A downgrade someone just made on
        // purpose is not a problem to report back at them.
        assert_eq!(
            quality_notice_line("aarch64", BUNDLED_ID, Some(day - 1), day),
            None
        );
        assert_eq!(quality_notice_line("aarch64", BUNDLED_ID, None, day), None);
        // Past a day it says what is in use, for how long, and what is better.
        let line = quality_notice_line("aarch64", BUNDLED_ID, Some(0), day + 1)
            .expect("a day on the Fast row is reported");
        assert!(line.contains("Fast"), "{}", line);
        assert!(line.contains("Balanced"), "{}", line);
        assert!(line.contains("1 day"), "{}", line);
        // Plural reads correctly, and the day count is whole days.
        let line = quality_notice_line("aarch64", BUNDLED_ID, Some(0), 3 * day)
            .expect("three days is reported");
        assert!(line.contains("3 days"), "{}", line);
        // A model at or above Recommended is never reported, however long.
        assert_eq!(
            quality_notice_line("aarch64", PARAKEET_ID, Some(0), 90 * day),
            None
        );
        assert_eq!(
            quality_notice_line("aarch64", "large-v3", Some(0), 90 * day),
            None
        );
    }

    #[test]
    fn the_notice_never_names_the_hardware() {
        let day = 24 * 60 * 60;
        for arch in ["aarch64", "x86_64"] {
            for id in [BUNDLED_ID, "small-en", "large-v3-turbo"] {
                let Some(line) = quality_notice_line(arch, id, Some(0), 5 * day) else {
                    continue;
                };
                for banned in ["Apple", "Silicon", "Intel", "x86_64", "aarch64", "M1", "M2"] {
                    assert!(
                        !line.contains(banned),
                        "notice names '{}': {}",
                        banned,
                        line
                    );
                }
            }
        }
    }

    #[test]
    fn a_clock_that_went_backwards_does_not_produce_a_notice() {
        let day = 24 * 60 * 60;
        // Saved "since" in the future (clock change, restored backup): no
        // notice rather than a wrapped-around day count.
        assert_eq!(
            quality_notice_line("aarch64", BUNDLED_ID, Some(10 * day), day),
            None
        );
    }

    #[test]
    fn every_unpinned_file_carries_a_floor_a_block_page_cannot_clear() {
        // Whisper files are sized only approximately by the catalog, so the
        // exact-size check that protects Parakeet cannot run on them. The
        // floor is what stops an interception page landing as the model.
        for def in CATALOG.iter().filter(|d| d.engine == Engine::Whisper) {
            let plan = fetch_plan(def);
            for file in &plan {
                assert!(
                    file.expected_bytes.is_some() || file.min_bytes.is_some(),
                    "{} has neither an exact size nor a floor",
                    def.id
                );
            }
            let floor = min_bytes_for(def).unwrap_or(0);
            // Comfortably above any block page, comfortably below the model.
            assert!(floor > 1024 * 1024, "{} floor is {} bytes", def.id, floor);
            assert!(floor < u64::from(def.size_mb) * 1024 * 1024);
        }
    }

    #[test]
    fn parakeet_files_are_pinned_exactly_and_need_no_floor() {
        for def in CATALOG.iter().filter(|d| d.engine == Engine::Parakeet) {
            for file in fetch_plan(def) {
                assert!(file.expected_bytes.is_some(), "{}", def.id);
                assert_eq!(file.min_bytes, None, "{}", def.id);
            }
        }
    }

    // -----------------------------------------------------------------------
    // Self-heal (LAC-9296)
    // -----------------------------------------------------------------------

    /// The Mac the issue was filed about, as its settings file really read on
    /// 2026-11-30: saved tiny.en, the offer settled by the LAC-6448 trap, no
    /// Parakeet on disk, and no record of anyone picking anything.
    fn lacys_mac() -> SelfHeal {
        self_heal_decision("aarch64", BUNDLED_ID, Some(false), false, true)
    }

    #[test]
    fn a_mac_dropped_onto_fast_by_juno_heals_itself() {
        assert_eq!(lacys_mac(), SelfHeal::Offer(PARAKEET_ID));
    }

    #[test]
    fn the_recommended_model_already_on_disk_is_only_switched_to() {
        // Nothing to fetch, so nothing waits on a network: the move happens
        // offline too.
        assert_eq!(
            self_heal_decision("aarch64", BUNDLED_ID, Some(false), true, true),
            SelfHeal::Activate(PARAKEET_ID)
        );
        assert_eq!(
            self_heal_decision("aarch64", BUNDLED_ID, Some(false), true, false),
            SelfHeal::Activate(PARAKEET_ID)
        );
    }

    #[test]
    fn a_model_the_person_picked_is_never_moved() {
        // The same Mac, with the marker this version writes on a tap on Use.
        // Chosen Fast stays Fast, with or without the network, on disk or
        // not. This is the whole safety argument for healing without asking.
        for on_disk in [false, true] {
            for network_up in [false, true] {
                assert_eq!(
                    self_heal_decision("aarch64", BUNDLED_ID, Some(true), on_disk, network_up),
                    SelfHeal::Stay(StayReason::ChosenByHand),
                    "on_disk={on_disk} network_up={network_up}"
                );
            }
        }
    }

    #[test]
    fn an_intel_mac_heals_to_its_own_recommended_row() {
        // Not Parakeet, which that build cannot run: the Balanced row there
        // is large-v3-turbo, and an Intel Mac left on tiny.en is the failure
        // mode `should_offer_recommended` was widened for.
        assert_eq!(
            self_heal_decision("x86_64", BUNDLED_ID, Some(false), false, true),
            SelfHeal::Offer("large-v3-turbo")
        );
        assert_eq!(
            self_heal_decision("x86_64", BUNDLED_ID, Some(false), true, true),
            SelfHeal::Activate("large-v3-turbo")
        );
    }

    #[test]
    fn offline_waits_instead_of_failing_a_download_nobody_asked_for() {
        assert_eq!(
            self_heal_decision("aarch64", BUNDLED_ID, Some(false), false, false),
            SelfHeal::Stay(StayReason::Offline)
        );
    }

    #[test]
    fn a_model_at_or_above_recommended_is_left_alone() {
        for id in [PARAKEET_ID, "large-v3"] {
            assert_eq!(
                self_heal_decision("aarch64", id, Some(false), false, true),
                SelfHeal::Stay(StayReason::AtOrAboveRecommended),
                "{id}"
            );
        }
        // An id this Mac's catalog does not list reads as not below, so the
        // heal says nothing about a model it cannot describe.
        assert_eq!(
            self_heal_decision("x86_64", PARAKEET_ID, Some(false), false, true),
            SelfHeal::Stay(StayReason::AtOrAboveRecommended)
        );
    }

    #[test]
    fn the_heal_never_starts_a_download() {
        // Lacy, 2026-12-01: an unprompted 661 MB fetch alerts on a work Mac
        // whose host is blocked, and retries forever. Source scan, with a
        // tripwire so a rename cannot blind it.
        let src = include_str!("stt_models.rs");
        let start = src.find("async fn heal_pass(").expect("heal_pass exists");
        let end = src[start..]
            .find("struct Coalesced")
            .map(|n| start + n)
            .expect("Coalesced follows heal_pass");
        let body = &src[start..end];
        assert!(
            body.contains("SelfHeal::Offer"),
            "scan window lost the Offer arm"
        );
        assert!(
            !body.contains("start_download("),
            "heal_pass must not start a download"
        );
    }

    #[test]
    fn the_log_names_the_move_the_way_the_list_names_the_rows() {
        // The line the issue asks for, verbatim.
        assert_eq!(
            move_line("aarch64", BUNDLED_ID, PARAKEET_ID),
            "Moved from Fast to Balanced"
        );
        assert_eq!(
            move_line("x86_64", BUNDLED_ID, "large-v3-turbo"),
            "Moved from Fast to Balanced"
        );
        // A row with no tier is named by the model, never by a filename.
        assert_eq!(
            move_line("aarch64", "small-en", PARAKEET_ID),
            "Moved from Whisper small.en to Balanced"
        );
        // Nothing a person reads names the hardware.
        for banned in ["Apple Silicon", "Intel", "aarch64", "x86_64", "arm64"] {
            let line = move_line("aarch64", BUNDLED_ID, PARAKEET_ID);
            assert!(!line.contains(banned), "move line names '{banned}': {line}");
        }
    }

    #[test]
    fn a_press_joins_the_heal_download_of_the_same_model() {
        let mut active = ActiveDownload {
            model_id: PARAKEET_ID.to_string(),
            activate: Some(Choice::Heal),
            cancel: Arc::new(AtomicBool::new(false)),
            last_progress: None,
        };
        // Another model, or anything but a press, is still refused.
        assert!(!join_active_download(
            &mut active,
            "large-v3",
            Some(Choice::ByHand)
        ));
        assert!(!join_active_download(&mut active, PARAKEET_ID, None));
        assert_eq!(active.activate, Some(Choice::Heal));

        assert!(join_active_download(
            &mut active,
            PARAKEET_ID,
            Some(Choice::ByHand)
        ));
        assert_eq!(active.activate, Some(Choice::ByHand));
    }

    #[tokio::test]
    async fn triggers_during_a_pass_cause_exactly_one_more() {
        use std::sync::atomic::AtomicUsize;
        let passes = AtomicUsize::new(0);
        let gate = Coalesced::new();
        let (passes_ref, gate_ref) = (&passes, &gate);
        gate_ref
            .run(move || async move {
                if passes_ref.fetch_add(1, Ordering::SeqCst) == 0 {
                    // Two triggers land mid-pass. Neither runs inside it.
                    gate_ref.run(|| async {}).await;
                    gate_ref.run(|| async {}).await;
                    assert_eq!(passes_ref.load(Ordering::SeqCst), 1);
                }
            })
            .await;
        assert_eq!(passes.load(Ordering::SeqCst), 2);

        // Released afterwards: the next trigger runs.
        gate_ref
            .run(move || async move {
                passes_ref.fetch_add(1, Ordering::SeqCst);
            })
            .await;
        assert_eq!(passes.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn download_on_the_recommended_row_activates_on_one_press() {
        // The second press LAC-9296 was filed about: Download on Balanced
        // used to leave dictation where it was until Use was found.
        assert!(download_activates("aarch64", PARAKEET_ID, false));
        assert!(download_activates("x86_64", "large-v3-turbo", false));
        // Every other row waits for Use, so fetching a model to have it
        // around never moves dictation out from under anyone.
        for id in [BUNDLED_ID, "large-v3", PARAKEET_CTC_ID, "small-en"] {
            assert!(!download_activates("aarch64", id, false), "{id}");
        }
        // A caller that asks (the setup offer) is always honoured.
        assert!(download_activates("aarch64", "large-v3", true));
        // Parakeet is not the Recommended row on Intel, so it does not get
        // the one-press rule there either.
        assert!(!download_activates("x86_64", PARAKEET_ID, false));
    }

    #[test]
    fn a_settings_file_from_before_this_version_counts_as_not_chosen() {
        // The whole of item 3's "one-time migration": the marker is absent
        // from every file written before LAC-9296, so the trap's victims read
        // false and heal exactly once. Settled-offer and saved-tiny.en are
        // both present here and neither keeps them there.
        let stored = serde_json::json!({
            "model_path": "models/ggml-tiny.en.bin",
            "stt_provider": "whisper",
            "parakeet_download_declined": true,
            "parakeet_model_dir": "models/parakeet-ctc",
            "below_recommended_since": 1_794_250_104_u64,
        });
        // Through the reader the app really uses: it starts from the
        // defaults and salvages the fields the file has, which is why a new
        // field needs no migration code and an old file needs no rewrite.
        let settings: VoiceTranscriptionSettings =
            crate::settings::persist::lenient("voice transcription settings", &stored);
        assert_eq!(settings.model_path, "models/ggml-tiny.en.bin");
        // `None`, not `Some(false)`: the file has no record at all, which is
        // the state the bundled-model rule exists for.
        assert_eq!(settings.stt_model_chosen_by_hand, None);
        assert!(settings.parakeet_download_declined);
        assert_eq!(
            self_heal_decision(
                "aarch64",
                BUNDLED_ID,
                settings.stt_model_chosen_by_hand,
                false,
                true
            ),
            SelfHeal::Offer(PARAKEET_ID)
        );

        // And an explicit pick written afterwards wins, which is what makes
        // the migration safe to apply to everyone.
        let chosen = serde_json::json!({
            "model_path": "models/ggml-tiny.en.bin",
            "stt_model_chosen_by_hand": true,
        });
        let settings: VoiceTranscriptionSettings =
            crate::settings::persist::lenient("voice transcription settings", &chosen);
        assert_eq!(settings.stt_model_chosen_by_hand, Some(true));
        assert_eq!(
            self_heal_decision(
                "aarch64",
                BUNDLED_ID,
                settings.stt_model_chosen_by_hand,
                false,
                true
            ),
            SelfHeal::Stay(StayReason::ChosenByHand)
        );
    }

    #[test]
    fn a_use_tapped_during_a_heal_download_wins_when_it_lands() {
        // The race two reviewers caught on #1107. The heal decides, then
        // fetches 661 MB for minutes; a tap on Use inside that window used to
        // be overwritten when the download landed, because the switch asked
        // nothing. `activate_after_download` now re-runs this function with
        // the landed model on disk, so these two lines are the guard.
        //
        // Still wanted when nobody touched anything:
        assert_eq!(
            self_heal_decision("aarch64", BUNDLED_ID, Some(false), true, true),
            SelfHeal::Activate(PARAKEET_ID)
        );
        // Not wanted once they picked for themselves, which is the only input
        // that can have changed while a download ran:
        assert_eq!(
            self_heal_decision("aarch64", BUNDLED_ID, Some(true), true, true),
            SelfHeal::Stay(StayReason::ChosenByHand)
        );
        // And not wanted if they picked something already good: the landed
        // model stays on disk and dictation is left where they put it.
        assert_eq!(
            self_heal_decision("aarch64", "large-v3", Some(true), true, true),
            SelfHeal::Stay(StayReason::ChosenByHand)
        );
    }

    #[test]
    fn zeros_real_settings_file_heals() {
        // Not a hypothetical. These are the values read out of
        // ~/Library/Application Support/com.juno.desktop/app_settings.json on
        // zero on 2026-12-01, the Mac LAC-9296 was filed about:
        //
        //   stt_provider               "whisper"
        //   model_path                 "models/ggml-tiny.en.bin"
        //   parakeet_download_declined true
        //   parakeet_model_dir         "models/parakeet-ctc"
        //   below_recommended_since    1794250104   (2026-11-09)
        //   stt_model_chosen_by_hand   absent
        //
        // Absent reads as `None` — no record of who chose, not "Juno chose
        // it". zero is on the bundled model, which is the one model Juno
        // lands on with nobody choosing, so the ambiguity resolves to "not
        // chosen" and it heals. Launch one fetches.
        assert_eq!(
            self_heal_decision("aarch64", BUNDLED_ID, None, false, true),
            SelfHeal::Offer(PARAKEET_ID)
        );
        // Launch two, or the moment it lands, moves dictation.
        assert_eq!(
            self_heal_decision("aarch64", BUNDLED_ID, None, true, true),
            SelfHeal::Activate(PARAKEET_ID)
        );
        // And having healed, the file is no longer ambiguous: the write puts
        // `Some(false)` there, so the same decision holds without relying on
        // the bundled-model rule a second time.
        assert_eq!(
            self_heal_decision("aarch64", BUNDLED_ID, Some(false), true, true),
            SelfHeal::Activate(PARAKEET_ID)
        );
    }

    #[test]
    fn an_old_pick_of_a_small_model_is_left_alone() {
        // The cohort five review passes kept pointing at, and the reason the
        // marker is `Option<bool>` rather than a `#[serde(default)] bool`.
        //
        // Someone who chose Whisper small.en before this version to save disk
        // or CPU has no marker, exactly like a Mac the LAC-6448 trap dropped
        // onto tiny.en. Collapsing `None` into `false` moves them against
        // their wishes, which is the one thing this feature promises not to
        // do, and it is precisely what LAC-6448 refused to ship.
        //
        // They are not on the bundled model, so their `None` is read as a
        // choice. small.en scores accuracy 3 against Recommended's 5, so
        // without this rule they would have been moved.
        assert!(below_recommended("aarch64", "small-en"));
        assert_eq!(
            self_heal_decision("aarch64", "small-en", None, true, true),
            SelfHeal::Stay(StayReason::PredatesTheMarker)
        );
        // Same on Intel, where Recommended is large-v3-turbo.
        assert_eq!(
            self_heal_decision("x86_64", "small-en", None, true, true),
            SelfHeal::Stay(StayReason::PredatesTheMarker)
        );
        // But once Juno is the one that put them there, it may move them up:
        // `Some(false)` is a record, not an absence.
        assert_eq!(
            self_heal_decision("aarch64", "small-en", Some(false), true, true),
            SelfHeal::Activate(PARAKEET_ID)
        );
    }

    #[test]
    fn the_bundled_model_is_the_only_ambiguous_case_that_heals() {
        // Why the bundled model specifically: it is the one model that ends
        // up active with nobody having chosen anything, because the plugin
        // boots it when a saved path is missing and it is what a fresh
        // install runs. Every other model got there by a download someone
        // started.
        //
        // This is LAC-9296 item 3 read literally ("saved tiny-en ... counts
        // as not chosen") rather than as a general rule, which is the reading
        // the first version of this PR got wrong.
        assert!(find_def(BUNDLED_ID).is_some_and(|d| d.bundled));
        for id in ["small-en", "large-v3-turbo", "large-v3"] {
            let decision = self_heal_decision("aarch64", id, None, true, true);
            assert!(
                matches!(
                    decision,
                    SelfHeal::Stay(StayReason::PredatesTheMarker)
                        | SelfHeal::Stay(StayReason::AtOrAboveRecommended)
                ),
                "{id} with no marker should not be moved, got {decision:?}"
            );
        }
    }

    #[test]
    fn deleting_a_hand_picked_model_does_not_erase_the_hand_pick() {
        // Reviews 6 and 7 both found this, and both read it as "probably what
        // you want". It is not.
        //
        // Someone picks small.en by hand (466 MB, accuracy 3) to save disk or
        // CPU, then deletes it — most likely *to free disk*. `delete_stt_model`
        // moves dictation to the fallback and records the move. If that write
        // cleared the marker, the next launch would heal them up and fetch
        // 661 MB, which is the worst possible answer to someone freeing space.
        //
        // So housekeeping leaves the marker alone and they stay put.
        assert_eq!(marker_after(Choice::Automatic, Some(true)), Some(true));
        assert_eq!(
            self_heal_decision("aarch64", BUNDLED_ID, Some(true), true, true),
            SelfHeal::Stay(StayReason::ChosenByHand)
        );
    }

    #[test]
    fn housekeeping_invents_no_choice_either() {
        // The other half, and the LAC-6448 bug itself: a fallback must not
        // record a choice that was never made. A pre-marker Mac that falls
        // back stays `None`, so the bundled-model rule still decides, and a
        // Mac Juno already owned stays `Some(false)`.
        assert_eq!(marker_after(Choice::Automatic, None), None);
        assert_eq!(marker_after(Choice::Automatic, Some(false)), Some(false));
    }

    #[test]
    fn a_tap_on_use_and_a_heal_each_record_themselves() {
        // Whatever was there before.
        for before in [None, Some(false), Some(true)] {
            assert_eq!(marker_after(Choice::ByHand, before), Some(true));
        }
        // A heal records that Juno chose, so a later heal needs no appeal to
        // the bundled-model rule.
        assert_eq!(marker_after(Choice::Heal, None), Some(false));
        assert_eq!(marker_after(Choice::Heal, Some(false)), Some(false));
        // A heal can never run over a hand pick anyway (`heal_write_wanted`
        // refuses the write), so this case is unreachable in practice and
        // pinned only so the table is total.
        assert_eq!(marker_after(Choice::Heal, Some(true)), Some(false));
        assert!(!heal_write_wanted(Choice::Heal, Some(true)));
    }

    #[test]
    fn a_file_with_no_marker_is_not_mistaken_for_a_hand_pick_by_the_write_guard() {
        // `heal_write_wanted` must not second-guess the decision. If
        // `self_heal_decision` let a `None` through (bundled model), the
        // write has to land, or the heal switches the engine and records
        // nothing — which reads as a fresh ambiguous Mac on the next launch
        // and heals forever.
        assert!(heal_write_wanted(Choice::Heal, None));
    }

    #[test]
    fn a_large_v3_already_on_disk_does_not_short_circuit_the_fetch() {
        // zero has had ggml-large-v3.bin (2.9 GB, accuracy 5) sitting unused
        // since 2026-10-23, so "switch to the best thing already downloaded
        // and skip the 661 MB" looks like a free win. It is not: large-v3 is
        // `speed: 1`, the slowest row in the catalog, against Parakeet TDT's
        // `speed: 4` at the same accuracy. Dictation is typing in real time,
        // so that trade fixes the complaint and replaces it with a worse one.
        //
        // Hence Recommended, not best-on-disk. This test fails if anyone
        // "optimises" the decision to reach for a downloaded model.
        let large = find_def("large-v3").expect("large-v3 is in the catalog");
        let parakeet = find_def(PARAKEET_ID).expect("Parakeet TDT is in the catalog");
        assert_eq!(large.accuracy, parakeet.accuracy);
        assert!(large.speed < parakeet.speed);
        assert_eq!(recommended_id("aarch64"), PARAKEET_ID);
        // And someone who did pick large-v3 is left alone: it is not below
        // Recommended on accuracy, so the heal has no business moving them.
        assert_eq!(
            self_heal_decision("aarch64", "large-v3", Some(false), false, true),
            SelfHeal::Stay(StayReason::AtOrAboveRecommended)
        );
    }

    #[test]
    fn a_hand_pick_landing_inside_the_switch_refuses_the_heal_write() {
        // The window the download re-check above cannot see: the heal has
        // already decided and is loading its model, and the tap on Use lands
        // during the load. Only the settings turn is late enough to notice,
        // so this is the question `persist_choice`'s closure asks.
        assert!(!heal_write_wanted(Choice::Heal, Some(true)));
        assert!(heal_write_wanted(Choice::Heal, Some(false)));
    }

    #[test]
    fn a_pick_never_blocks_the_write_that_says_their_model_is_gone() {
        // `Automatic` is only written when the model the person chose has
        // gone: they deleted it, or the saved path holds nothing. Refusing
        // that write would leave `model_path` naming a file that is not on
        // the Mac, which is worse than the move it records. So it is the one
        // automatic write that does not yield.
        assert!(heal_write_wanted(Choice::Automatic, Some(true)));
        assert!(heal_write_wanted(Choice::Automatic, Some(false)));
    }

    #[test]
    fn a_tap_on_use_is_never_refused() {
        // The marker is already true after the first hand pick, and every
        // later one has to land anyway or the second model someone chooses
        // would be ignored.
        assert!(heal_write_wanted(Choice::ByHand, Some(true)));
        assert!(heal_write_wanted(Choice::ByHand, Some(false)));
    }

    #[test]
    fn healing_converges_in_two_steps_and_then_stops() {
        // Launch one: fetch. Launch two, with it on disk: switch. After that
        // the active model is Recommended and the decision is Stay forever,
        // so nothing here can loop or re-download.
        assert_eq!(lacys_mac(), SelfHeal::Offer(PARAKEET_ID));
        assert_eq!(
            self_heal_decision("aarch64", BUNDLED_ID, Some(false), true, true),
            SelfHeal::Activate(PARAKEET_ID)
        );
        assert_eq!(
            self_heal_decision("aarch64", PARAKEET_ID, Some(false), true, true),
            SelfHeal::Stay(StayReason::AtOrAboveRecommended)
        );
    }
}
