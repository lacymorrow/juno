# Dictation accuracy

Juno scores its dictation on 37 fixed English clips (639 words). The score
answers one question about a change: did it make dictation better or worse?

Eight of the clips test the filter that drops the "Thank you." Whisper invents
for a silent hold (`caption_boilerplate.rs`). Two are a quiet speaker saying
"thank you" after a pause, set to -40 dBFS, which must come through. Six are
holds with no speech in them (a cough, a sigh, a breath, typing, heavy
breathing, a laptop keyboard) and an empty reference, so any word typed over
them counts against the row.

Three more test short input: a word after a pause cut, a word on its own, and
a tap on the desk with no speech.

## Run it

```bash
scripts/dictation-score.sh                    # every model but large-v3
scripts/dictation-score.sh tiny-en large-v3   # chosen rows
scripts/dictation-score.sh --record           # write the baseline instead of judging
```

The script downloads each model once at a pinned revision (about 2 GB for the
default rows, 3.1 GB more for large-v3) and checks its SHA-256. Parakeet rows
need Apple Silicon. Agents do not compile Rust on the shared Mac, so they read
the numbers from CI.

In CI the **Dictation accuracy** workflow runs on every pull request that
touches `tauri-plugin-voice-transcription/`, the scorer, `Cargo.lock` or the
root `Cargo.toml` (a dependency bump can change transcripts), and on demand from
the Actions tab, where you can name the rows. The table is in the run summary
and the full transcripts are in the `dictation-score` artifact. The workflow is
path filtered, so it must not be made a required check.

## What is measured

Each clip is resampled to 48 kHz and handed to a real `VoiceController` in
place of the microphone. From there it takes the path a person's voice takes:
the pause planner, the segment worker, the resampler to 16 kHz, the engine and
its filters, then `prepare_transcript` (pause ellipses and the default personal
dictionary).

Each clip runs twice:

- **cut at pauses**, which is what the app does;
- **whole utterance**, with the cuts turned off.

Three numbers come out per model:

| Number | Meaning |
|---|---|
| WER, cut at pauses | Wrong, missing and invented words per 100 words spoken. Case and punctuation do not count. |
| WER, whole utterance | The same, decoding each recording in one pass. |
| Extra sentence breaks | Sentences the cut transcript ends that the whole one does not. This is the "full stop at every pause" bug, which word error rate cannot see. |

## When it fails

[`baseline.json`](../tauri-plugin-voice-transcription/tests/dictation/baseline.json)
holds the recorded numbers and the margins. A run fails when, for any row,

- either error rate is more than **0.5 points** over the baseline (about 3 words),
- or the cuts add more than **2** sentence breaks over the baseline,
- or the row has no baseline, or the baseline was measured on a different clip set,
- or a run did not take the path it measures: a segment decode failed and the
  whole recording was decoded instead, a clip with a pause committed no segment,
  or the whole-utterance run was cut. This fails `--record` too.

When a change makes a row better, or changes the clips, record a new baseline in
the same pull request: copy the `rows` from the run's `report.json` into
`baseline.json`. A worse baseline needs a reason in the pull request.

## Measurements, 2026-12-11

GitHub `macos-latest` (Apple Silicon), Whisper on the CPU, on the 37 clips and
639 words above. Earlier sets had 621, 627 and 633 words, so their numbers are
not comparable.

| Model | WER, cut at pauses | WER, whole utterance | Extra sentence breaks |
|---|---|---|---|
| Whisper tiny.en (bundled) | 8.61% | 7.82% | 9 |
| Whisper small.en | 5.32% | 3.76% | 11 |
| Whisper large-v3-turbo | 2.35% | 3.91% | 11 |
| Whisper large-v3 | 4.54% | 3.29% | 16 |
| Parakeet TDT 0.6B | 2.19% | 2.82% | 4 |
| Parakeet CTC 0.6B | 3.44% | 2.97% | 0 |

