//! Kokoro-82M, kept warm while it is the engine in force.
//!
//! Loading the model is the slow part of Kokoro: an 82MB parse and a move onto
//! the GPU, plus a download the very first time. Done lazily, on the first
//! thing Juno says, that is several seconds of silence between the answer
//! appearing and Juno saying it. So when Kokoro is the active engine the model
//! is loaded in the background, at startup and the moment somebody switches to
//! it, and released when they switch away.
//!
//! The lifecycle lives in [`ModelCell`], which is generic over the model so
//! the rules are testable without loading anything:
//!
//! - **One load at a time.** The slot is `Empty`, `Loading` or `Ready`, and
//!   only the caller that moves it from `Empty` to `Loading` loads. A second
//!   preload while one is in flight is a no-op; a speaking call that arrives
//!   during a load waits for that load instead of starting its own.
//! - **No lock is held while loading or synthesising.** The mutex guards a few
//!   words of state and is released before the slow work, and the model is an
//!   `Arc`, so a release in the middle of an utterance cannot pull the model
//!   out from under it: the utterance holds its own reference.
//! - **A switch that lands mid-load wins.** Switching away marks the model
//!   unwanted. A background load that finishes after that drops what it
//!   loaded instead of keeping 82MB nobody asked for, unless a speaking call
//!   is already waiting on it.
//! - **A broken engine is replaced.** See `kokoro_recovery`.
//! - **Nothing here awaits.** Every lock is a `std` mutex held for a few
//!   instructions on a blocking thread or in a plain function, never across an
//!   `.await`.

use super::kokoro_recovery::{guard, with_recovery, Engine, Fault, GpuHealth};
use crate::model_host::HostStatus;
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use std::io::Read as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex as StdMutex, MutexGuard, OnceLock};
use tauri::AppHandle;
use tracing::{error, info, warn};

/// The loaded model. `TtsModel` is `Send + Sync`, so sharing one is sound.
type KokoroModel = Arc<Engine<Box<dyn any_tts::TtsModel>>>;

enum Slot<M> {
    Empty,
    Loading,
    Ready(M),
}

struct CellState<M> {
    slot: Slot<M>,
    /// Kokoro is the active engine, so the model should stay in memory.
    wanted: bool,
    /// Speaking calls parked until the load in flight finishes.
    waiting: usize,
}

/// A model slot that loads once, can be warmed ahead of need and released
/// when it is not.
pub struct ModelCell<M> {
    state: StdMutex<CellState<M>>,
    loaded: Condvar,
}

impl<M: Clone> Default for ModelCell<M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M: Clone> ModelCell<M> {
    pub const fn new() -> Self {
        Self {
            state: StdMutex::new(CellState {
                slot: Slot::Empty,
                wanted: false,
                waiting: 0,
            }),
            loaded: Condvar::new(),
        }
    }

    /// A poisoned lock here only means a load panicked. The state it guards
    /// is still a valid slot, so carry on rather than wedge Kokoro for the
    /// life of the process.
    fn lock(&self) -> MutexGuard<'_, CellState<M>> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Say the model is wanted. Returns true when the caller must load it,
    /// which is exactly one caller per empty slot; a second preload while a
    /// load is in flight, or once the model is ready, returns false.
    pub fn begin_preload(&self) -> bool {
        let mut state = self.lock();
        state.wanted = true;
        if matches!(state.slot, Slot::Empty) {
            state.slot = Slot::Loading;
            true
        } else {
            false
        }
    }

    /// Store what a preload produced. Kept only if the model is still wanted
    /// or somebody is waiting to speak with it.
    pub fn finish_preload(&self, result: Result<M, String>) -> Result<M, String> {
        self.finish(result, false)
    }

    fn finish(&self, result: Result<M, String>, on_demand: bool) -> Result<M, String> {
        let mut state = self.lock();
        let outcome = match result {
            Ok(model) => {
                state.slot = if on_demand || state.wanted || state.waiting > 0 {
                    Slot::Ready(model.clone())
                } else {
                    Slot::Empty
                };
                Ok(model)
            }
            Err(e) => {
                state.slot = Slot::Empty;
                Err(e)
            }
        };
        self.loaded.notify_all();
        outcome
    }

