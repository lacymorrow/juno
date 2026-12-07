//! Score dictation accuracy on fixed clips.
//!
//! Run it with `scripts/dictation-score.sh`, which fetches the models and
//! converts the audio first. See `docs/dictation-accuracy.md`.
//!
//! Each clip is fed to a real `VoiceController` in place of the microphone, so
//! it is resampled, cut at pauses, decoded and filtered by the same code a
//! dictation goes through. Every clip runs twice: cut at pauses, as the app
//! does it, and decoded whole. A run that did not take its path (a failed
//! segment decode, or a pause nothing was cut at) fails the score.

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::test::MockRuntime;
use tauri::{App, Listener};
use tauri_plugin_voice_transcription::clip_source::{at_peak_dbfs, room_noise};
use tauri_plugin_voice_transcription::constants::voice_transcription as events;
use tauri_plugin_voice_transcription::engine_whisper::WhisperEngine;
use tauri_plugin_voice_transcription::scoring::{
    cut_path_problems, regressions, sentence_breaks, word_errors, Margins, RowScore, WordErrors,
};
use tauri_plugin_voice_transcription::streaming_commit::CommitOutcome;
use tauri_plugin_voice_transcription::{
    prepare_transcript, Clip, Pacing, TranscriptionEngine, VoiceController,
};

/// The rate the clips are delivered at: what a Mac microphone usually runs at,
/// so the resampler is part of what is measured.
const MICROPHONE_RATE: u32 = 48_000;
/// Quiet before and after the speech, as around a real key press.
const LEAD_MS: u32 = 200;
const TAIL_MS: u32 = 300;
/// The personal dictionary a new install starts with.
const DICTIONARY: &[&str] = &["Juno"];
const DEFAULT_MARGINS: Margins = Margins {
    wer_points: 0.5,
    extra_breaks: 2,
};

struct Fixture {
    id: String,
    reference: String,
    audio: Clip,
    /// Built with an inserted pause, so cutting it must commit a segment.
    has_pause: bool,
}

#[derive(Default)]
struct Args {
    manifest: PathBuf,
    audio: PathBuf,
    baseline: PathBuf,
    report: PathBuf,
    summary: PathBuf,
    rows: Vec<(String, PathBuf)>,
    date: String,
    record: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut raw = std::env::args().skip(1);
    while let Some(flag) = raw.next() {
        if flag == "--record" {
            args.record = true;
            continue;
        }
        let value = raw.next().ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--manifest" => args.manifest = value.into(),
            "--audio" => args.audio = value.into(),
            "--baseline" => args.baseline = value.into(),
            "--report" => args.report = value.into(),
            "--summary" => args.summary = value.into(),
            "--date" => args.date = value,
            "--row" => {
                let (id, path) = value
                    .split_once('=')
                    .ok_or_else(|| format!("--row wants id=model-path, got {value}"))?;
                args.rows.push((id.to_string(), path.into()));
            }
            _ => return Err(format!("unknown argument {flag}")),
        }
    }
    if args.rows.is_empty() {
        return Err("no --row given, so there is nothing to score".into());
    }
    Ok(args)
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{} is not JSON: {e}", path.display()))
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|e| format!("Could not write {}: {e}", path.display()))
}