**large-v3 is the worst of the large models here, and not because of this
set's speech.** On the same speech clips it scores as before. It types words
over three of the six no-speech clips ("Whew. Thank you." on the sigh,
"Captions by GetTranscribed.com" on typing, ". Thank you." on the keyboard):
9 invented words, 1.4 points. `main` shows the same without this change
(4.63% cut on the 34-clip set). The pips test fails on these numbers (see below).

**Cutting at pauses costs accuracy on the small Whisper models.** It is worst
for small.en (1.6 points) and tiny.en (0.8 points). Parakeet CTC loses 0.5.
large-v3-turbo, Parakeet TDT and large-v3 (whole 3.29%) are not hurt by cuts,
within what this set can tell apart (see below). large-v3 was measured in a
separate run; it is not in the default rows. Parakeet CTC writes no
punctuation, so it cannot add sentence breaks.

## The accuracy pips

These measurements constrain the pips in Settings. A test in
`src-tauri/src/commands/stt_models.rs` reads `baseline.json` and fails if a
model that measures more than 1 point better than another does not have more
pips. Models closer than that are a tie on a set this size (1 point is about 6
words), and their relative pips are a judgement this score does not settle.

On the 2026-12-11 numbers the test fails twice: large-v3-turbo measures 1.09
points better than Parakeet CTC (both have 4 pips), and large-v3 measures worse
than both (5 pips). Moving large-v3 to 3 pips would make Settings say that
"Most accurate" is less accurate than "Balanced", so the pips are left for a
decision (LAC-10147).

A model added to the catalog in that file needs its row in `baseline.json` in
the same pull request, or the test panics with "has no measured score".

These replace the published Open ASR figures (6.05 for Parakeet TDT, 12.8 for
tiny.en) that the pips were first set from. The two are not comparable: those
average eight harder test sets.

## Check a dictation fix without a microphone

A development or branch build can take its audio from a file. Release builds
ignore the variable.

```bash
scripts/juno-build.sh                      # branch build of your change
# ten seconds of a quiet room
ffmpeg -f lavfi -i anoisesrc=r=48000:a=0.001 -t 10 -ac 1 -c:a pcm_s16le /tmp/quiet-room.wav
# quit Juno, then
open -a Juno --env JUNO_DICTATION_AUDIO_FILE=/tmp/quiet-room.wav
```

Each dictation press now plays the file in real time instead of opening the
microphone, followed by quiet until you release. This covers Talk to Juno as
well as dictation (they start recording through the same plugin command), so the
file's words reach the agent, which can act on them. Set the variable with
`open --env`, which lasts for that launch only. `launchctl setenv` would carry
it into every later launch.

The log says
`Dictating from /tmp/quiet-room.wav instead of the microphone`. Use a 16-bit or
32-bit float WAV. Wake word listening still uses the real microphone.

## Limits

- Read speech from audiobooks, mostly clean. It says little about noisy rooms,
  accents outside this set, or technical vocabulary.
- English only.
- A real "Thank you" said alone and briefly is dropped when the audio had to
  be padded to decode, as it was dropped before the padding existed.
- The wait at release is not measured, and the stop tail is not exercised.
  All the audio, ending in 300 ms of quiet, has arrived before the stop, so
  the 250 ms capture continues past the release with nothing left to hear: a
  clipped last word (LAC-9298) cannot show up here, and the fix for it cannot
  move a row either way. Each run still pays the 250 ms.
- Pauses in the mid-sentence clips are inserted, so they are cleaner than a
  real hesitation.
- The optional grammar pass (Apple Intelligence) is not run; CI cannot run it.
- Whisper decodes on the CPU here. The app uses the GPU for the larger models,
  which can differ by a word.

Clips are from LibriSpeech (CC BY 4.0), Lingua Libre and Wikimedia Commons
(CC0 and public domain); see the
[clip notes](../tauri-plugin-voice-transcription/tests/dictation/README.md).
The idea of scoring on a fixed set comes from Orca and whisper-flow; no code was
taken from either.