    /// The model, loading it on this thread if nobody else is and waiting if
    /// somebody is. Blocking: call it from a blocking thread.
    pub fn get_or_load(&self, load: impl FnOnce() -> Result<M, String>) -> Result<M, String> {
        let mut state = self.lock();
        loop {
            if let Slot::Ready(model) = &state.slot {
                return Ok(model.clone());
            }
            if matches!(state.slot, Slot::Loading) {
                state.waiting += 1;
                state = self.loaded.wait(state).unwrap_or_else(|p| p.into_inner());
                state.waiting -= 1;
                continue;
            }
            state.slot = Slot::Loading;
            drop(state);
            // Kept whatever `wanted` says: something is about to speak with
            // it, and the fallback chain may ask again.
            return self.finish(load(), true);
        }
    }

    /// Kokoro is no longer the engine. Free the model; an utterance already
    /// speaking keeps its own reference until it finishes, and a load in
    /// flight drops its result when it lands.
    pub fn release(&self) {
        let mut state = self.lock();
        state.wanted = false;
        if matches!(state.slot, Slot::Ready(_)) {
            state.slot = Slot::Empty;
        }
    }

    /// Throw away a ready model that turned out to be broken, so the next
    /// call builds another. False when the slot no longer holds that model.
    pub fn discard(&self, is_broken: impl FnOnce(&M) -> bool) -> bool {
        let mut state = self.lock();
        let discard = matches!(&state.slot, Slot::Ready(model) if is_broken(model));
        if discard {
            state.slot = Slot::Empty;
        }
        discard
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.lock().slot, Slot::Ready(_))
    }

    #[cfg(test)]
    fn waiting(&self) -> usize {
        self.lock().waiting
    }
}

static KOKORO: ModelCell<KokoroModel> = ModelCell::new();

static GPU: GpuHealth = GpuHealth::new();

/// Intel Macs speak on the CPU. On their AMD GPUs macOS's shader compiler
/// crashes on one of candle's Metal kernels, every time (LAC-9074).
///
/// LAC-9118 A/B branch: Apple Silicon also speaks on the CPU (with Accelerate),
/// to be measured in the installed app against Metal on main.
const GPU_SUPPORTED: bool = !cfg!(target_os = "macos");

// -- the first download ------------------------------------------------------
//
// On a new Mac Kokoro has to download before it can say a word. When the
// Mac's voice is a Siri voice Juno does not go quiet for that: she speaks in
// it, says why once, and when her own voice lands she says so in it. When it
// is not, she stays quiet until Kokoro can speak, and says neither line.

/// Said once, in the Mac's voice, before the first thing she says while
/// Kokoro is still downloading.
pub const STAND_IN_LINE: &str = "One minute while I download my voice.";
/// Said in Kokoro once the download lands, if the stand-in was heard.
pub const BACK_LINE: &str = "Ah, that's better.";

static STAND_IN_HEARD: AtomicBool = AtomicBool::new(false);
static APP: OnceLock<AppHandle> = OnceLock::new();

/// Kept so a load that finishes on its own can speak.
pub fn remember_app(app: &AppHandle) {
    let _ = APP.set(app.clone());
}

/// Kokoro cannot speak without first downloading its weights. A model on disk
/// loads in seconds and is worth waiting for; a download is not.
pub fn downloading() -> bool {
    !KOKORO.is_ready() && !crate::tts::voices::kokoro_model_on_disk()
}

/// What the Mac's voice says in Kokoro's place: the stand-in line first, the
/// first time, then just the text. Also makes sure a download is under way,
/// so one that failed (offline at launch) is tried again.
pub fn stand_in(text: &str) -> String {
    keep_downloading();
    // "One minute while I download my voice" is a promise, and on a network
    // that blocks the weights it is one Juno cannot keep. So she does not
    // make it: she just speaks, in the Mac's voice, and says nothing about
    // it. The reason is in Settings for anyone who goes looking.
    if !kokoro_can_arrive() {
        return text.to_string();
    }
    stand_in_text(&STAND_IN_HEARD, text)
}

/// Make sure a download is under way, so one that failed (offline at launch)
/// is tried again. Used on its own when nothing may stand in.
pub fn keep_downloading() {
    sync_with_engine("kokoro", || {});
}

fn stand_in_text(heard: &AtomicBool, text: &str) -> String {
    if heard.swap(true, Ordering::SeqCst) {
        text.to_string()
    } else {
        format!("{STAND_IN_LINE} {text}")
    }
}

/// The model is ready. If the person heard the stand-in, say so in Kokoro.
/// Queued like any other speech, so it waits its turn and stays quiet when
/// Juno is silent.
fn announce_return() {
    if !KOKORO.is_ready() || !STAND_IN_HEARD.swap(false, Ordering::SeqCst) {
        return;
    }
    if let Some(app) = APP.get() {
        info!("[Kokoro] Downloaded; back in Kokoro's voice");
        crate::tts::enqueue_speech_always(BACK_LINE.to_string(), app.clone());
    }
}