/// Put one clip together from its recorded pieces and its pauses.
fn compose(entry: &Value, audio_dir: &Path) -> Result<Fixture, String> {
    let id = entry["id"].as_str().ok_or("a clip has no id")?.to_string();
    let reference = entry["text"]
        .as_str()
        .ok_or_else(|| format!("{id} has no reference text"))?
        .to_string();
    let parts = entry["parts"]
        .as_array()
        .ok_or_else(|| format!("{id} has no parts"))?;
    let ms = |part: &Value, key: &str| part[key].as_u64().map(|v| v as u32);

    let mut rate = None;
    let mut speech: Vec<(Vec<f32>, Option<u32>)> = Vec::new();
    for part in parts {
        if let Some(silence) = ms(part, "silence_ms") {
            speech.push((Vec::new(), Some(silence)));
        } else if let Some(file) = part["file"].as_str() {
            let source = Clip::read_wav(&audio_dir.join(file).with_extension("wav"))?;
            if *rate.get_or_insert(source.sample_rate) != source.sample_rate {
                return Err(format!("{id} mixes sample rates"));
            }
            let from = ms(part, "from_ms").unwrap_or(0);
            let slice = source.slice_ms(from, ms(part, "to_ms"));
            // A quiet speaker: the recording set to a level on the app's meter.
            let audio = match part["peak_dbfs"].as_f64() {
                Some(dbfs) => at_peak_dbfs(slice, source.sample_rate, dbfs as f32),
                None => slice.to_vec(),
            };
            speech.push((audio, None));
        } else {
            return Err(format!("{id} has a part with no file and no silence"));
        }
    }
    let rate = rate.ok_or_else(|| format!("{id} has no audio"))?;

    // Only a pause between two spoken parts is somewhere a cut can land. Quiet
    // before the first word (a quiet-speaker clip's lead-in) is not.
    let spoken = || {
        speech
            .iter()
            .enumerate()
            .filter(|(_, (_, silence))| silence.is_none())
            .map(|(at, _)| at)
    };
    let has_pause = match (spoken().next(), spoken().last()) {
        (Some(first), Some(last)) => speech[first..last].iter().any(|(_, s)| s.is_some()),
        _ => false,
    };

    let mut samples = room_noise(LEAD_MS, rate);
    for (audio, silence) in speech {
        match silence {
            Some(length) => samples.extend(room_noise(length, rate)),
            None => samples.extend(audio),
        }
    }
    samples.extend(room_noise(TAIL_MS, rate));

    let audio = Clip {
        samples,
        sample_rate: rate,
    }
    .resampled(MICROPHONE_RATE)?;
    Ok(Fixture {
        id,
        reference,
        audio,
        has_pause,
    })
}

enum Heard {
    Started,
    Text(String),
    Failed(String),
}

/// The app the controller emits to, and what it said.
struct Harness {
    app: App<MockRuntime>,
    heard: Receiver<Heard>,
}

impl Harness {
    fn new() -> Self {
        let app = tauri::test::mock_app();
        let (tx, heard) = channel();
        let tx = Arc::new(Mutex::new(tx));
        for name in [
            events::DICTATION_STARTED,
            events::FINAL_RESULT,
            events::ERROR,
        ] {
            let tx = Arc::clone(&tx);
            app.listen_any(name, move |event| {
                let payload: Value = serde_json::from_str(event.payload()).unwrap_or_default();
                let message = match name {
                    events::DICTATION_STARTED => Heard::Started,
                    events::FINAL_RESULT => match payload["text"].as_str() {
                        Some(text) => Heard::Text(text.to_string()),
                        None => Heard::Failed("a result with no text".into()),
                    },
                    _ => Heard::Failed(event.payload().to_string()),
                };
                if let Ok(tx) = tx.lock() {
                    let _ = tx.send(message);
                }
            });
        }
        Self { app, heard }
    }

    /// One dictation of `fixture`, from press to typed text, and the decode
    /// path it took.
    fn dictate(
        &self,
        engine: &Arc<dyn TranscriptionEngine>,
        fixture: &Fixture,
        cut_at_pauses: bool,
    ) -> Result<(String, Option<CommitOutcome>), String> {
        while self.heard.try_recv().is_ok() {}
        let mut controller = VoiceController::new_with_engine("score", Arc::clone(engine))
            .map_err(|e| e.to_string())?;
        controller.set_cut_at_pauses(cut_at_pauses);
        controller
            .start_dictation_from_clip(self.app.handle(), fixture.audio.clone(), Pacing::Instant)
            .map_err(|e| e.to_string())?;
        match self.heard.recv_timeout(Duration::from_secs(120)) {
            Ok(Heard::Started) => {}
            Ok(Heard::Failed(why)) => return Err(why),
            _ => return Err("dictation never started".into()),
        }
        // Returns once the final decode is done and its result emitted.
        controller.stop_dictation().map_err(|e| e.to_string())?;
        match self.heard.recv_timeout(Duration::from_secs(5)) {
            Ok(Heard::Text(text)) => Ok((text, controller.last_commit_outcome())),
            Ok(Heard::Failed(why)) => Err(why),
            _ => Err("dictation ended without a result".into()),
        }
    }
}