/// Why the last load failed, until one succeeds. The voice list says it, so a
/// Kokoro that cannot get ready reads as a reason rather than as a pane stuck
/// on "getting ready".
static LOAD_PROBLEM: StdMutex<Option<String>> = StdMutex::new(None);

fn set_load_problem(problem: Option<String>) {
    if let Ok(mut slot) = LOAD_PROBLEM.lock() {
        *slot = problem;
    }
}

/// Why Kokoro could not load, if the last attempt failed.
pub fn load_problem() -> Option<String> {
    LOAD_PROBLEM.lock().ok().and_then(|slot| slot.clone())
}

/// How long synthesis took for each second of speech it produced.
///
/// Below 1.0 the model writes audio faster than the audio plays, so a longer
/// sentence costs the listener nothing extra up front. At or above 1.0 the
/// wait before the first word is roughly the spoken length of that first
/// sentence, which is the shape of the Kokoro latency on LAC-5009.
///
/// `None` when there is no audio to divide by. An empty or failed synthesis is
/// not an infinitely fast one, and a NaN or infinite duration must not reach
/// the log as a factor either.
fn real_time_factor(synthesis_ms: u128, audio_secs: f32) -> Option<f32> {
    if !audio_secs.is_finite() || audio_secs <= 0.0 {
        return None;
    }
    Some(synthesis_ms as f32 / 1000.0 / audio_secs)
}

/// The model-host answer in force when the last load failed, and the reason
/// it gave. `None` once a load has succeeded.
///
/// `ModelCell::finish` empties the slot after a failure, so without a latch
/// the next thing Juno says starts another load. That is the whole shape of
/// LAC-7938, and it is **not only a network problem**: a full disk or a
/// corrupt cache fails with the network perfectly fine, and the per-sentence
/// retry (and the probe each one now fires) would come straight back.
///
/// Re-armed when the host answer moves, which is the one event that means
/// something a failed fetch cares about has actually changed: a route change
/// or the person pressing Try again. A failure that has nothing to do with
/// the network simply stays latched, which is the calm outcome: the Mac's
/// voice speaks, and the reason sits in Settings for whoever goes looking.
///
/// A failure on a blocked network also re-arms when the route changes: there
/// the fetch was from Juno's own copy, and the next network may be blocked for
/// Hugging Face too and still let that copy through.
static LAST_FAILURE: StdMutex<Option<LoadFailure>> = StdMutex::new(None);

struct LoadFailure {
    host: crate::model_host::HostStatus,
    network: u64,
    reason: String,
}

/// The reason to refuse a fresh load without attempting one, if the last
/// failure still stands under the host answer in force now.
fn latched_failure() -> Option<String> {
    let host = crate::model_host::status();
    let slot = LAST_FAILURE.lock().ok()?;
    let last = slot.as_ref()?;
    if last.host == HostStatus::Blocked && last.network != crate::model_host::network_generation() {
        return None;
    }
    (!may_try_again(Some(last.host), host)).then(|| last.reason.clone())
}

/// Whether a load should be attempted, given what the last one did and
/// whether the host answer has moved since. Pure, so the latch is testable
/// without a model or a network.
fn may_try_again(
    last_failure_at: Option<crate::model_host::HostStatus>,
    now: crate::model_host::HostStatus,
) -> bool {
    last_failure_at != Some(now)
}

fn latch_failure(reason: &str) {
    if let Ok(mut slot) = LAST_FAILURE.lock() {
        *slot = Some(LoadFailure {
            host: crate::model_host::status(),
            network: crate::model_host::network_generation(),
            reason: reason.to_string(),
        });
    }
}

fn clear_failure_latch() {
    if let Ok(mut slot) = LAST_FAILURE.lock() {
        *slot = None;
    }
}

/// Record why Kokoro is not being fetched, and return the line. The log line
/// is written once per change rather than once per sentence: this is reached
/// from the speech path, which runs for everything Juno says.
fn note_unavailable(status: crate::model_host::HostStatus) -> String {
    let line = status
        .note()
        .unwrap_or(crate::model_host::NOT_ON_THIS_NETWORK)
        .trim_end_matches('.')
        .to_string();
    if load_problem().as_deref() != Some(line.as_str()) {
        info!("[Kokoro] Not fetching the voice: {}", line);
    }
    set_load_problem(Some(line.clone()));
    line
}

/// Whether Kokoro could still arrive: it is on disk already, or the network
/// would let it be fetched. Pure, so the decision it drives is testable.
fn can_arrive(on_disk: bool, may_fetch: bool) -> bool {
    on_disk || may_fetch
}

fn kokoro_can_arrive() -> bool {
    can_arrive(
        crate::tts::voices::kokoro_model_on_disk(),
        crate::model_host::may_fetch() || MIRROR_FETCHING.load(Ordering::SeqCst),
    )
}

/// Juno's own copy of the voice has answered and is downloading, so "One
/// minute while I download my voice" is true on a network that blocks Hugging
/// Face.
static MIRROR_FETCHING: AtomicBool = AtomicBool::new(false);

/// One mirror fetch at a time: they share a partial directory, and a second
/// one would delete the first one's files when it finished.
static MIRROR_FETCH: StdMutex<()> = StdMutex::new(());

/// Clears `MIRROR_FETCHING` however the fetch ends, a panic included.
struct Fetching;

impl Fetching {
    fn start() -> Self {
        MIRROR_FETCHING.store(true, Ordering::SeqCst);
        Self
    }
}

impl Drop for Fetching {
    fn drop(&mut self) {
        MIRROR_FETCHING.store(false, Ordering::SeqCst);
    }
}

/// Fetch the voice from Juno's own copy. Blocking: every caller of
/// `load_kokoro` is on a blocking thread.
///
/// Not cancellable, on purpose: it resumes where it stopped, so quitting
/// midway costs nothing, and switching voice should not throw away a download
/// the person will want the moment they switch back.
fn fetch_from_mirror() -> Result<(), String> {
    use crate::commands::model_download::FetchError;
    let _one_at_a_time = MIRROR_FETCH.lock().unwrap_or_else(|p| p.into_inner());
    let dir = crate::tts::voices::kokoro_model_dir().ok_or("No home directory for the voice")?;
    let fetched = tauri::async_runtime::block_on(async {
        if !crate::model_mirror::answers().await {
            return Err(FetchError::HostUnavailable);
        }
        info!("[Kokoro] Downloading the voice from Juno's own copy (about 327 MB)");
        let _fetching = Fetching::start();
        crate::model_mirror::fetch_into(crate::model_mirror::KOKORO, &dir).await
    });
    fetched.map_err(|e| {
        warn!("[Kokoro] Could not fetch the voice: {}", e.detail());
        e.human_message().trim_end_matches('.').to_string()
    })
}

/// Whether a cached file is a web page. Nothing Kokoro downloads starts with
/// `<`: the weights and voices are zip archives and the config is JSON.
fn is_web_page(path: &Path) -> bool {
    let mut head = Vec::new();
    let read = std::fs::File::open(path).and_then(|file| file.take(512).read_to_end(&mut head));
    if read.is_err() {
        return false;
    }
    let text = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&head);
    text.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'<')
}

/// Remove every web page under `dir`, and say how many there were.
///
/// `any-tts` writes whatever a 200 response carries and never fetches a file
/// it already has, so a block page served as 200 would stay in the cache as a
/// model file for good, on this network and every later one (LAC-7938).
fn discard_web_pages(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            removed += discard_web_pages(&path);
        } else if is_web_page(&path) && std::fs::remove_file(&path).is_ok() {
            warn!(
                "[Kokoro] Removed a web page saved as a model file: {}",
                path.display()
            );
            removed += 1;
        }
    }
    removed
}

/// A compute error comes from the engine, and a broken one keeps returning
/// it. Anything else is about what was asked for.
fn fault(error: any_tts::TtsError) -> Fault {
    match error {
        any_tts::TtsError::ComputeError(_) => Fault::Broken(error.to_string()),
        _ => Fault::Request(error.to_string()),
    }
}

fn build_kokoro(use_gpu: bool) -> Result<KokoroModel, Fault> {
    let mut config = any_tts::TtsConfig::new(any_tts::ModelType::Kokoro);
    // Given no directory, any-tts asks Hugging Face for files this model does
    // not have, even with the whole model on disk.
    if let Some(dir) = crate::tts::voices::kokoro_model_dir() {
        if crate::model_mirror::complete(crate::model_mirror::KOKORO, &dir) {
            config = config.with_model_path(dir.to_string_lossy());
        }
    }
    let config = if use_gpu {
        // Metal where the Mac has it, CPU otherwise.
        config.with_preferred_runtime()
    } else {
        config
            .with_device(any_tts::DeviceSelection::Cpu)
            .with_dtype(any_tts::DType::F32)
    };
    // Which device the preference actually resolved to. any-tts logs its own
    // "Metal device 0 initialized" without a prefix, so from Juno's log alone
    // there was no way to attribute it to Kokoro rather than to Parakeet,
    // which loads through candle too.
    let runtime = format!("{:?}/{:?}", config.device, config.dtype);
    let on_gpu = !matches!(config.device, any_tts::DeviceSelection::Cpu);
    let started = std::time::Instant::now();
    let model = any_tts::load_model(config).map_err(fault)?;
    info!(
        "[Kokoro] Model loaded in {}ms on {}",
        started.elapsed().as_millis(),
        runtime
    );
    Ok(Arc::new(Engine { model, on_gpu }))
}