fn load_engine(path: &Path) -> Result<Arc<dyn TranscriptionEngine>, String> {
    if path.is_dir() {
        return load_parakeet(path);
    }
    // On the CPU, so a laptop and a CI runner with a virtual GPU agree.
    let mut params = whisper_rs::WhisperContextParameters::default();
    params.use_gpu(false);
    let path = path.to_str().ok_or("model path is not UTF-8")?;
    let context = whisper_rs::WhisperContext::new_with_params(path, params)
        .map_err(|e| format!("Could not load {path}: {e:?}"))?;
    Ok(Arc::new(WhisperEngine::new(Arc::new(context))))
}

#[cfg(target_arch = "aarch64")]
fn load_parakeet(dir: &Path) -> Result<Arc<dyn TranscriptionEngine>, String> {
    use tauri_plugin_voice_transcription::engine_parakeet::ParakeetEngine;
    Ok(Arc::new(ParakeetEngine::new(dir)?))
}

#[cfg(not(target_arch = "aarch64"))]
fn load_parakeet(_dir: &Path) -> Result<Arc<dyn TranscriptionEngine>, String> {
    Err("Parakeet runs on Apple Silicon only".into())
}

/// LAC-10128 scratch diagnostic. Not for merge.
fn diagnose(
    harness: &Harness,
    row: &str,
    model: &Path,
    engine: &Arc<dyn TranscriptionEngine>,
    fixtures: &[Fixture],
) {
    let Ok(wanted) = std::env::var("JUNO_SCORE_DIAG") else {
        return;
    };
    let wanted: Vec<&str> = wanted.split(',').collect();
    for fixture in fixtures.iter().filter(|f| wanted.contains(&f.id.as_str())) {
        let id = &fixture.id;
        for i in 0..3 {
            for cut in [true, false] {
                let r = harness.dictate(engine, fixture, cut);
                println!("DIAG {row} {id} try{i} cut={cut}: {r:?}");
            }
        }
        let Ok(audio) = fixture.audio.resampled(16_000) else {
            continue;
        };
        let a = audio.samples;
        let win = |s: &[f32]| (s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32).sqrt();
        let levels: Vec<f32> = a.chunks_exact(1600).map(win).collect();
        println!(
            "DIAG {row} {id} len {:.2}s 100ms levels: {:?}",
            a.len() as f32 / 16_000.0,
            levels
                .iter()
                .map(|l| (l * 10_000.0).round() / 10_000.0)
                .collect::<Vec<_>>()
        );
        let first = levels.iter().position(|&l| l >= 0.003).unwrap_or(0);
        let trim_from = first.saturating_sub(3) * 1600;
        let trimmed = a[trim_from..].to_vec();
        let peak = levels.iter().copied().fold(0.0_f32, f32::max).max(1e-9);
        let louder = |s: &[f32]| s.iter().map(|x| x * (0.1 / peak)).collect::<Vec<f32>>();
        let variants: Vec<(&str, Vec<f32>)> = vec![
            ("full", a.clone()),
            ("trim", trimmed.clone()),
            ("gain-20", louder(&a)),
            ("trim+gain-20", louder(&trimmed)),
        ];
        for (name, v) in &variants {
            let out = engine
                .create_session()
                .and_then(|mut s| s.transcribe_final(v));
            println!("DIAG {row} {id} direct {name}: {out:?}");
        }
        if model.is_file() {
            let mut params = whisper_rs::WhisperContextParameters::default();
            params.use_gpu(false);
            let Some(p) = model.to_str() else { continue };
            let Ok(ctx) = whisper_rs::WhisperContext::new_with_params(p, params) else {
                continue;
            };
            for (name, v) in &variants {
                let Ok(mut state) = ctx.create_state() else {
                    continue;
                };
                let mut fp =
                    whisper_rs::FullParams::new(whisper_rs::SamplingStrategy::BeamSearch {
                        beam_size: 2,
                        patience: 1.0,
                    });
                fp.set_n_threads(
                    std::thread::available_parallelism()
                        .map(|n| n.get())
                        .unwrap_or(4)
                        .clamp(2, 8) as i32,
                );
                fp.set_temperature(0.0);
                fp.set_suppress_blank(true);
                fp.set_print_progress(false);
                fp.set_print_realtime(false);
                fp.set_entropy_thold(2.8);
                fp.set_logprob_thold(-1.25);
                if state.full(fp, v).is_err() {
                    continue;
                }
                let n = state.full_n_segments().unwrap_or(0);
                for k in 0..n {
                    let text = state.full_get_segment_text(k).unwrap_or_default();
                    let t0 = state.full_get_segment_t0(k).unwrap_or(-1);
                    let t1 = state.full_get_segment_t1(k).unwrap_or(-1);
                    let voiced = tauri_plugin_voice_transcription::caption_boilerplate::span_has_voiced_burst(v, t0 * 10, t1 * 10);
                    println!(
                        "DIAG {row} {id} seg {name}#{k}: {text:?} {t0}..{t1} cs voiced={voiced}"
                    );
                }
            }
        }
    }
}