/// A new engine, on the GPU while the GPU is worth trying.
fn load_kokoro() -> Result<KokoroModel, String> {
    // Kokoro's weights come from Hugging Face, so on a network that blocks it
    // no number of attempts there produces a voice. Juno's own copy is asked
    // once instead; if that is out of reach too, the Mac's own voice is
    // already next in the chain and `tts::mod` falls to it the moment this
    // returns an error.
    //
    // This is the guard that matters, because it sits in the one function
    // every path to a download goes through: the warm-up in
    // `sync_with_engine`, `get_or_load` on the synthesis path, and the
    // replacement of a broken engine. Before it, `stand_in` called
    // `keep_downloading` on *every* utterance and the model cell reset itself
    // to empty after each failure, so every sentence Juno spoke started a
    // fresh Hugging Face download (LAC-7938).
    let on_disk = crate::tts::voices::kokoro_model_on_disk();
    if !on_disk {
        let host = crate::model_host::status();
        if !host.may_fetch() && host != HostStatus::Blocked {
            return Err(note_unavailable(host));
        }
        // A load that already failed under this same answer is not tried
        // again for every sentence. See `LAST_FAILURE`.
        if let Some(reason) = latched_failure() {
            return Err(reason);
        }
        if host == HostStatus::Blocked {
            if let Err(reason) = fetch_from_mirror() {
                set_load_problem(Some(reason.clone()));
                latch_failure(&reason);
                return Err(reason);
            }
        }
    }
    info!("[Kokoro] Loading Kokoro-82M (the first run downloads about 327 MB)");
    let use_gpu = GPU_SUPPORTED && GPU.usable();
    let mut result = guard(|| build_kokoro(use_gpu));
    if let (true, Err(Fault::Broken(e))) = (use_gpu, &result) {
        warn!("[Kokoro] Could not load on the GPU, trying the CPU: {}", e);
        GPU.failed();
        result = guard(|| build_kokoro(false));
    }
    match result {
        Ok(model) => {
            set_load_problem(None);
            clear_failure_latch();
            Ok(model)
        }
        Err(Fault::Broken(e) | Fault::Request(e)) => {
            error!("[Kokoro] Model load failed: {}", e);
            let reason = format!("Failed to load Kokoro-82M model: {}", e);
            set_load_problem(Some(e));
            let pages =
                crate::tts::voices::kokoro_model_dir().map_or(0, |dir| discard_web_pages(&dir));
            if !on_disk || pages > 0 {
                // Latched first, so the answer the probe is about to change
                // is not the one this failure is recorded under: otherwise a
                // blocked network re-arms itself and the sentence after this
                // one tries again. `any-tts` hands back one opaque string, so
                // the reason is not readable from it; ask the network.
                latch_failure(&reason);
                crate::model_host::recheck_in_background();
            }
            Err(reason)
        }
    }
}

/// Load an engine and say something with nobody listening: a first synthesis
/// compiles the GPU kernels, which is slow, and is where a GPU that cannot
/// compile them shows it. A broken engine is replaced before anyone waits on
/// it.
fn load_warm() -> Result<KokoroModel, String> {
    let fresh = ModelCell::new();
    fresh.get_or_load(load_kokoro)?;
    let request = any_tts::SynthesisRequest::new("Ready.")
        .with_voice(crate::tts::voices::KOKORO_DEFAULT_VOICE);
    let warmed = with_recovery(&fresh, &GPU, load_kokoro, |model| {
        model.synthesize(&request).map(|_| ()).map_err(fault)
    });
    if let Err(e) = warmed {
        warn!("[Kokoro] Warm-up synthesis failed: {}", e);
    }
    fresh.get_or_load(load_kokoro)
}

/// Match the model to the engine in force: warm it when Kokoro is speaking,
/// free it when it is not.
///
/// Called after a switch has been written, never before, so it acts on the
/// engine that is actually in force. Returns immediately; the load runs on a
/// blocking thread. `on_settled` runs once a load this call started has
/// finished either way, which is how the voice list learns there are voices
/// on disk now, or why there are not.
pub fn sync_with_engine(engine: &str, on_settled: impl FnOnce() + Send + 'static) {
    if !engine.eq_ignore_ascii_case("kokoro") {
        if KOKORO.is_ready() {
            info!("[Kokoro] Releasing the model: {} is speaking now", engine);
        }
        KOKORO.release();
        return;
    }

    // A network that will not hand over the weights is answered here, so an
    // utterance does not spend a blocking thread learning what is already
    // known. `stand_in` calls this for everything Juno says while Kokoro is
    // not ready, which is what made this the loop (LAC-7938).
    // A blocked network is not answered here: Juno's own copy may get through.
    let host = crate::model_host::status();
    if !kokoro_can_arrive() && host != HostStatus::Blocked {
        note_unavailable(host);
        return;
    }
    // Nothing Juno says starts a load that already failed under this same
    // answer. Without this the spawn_blocking happens per sentence and only
    // `load_kokoro` turns it away, which is a thread per sentence to learn
    // what is already known.
    if latched_failure().is_some() {
        return;
    }

    // Classify the network before asking for 82MB of weights, not after. On
    // a blocked network this turns the first attempt into one probe instead
    // of one download that cannot succeed; on a good one it costs a few
    // hundred milliseconds, once, before a minute of downloading.
    if !crate::tts::voices::kokoro_model_on_disk()
        && crate::model_host::status() == crate::model_host::HostStatus::Unknown
    {
        tauri::async_runtime::spawn(async move {
            crate::model_host::ensure().await;
            begin_kokoro_load(on_settled);
        });
        return;
    }
    begin_kokoro_load(on_settled);
}

/// Warm the model on a blocking thread. `load_kokoro` decides whether the
/// network allows it; this only decides whether anyone else is already doing
/// it.
fn begin_kokoro_load(on_settled: impl FnOnce() + Send + 'static) {
    if !KOKORO.begin_preload() {
        return;
    }

    tauri::async_runtime::spawn_blocking(move || {
        let result = load_warm();
        match KOKORO.finish_preload(result) {
            Ok(_) => announce_return(),
            Err(e) => warn!("[Kokoro] Preload failed: {}", e),
        }
        on_settled();
    });
}