fn two_places(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// What one model made of the clip set.
struct Scored {
    score: RowScore,
    /// Clips whose runs did not take the path they are meant to measure.
    path_problems: Vec<String>,
    transcripts: Vec<Value>,
    seconds: f64,
}

fn score_row(
    harness: &Harness,
    id: &str,
    model: &Path,
    fixtures: &[Fixture],
) -> Result<Scored, String> {
    let engine = load_engine(model)?;
    diagnose(harness, id, model, &engine, fixtures);
    let dictionary: Vec<String> = DICTIONARY.iter().map(|w| w.to_string()).collect();
    let mut cut_total = WordErrors::default();
    let mut whole_total = WordErrors::default();
    let mut extra_breaks = 0;
    let mut transcripts = Vec::new();
    let mut path_problems = Vec::new();
    let started = Instant::now();
    for fixture in fixtures {
        let run = |cut: bool| {
            harness
                .dictate(&engine, fixture, cut)
                .map(|(text, path)| (prepare_transcript(&text, &dictionary), path))
                .map_err(|e| format!("{id} on {}: {e}", fixture.id))
        };
        let (cut, cut_path) = run(true)?;
        let (whole, whole_path) = run(false)?;
        path_problems.extend(cut_path_problems(
            id,
            &fixture.id,
            fixture.has_pause,
            cut_path,
            whole_path,
        ));
        let cut_errors = word_errors(&fixture.reference, &cut);
        let whole_errors = word_errors(&fixture.reference, &whole);
        println!(
            "{id} {}: {} errors cut, {} whole, of {} words\n  cut:   {cut}\n  whole: {whole}",
            fixture.id,
            cut_errors.errors(),
            whole_errors.errors(),
            cut_errors.reference_words
        );
        cut_total.add(cut_errors);
        whole_total.add(whole_errors);
        extra_breaks += sentence_breaks(&cut).saturating_sub(sentence_breaks(&whole));
        transcripts.push(json!({ "clip": fixture.id, "cut": cut, "whole": whole }));
    }
    let rate = |errors: WordErrors| {
        errors
            .wer_percent()
            .map(two_places)
            .ok_or_else(|| "the clip set has no reference words".to_string())
    };
    let score = RowScore {
        cut_wer: rate(cut_total)?,
        whole_wer: rate(whole_total)?,
        extra_breaks,
        reference_words: cut_total.reference_words,
    };
    Ok(Scored {
        score,
        path_problems,
        transcripts,
        seconds: started.elapsed().as_secs_f64(),
    })
}

fn row_json(score: &RowScore, date: &str) -> Value {
    json!({
        "cut_wer": score.cut_wer,
        "whole_wer": score.whole_wer,
        "extra_breaks": score.extra_breaks,
        "reference_words": score.reference_words,
        "measured": date,
    })
}

fn row_from_json(value: &Value) -> Option<RowScore> {
    Some(RowScore {
        cut_wer: value["cut_wer"].as_f64()?,
        whole_wer: value["whole_wer"].as_f64()?,
        extra_breaks: value["extra_breaks"].as_u64()? as usize,
        reference_words: value["reference_words"].as_u64()? as usize,
    })
}

fn run() -> Result<Vec<String>, String> {
    let args = parse_args()?;
    let manifest = read_json(&args.manifest)?;
    let fixtures = manifest
        .as_array()
        .ok_or("the clip manifest is not a list")?
        .iter()
        .map(|entry| compose(entry, &args.audio))
        .collect::<Result<Vec<_>, _>>()?;
    if fixtures.is_empty() {
        return Err("the clip manifest is empty".into());
    }

    let mut baseline = read_json(&args.baseline)?;
    let margins = Margins {
        wer_points: baseline["margins"]["wer_points"]
            .as_f64()
            .unwrap_or(DEFAULT_MARGINS.wer_points),
        extra_breaks: baseline["margins"]["extra_breaks"]
            .as_u64()
            .map_or(DEFAULT_MARGINS.extra_breaks, |v| v as usize),
    };

    let harness = Harness::new();
    let mut summary = format!(
        "### Dictation accuracy ({} clips)\n\n\
         | Model | WER, cut at pauses | WER, whole utterance | Baseline (cut / whole) | Extra sentence breaks from cuts | Time |\n\
         |---|---|---|---|---|---|\n",
        fixtures.len()
    );
    let mut rows = Map::new();
    let mut all_transcripts = Map::new();
    let mut failures = Vec::new();
    for (id, model) in &args.rows {
        // One model failing to load or decode fails the run, but the others
        // are still measured.
        let Scored {
            score,
            path_problems,
            transcripts,
            seconds,
        } = match score_row(&harness, id, model, &fixtures) {
            Ok(done) => done,
            Err(why) => {
                summary.push_str(&format!("| {id} | failed | | | | |\n"));
                failures.push(why);
                continue;
            }
        };
        let before = row_from_json(&baseline["rows"][id.as_str()]);
        let recorded = before.map_or_else(
            || "none".to_string(),
            |b| format!("{:.2}% / {:.2}%", b.cut_wer, b.whole_wer),
        );
        summary.push_str(&format!(
            "| {id} | {:.2}% | {:.2}% | {recorded} | {} | {seconds:.0}s |\n",
            score.cut_wer, score.whole_wer, score.extra_breaks
        ));
        // Judged when recording too: a broken path must not become a baseline.
        failures.extend(path_problems);
        if !args.record {
            failures.extend(regressions(id, before.as_ref(), &score, margins));
        }
        rows.insert(id.clone(), row_json(&score, &args.date));
        all_transcripts.insert(id.clone(), Value::Array(transcripts));
    }

    summary.push_str(&format!(
        "\nFails when a rate is more than {} points over its baseline, or cuts add more than {} sentence breaks over it.\n",
        margins.wer_points, margins.extra_breaks
    ));
    for failure in &failures {
        summary.push_str(&format!("\n- **{failure}**"));
    }
    println!("\n{summary}");
    write(&args.summary, &summary)?;

    let report = json!({ "rows": rows, "transcripts": all_transcripts });
    write(&args.report, &format!("{report:#}\n"))?;

    if args.record && failures.is_empty() {
        let recorded = baseline["rows"]
            .as_object_mut()
            .ok_or("the baseline has no rows object")?;
        recorded.extend(rows);
        write(&args.baseline, &format!("{baseline:#}\n"))?;
        println!("Recorded in {}", args.baseline.display());
    }
    Ok(failures)
}

fn main() -> ExitCode {
    match run() {
        Ok(failures) if failures.is_empty() => ExitCode::SUCCESS,
        Ok(failures) => {
            for failure in failures {
                eprintln!("FAIL: {failure}");
            }
            ExitCode::FAILURE
        }
        Err(why) => {
            eprintln!("error: {why}");
            ExitCode::from(2)
        }
    }
}