/// Invoke Kokoro-82M TTS synthesis.
///
/// `voice` has already been resolved against the embeddings on disk by the
/// caller. `speed` is a factor, 1.0 being normal (see `tts::rate`). Returns base64-encoded WAV audio on success. afplay on macOS reads
/// format from magic bytes, not extension, so WAV bytes work fine in the .m4a
/// temp file that play_base64_audio_with_tracking creates.
pub async fn invoke_kokoro_tts(text: String, voice: String, speed: f64) -> Result<String, String> {
    info!(
        "[Kokoro] TTS requested: {} chars, voice: {}, speed: {:.2}",
        text.chars().count(),
        voice,
        speed
    );

    if crate::tts::is_tts_stop_requested() {
        info!("[Kokoro] Stop requested before start, aborting");
        return Ok("TTS_STOPPED_BY_USER".to_string());
    }

    // Candle inference is synchronous, so it runs off the async executor.
    let base64_audio = tokio::task::spawn_blocking(move || -> Result<String, String> {
        // any-tts reads Kokoro's speed factor from `temperature` (1.0 normal).
        let request = any_tts::SynthesisRequest::new(text.as_str())
            .with_voice(voice.as_str())
            .with_temperature(speed);

        // The engine is ready already when it was preloaded; otherwise this
        // loads it, or waits for the preload in flight rather than starting a
        // second one. One that breaks is replaced and the sentence retried.
        let spoken = with_recovery(&KOKORO, &GPU, load_kokoro, |model| {
            if crate::tts::is_tts_stop_requested() {
                return Ok(None);
            }
            info!("[Kokoro] Synthesizing with voice '{}'", voice);
            let synthesis_started = std::time::Instant::now();
            let audio = model.synthesize(&request).map_err(fault)?;
            Ok(Some((audio, synthesis_started.elapsed().as_millis())))
        })
        .map_err(|e| format!("[Kokoro] Synthesis failed: {}", e))?;
        let Some((audio, synthesis_ms)) = spoken else {
            return Ok("TTS_STOPPED_BY_USER".to_string());
        };
        // The sample rate comes from the model rather than from an assumption,
        // because the real-time factor is the whole point of the line and a
        // guessed rate would move it.
        let audio_secs = audio.duration_secs();
        match real_time_factor(synthesis_ms, audio_secs) {
            Some(rtf) => info!(
                "[Kokoro] Synthesized {:.2}s of speech at {}Hz in {}ms (RTF {:.2})",
                audio_secs, audio.sample_rate, synthesis_ms, rtf
            ),
            None => warn!("[Kokoro] Synthesis returned no audio in {}ms", synthesis_ms),
        }

        if crate::tts::is_tts_stop_requested() {
            return Ok("TTS_STOPPED_BY_USER".to_string());
        }

        let wav_bytes = audio.get_wav();
        info!("[Kokoro] Generated {} WAV bytes", wav_bytes.len());

        Ok(BASE64_STANDARD.encode(&wav_bytes))
    })
    .await
    .map_err(|e| format!("[Kokoro] Blocking task panicked: {}", e))??;

    Ok(base64_audio)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A block page that arrived as 200 is taken back out of the cache, and
    /// real model files beside it are left alone.
    #[test]
    fn a_cached_block_page_is_removed_and_model_files_are_kept() {
        let dir = tempfile::tempdir().expect("temp dir");
        let voices = dir.path().join("voices");
        std::fs::create_dir(&voices).expect("voices dir");
        let page = dir.path().join("kokoro-v1_0.pth");
        let voice_page = voices.join("af_heart.pt");
        let config = dir.path().join("config.json");
        let voice = voices.join("af_bella.pt");
        std::fs::write(&page, "\u{feff}\r\n <!DOCTYPE html><title>Blocked</title>").expect("page");
        std::fs::write(&voice_page, "<html>Blocked by policy</html>").expect("voice page");
        std::fs::write(&config, "{\"vocab\": {\"<\": 1}}").expect("config");
        std::fs::write(&voice, b"PK\x03\x04weights").expect("voice");

        assert_eq!(discard_web_pages(dir.path()), 2);
        assert!(!page.exists() && !voice_page.exists());
        assert!(config.exists() && voice.exists());
        assert_eq!(discard_web_pages(dir.path()), 0);
    }

    /// The stand-in line is said once, before the first sentence, and not
    /// again until her own voice is back.
    #[test]
    fn the_stand_in_line_is_said_once() {
        let heard = AtomicBool::new(false);
        assert_eq!(
            stand_in_text(&heard, "It is sunny."),
            "One minute while I download my voice. It is sunny."
        );
        assert_eq!(stand_in_text(&heard, "And warm."), "And warm.");
        heard.store(false, Ordering::SeqCst);
        assert!(stand_in_text(&heard, "Hi.").starts_with(STAND_IN_LINE));
        assert!(!STAND_IN_LINE.contains('—') && !BACK_LINE.contains('—'));
    }

    /// A voice that cannot arrive is never promised. On a network that
    /// blocks the weights, `stand_in` returns the words alone: the line
    /// about downloading would be a promise Juno cannot keep, and it would
    /// be the only thing about any of this the person ever heard.
    #[test]
    fn a_voice_that_cannot_arrive_is_not_promised() {
        // On disk, or fetchable: still on its way, so the line is fair.
        assert!(can_arrive(true, true));
        assert!(can_arrive(true, false), "already here, network irrelevant");
        assert!(can_arrive(false, true), "not here yet, but it can come");
        // Neither: nothing is downloading and nothing will.
        assert!(!can_arrive(false, false));
    }

    /// A load that failed is not started again for every sentence, whatever
    /// the reason was. The cell empties itself after a failure, so without
    /// the latch the next thing Juno says tries again: that is LAC-7938 for
    /// the network case and the identical loop for a full disk.
    #[test]
    fn a_failed_load_is_not_retried_until_the_host_answer_moves() {
        use crate::model_host::HostStatus;
        // Never failed: of course try.
        assert!(may_try_again(None, HostStatus::Reachable));
        // Failed with the network fine, and it is still fine. A disk that was
        // full a sentence ago is still full; asking again costs 82MB of hope.
        assert!(!may_try_again(
            Some(HostStatus::Reachable),
            HostStatus::Reachable
        ));
        assert!(!may_try_again(
            Some(HostStatus::Blocked),
            HostStatus::Blocked
        ));
        // The answer moved, which is a route change or Try again: worth one
        // more go.
        assert!(may_try_again(
            Some(HostStatus::Blocked),
            HostStatus::Reachable
        ));
        assert!(may_try_again(
            Some(HostStatus::Reachable),
            HostStatus::Blocked
        ));
        assert!(may_try_again(
            Some(HostStatus::Unknown),
            HostStatus::Reachable
        ));
    }
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    /// The number the Kokoro latency argument rests on, including the cases
    /// where there is no number to print.
    #[test]
    fn the_real_time_factor_divides_by_the_speech_it_made() {
        // 2855ms for 2.72s of speech: the measured Kokoro shape, just over 1,
        // which is why the wait is the length of the sentence.
        let rtf = real_time_factor(2855, 2.72).expect("real audio has a factor");
        assert!((rtf - 1.0496).abs() < 0.001, "got {rtf}");
        // Well under 1.0 is the system voice's shape: 58ms for a whole second.
        let fast = real_time_factor(58, 1.0).expect("fast audio has a factor");
        assert!((fast - 0.058).abs() < 0.0001, "got {fast}");
        // No audio is not infinitely fast, and no non-finite duration may
        // reach the log as a factor.
        assert_eq!(real_time_factor(2855, 0.0), None);
        assert_eq!(real_time_factor(2855, -1.0), None);
        assert_eq!(real_time_factor(2855, f32::NAN), None);
        assert_eq!(real_time_factor(2855, f32::INFINITY), None);
        assert_eq!(real_time_factor(0, 0.0), None);
    }

    #[test]
    fn preloading_twice_loads_once() {
        let cell: ModelCell<u32> = ModelCell::new();
        assert!(cell.begin_preload(), "the first preload owns the load");
        assert!(
            !cell.begin_preload(),
            "a second preload in flight is a no-op"
        );
        assert_eq!(cell.finish_preload(Ok(7)), Ok(7));
        assert!(cell.is_ready());
        assert!(!cell.begin_preload(), "a ready model is not loaded again");
    }

    #[test]
    fn speaking_after_a_preload_does_not_load_again() {
        let cell: ModelCell<u32> = ModelCell::new();
        assert!(cell.begin_preload());
        cell.finish_preload(Ok(1)).unwrap();
        let model = cell
            .get_or_load(|| panic!("the preloaded model must be reused"))
            .unwrap();
        assert_eq!(model, 1);
    }

    #[test]
    fn switching_away_mid_load_drops_the_result() {
        let cell: ModelCell<u32> = ModelCell::new();
        assert!(cell.begin_preload());
        cell.release();
        cell.finish_preload(Ok(1)).unwrap();
        assert!(!cell.is_ready(), "nobody wants it any more");
    }

    #[test]
    fn switching_away_and_back_mid_load_keeps_the_result() {
        let cell: ModelCell<u32> = ModelCell::new();
        assert!(cell.begin_preload());
        cell.release();
        assert!(!cell.begin_preload(), "the load in flight still counts");
        cell.finish_preload(Ok(1)).unwrap();
        assert!(cell.is_ready());
    }

    #[test]
    fn releasing_a_ready_model_frees_it_and_a_failed_load_can_be_retried() {
        let cell: ModelCell<u32> = ModelCell::new();
        assert!(cell.begin_preload());
        cell.finish_preload(Ok(1)).unwrap();
        cell.release();
        assert!(!cell.is_ready());

        assert!(cell.begin_preload());
        assert!(cell.finish_preload(Err("offline".into())).is_err());
        assert!(cell.begin_preload(), "a failed load leaves the slot empty");
    }

    #[test]
    fn a_speaking_call_during_a_preload_waits_for_it_instead_of_loading() {
        let cell: Arc<ModelCell<u32>> = Arc::new(ModelCell::new());
        assert!(cell.begin_preload());

        let loads = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        let speaker = {
            let cell = Arc::clone(&cell);
            let loads = Arc::clone(&loads);
            std::thread::spawn(move || {
                let model = cell.get_or_load(|| {
                    loads.fetch_add(1, Ordering::SeqCst);
                    Ok(99)
                });
                tx.send(model).unwrap();
            })
        };

        // Still loading, so the speaker parks rather than loading its own.
        let parked_by = std::time::Instant::now() + Duration::from_secs(5);
        while cell.waiting() == 0 {
            assert!(
                std::time::Instant::now() < parked_by,
                "the speaker never parked"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(rx.try_recv().is_err());
        // Even a switch away mid-load keeps the model for the one waiting.
        cell.release();
        cell.finish_preload(Ok(5)).unwrap();

        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Ok(5));
        speaker.join().unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 0, "no second load");
    }

    #[test]
    fn concurrent_speaking_calls_load_once() {
        let cell: Arc<ModelCell<u32>> = Arc::new(ModelCell::new());
        let loads = Arc::new(AtomicUsize::new(0));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let cell = Arc::clone(&cell);
                let loads = Arc::clone(&loads);
                std::thread::spawn(move || {
                    cell.get_or_load(|| {
                        loads.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(20));
                        Ok(3)
                    })
                })
            })
            .collect();
        for thread in threads {
            assert_eq!(thread.join().unwrap(), Ok(3));
        }
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }
}
