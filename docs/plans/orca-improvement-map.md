# Orca improvement map for Juno (2026-11-30)

**One line:** 263 improvements read out of Orca and four dictation projects. 171 change behaviour with no new setting, 6 add one visible control, 45 sit behind the Advanced toggle or the Beta switch, and 41 are skipped on purpose. Dictation accuracy has one dominant cause on Lacy's Mac, and it is the model in use, not the engine.

- Interactive view (private page, filters and search): https://claude.ai/artifact/LBJR9C6pFokHpkALxPeGs7
- Data: `docs/plans/orca-improvement-map.json`, one object per row. Read one row with `jq '.[] | select(.id=="V-08")' docs/plans/orca-improvement-map.json`.
- **Filed 2026-11-30, on Lacy's word ("yes to all three, file the do first rows").** The 38 do-first rows and the three approved decisions are in Paperclip: 30 new tickets under tracker LAC-9297 and dictation tracker LAC-6447, plus LAC-9296 filed earlier that day and three tickets that already existed. Six started that day and six more were released later that day; the rest wait in backlog in ship order. Ticket numbers are in the tables below and in the JSON (`ticket`).
- This replaces the ranked list in `docs/audits/open-source-port-map-2026-11-30.md`. The license gate and engine facts there still stand. Two corrections: words appearing as you speak are display only and Beta (V-33), per the 2026-10-09 rule that partials are never acted on; and Juno already has settings search, so that item shrinks to ranking, a match list and a focus shortcut (SH-01 to SH-07).

## 1. Why dictation misses words

**Finding.** Lacy's Juno has dictated on Whisper tiny.en since 2026-10-30. It is the least accurate model in the catalog and nothing on screen says so.

| Model | Words wrong, Orca bench (73 LibriSpeech clips) | Words wrong, transcribe.cpp test-clean |
|---|---|---|
| Whisper tiny (in use) | 13% | 5.72% |
| Parakeet 0.6B v2 (Juno's Balanced row) | 2.8% | 1.69% |
| Parakeet 110M (candidate built-in model, 135 MB) | not measured | 2.43% |

Evidence, read on zero on 2026-11-30:

```
~/Library/Application Support/com.juno.desktop/app_settings.json
  voice_transcription.stt_provider              = "whisper"
  voice_transcription.model_path                = "models/ggml-tiny.en.bin"
  voice_transcription.parakeet_download_declined = true
  voice_transcription.parakeet_model_dir        = "models/parakeet-ctc"   (that model was removed on 10-30)
  voice_transcription.below_recommended_since   = 1794250104             (2026-11-09 13:48)
  audio.dictation_dictionary                    = ["Juno"]

~/Library/Logs/Juno/juno-2026-11-27.log, -29, -30 (32 launches, installed app 0.8.308 and QA builds)
  [VoicePlugin] STT provider: whisper (saved: whisper, parakeet dir: .../models/parakeet-ctc, parakeet usable: false, parakeet supported by this build: true)
  [SharedWhisper] Loading Whisper model: 74.1MB on CPU
  [SttModels] Dictation has been on Fast for 20 days. Balanced is more accurate.

~/Library/Application Support/com.juno.desktop/models/
  ggml-tiny.en.bin   74.1 MB   in use
  ggml-large-v3.bin  2951.7 MB downloaded 2026-10-23, never used
  (no parakeet-tdt directory: the recommended model was never downloaded)
```

Why it stayed broken: LAC-6448 closed on 2026-11-11 after PR #930. That fix stops a new install falling onto tiny.en and adds the notice line. It does not repair a computer already in the state. `should_offer_recommended` never offers again once `parakeet_download_declined` is set, `honour_saved_model` keeps the saved tiny.en, the notice shows only inside Settings > Models, and Download there passes `activate: false`, so a second press on Use is needed.

**Fix on Lacy's Mac now:** Settings > Models, press Download on Balanced, then press Use. 661 MB.

### Fixes, in order

| # | Fix | Rows | Effort | Notes |
|---|---|---|---|---|
| 1 | Juno moves people to the recommended model by itself; Download also switches | V-08 | S | LAC-9296, started |
| 2 | Decode a short dictation once, whole; cut only past about 40 s | V-26 | M | LAC-6492, guidance added; PR #1047 has two failing checks |
| 3 | Keep recording 250 ms after release | V-19 | S | LAC-9298, started |
| 4 | Score accuracy on fixed clips for every change | V-32 | M | LAC-9299, started. Also lets dictation fixes be checked without Lacy at a microphone |
| 5 | Real-word guard for the dictionary, thinking sounds removed, silence never typed | V-37, V-39, V-29 | S each | LAC-9301, started. Silence fix is PR #873, waiting on a microphone test by Lacy (LAC-5290) |
| 6 | Engine swap, better built-in model, recommended model on the graphics chip | V-01, V-02, V-03 | L + S + S | Approved 11-30. LAC-9302, blocked on LAC-9299 and LAC-6492 |
| 7 | Dictionary handed to the decoder | V-27, V-30 | M | Needs V-01 for Parakeet |
| 8 | Pauses found by voice detection | V-28 | M | Needs V-01 |
| 9 | Spacing and capitals fit where the text lands | V-35 | M | Teardown item D5 |
| 10 | Learn a word when the person corrects it | V-36 | M | Beta. Accessibility change events, no polling |

One lead, not a finding: 3 of 8 `[CaptureTiming]` lines show more than half a second from press to first sample (worst 2416 ms). Those logs mix QA builds with the installed app, so it belongs with LAC-5281.

### What each project adds

| Project | License | Worth taking | Rows |
|---|---|---|---|
| OpenWhispr | MIT | Dictionary words boosted inside the Parakeet decoder with the bonus measured per model (`src/utils/sherpaHotwords.js`). Learning from corrections (`src/utils/correctionLearner.js`). Guard against Whisper reciting its prompt. Whisper's own no-speech rule. Cuts at the quietest stretch. | V-27, V-36, V-30, V-29, V-26 |
| whisper-flow | MIT | Commit a word only when two passes agree, carry 200 characters of context, a word-error and latency benchmark. Its default model is tiny.en, so its accuracy is not a reference. | V-33, V-32 |
| Handy | MIT | Clips of 40 s or less in one run, voice detection with smoothing, extra recording buffer after release, thinking sounds removed by default, engine in its own process. | V-26, V-28, V-19, V-39, V-15 |
| transcribe.cpp | MIT | The engine under Orca and Handy: vocabulary inside the decoder (`docs/prompting.md`), measured error table per model, committed and tentative text, end-of-turn model. | V-01, V-27, V-02, V-33, V-34 |

## 2. The only 6 new controls

Everything else changes behaviour with no setting, or sits behind the Advanced toggle or the Beta switch Juno already has.

| Row | Control | Why it earns a place |
|---|---|---|
| V-04 | Language | One control, defaulting to the computer's language. English speakers never touch it. |
| V-21 | Test microphone | It is an action, and the first thing a person with a bad mic needs. |
| SH-38 | Send diagnostics | An action: one 'Send diagnostics' button; only the person can start it. |
| SH-48 | Share anonymous usage data | Genuine personal choice; one switch with default on in Privacy. |
| AG-47 | Let other AI tools use Juno | It is an action ('Let other AI tools use Juno'), shown only when one is detected. |
| AG-48 | What Juno remembers | One list under Memory with delete; people diverge on what to keep. |

## 3. Decisions, approved by Lacy on 2026-11-30

1. **Language instead of tiers (V-04). Approved, LAC-9303.** With the new engine, Balanced is both the fastest and the most accurate English model, so Fast / Balanced / Most accurate stops being a real choice. The plain view asks which language you speak and the model follows. This replaces the 2026-09-22 decision to show three tier rows. Waits for the engine ticket.
2. **A better built-in model (V-02). Approved, part of LAC-9302.** Bundling Parakeet 110M instead of tiny.en lifts the floor from 5.72% to 2.43% word errors and adds about 60 MB to the download.
3. **Engine swap (V-01). Approved, LAC-9302.** Large, CI-built, and it unlocks 14 other rows. Blocked on the accuracy bench (LAC-9299) and on LAC-6492, whose PR #1047 edits the same files. PR #873 under LAC-3738 merges or closes first too.

## 4. Do first (38 rows)

Rows a person would feel daily that take three days or less.

| ID | What the person gets | Shows as | Juno today | Size | Ticket | State on 2026-11-30 |
|---|---|---|---|---|---|---|
| V-08 | Juno moves you to the recommended model by itself | Invisible | Missing | S | LAC-9296 | Started 30 November |
| V-10 | Model downloads are verified, so a blocked network cannot save a broken file | Invisible | Partial | S | LAC-9300 | Filed, waiting its turn |
| V-19 | The last word is never clipped | Invisible | Missing | S | LAC-9298 | Started 30 November |
| V-26 | Short dictations are decoded once, whole | Invisible | Partial | M | LAC-6492 | Existing ticket, guidance added 30 November |
| V-29 | Silence is never typed as 'Thank you' | Invisible | Partial | S | LAC-3738 | Fix is built. Waiting on a microphone test by Lacy, LAC-5290 |
| V-32 | Accuracy is measured on every change | Invisible | Missing | M | LAC-9299 | Started 30 November |
| V-37 | A dictionary word never replaces a real word | Invisible | Partial | S | LAC-9301 | Started 30 November |
| V-39 | 'Um' and 'uh' are removed | Invisible | Missing | S | LAC-9301 | Started 30 November |
| CU-05 | Refuse background actions that would open a menu or dialog over you | Invisible | Missing | M | LAC-9309 | Filed, waiting its turn |
| CU-11 | Scroll an off-screen element into view once, then click it | Invisible | Missing | M | LAC-9304 | Filed, waiting its turn |
| CU-12 | Hit-test the click point so a covered control is never clicked | Invisible | Partial | M | LAC-9304 | Filed, waiting its turn |
| CU-19 | Read back typed text and report landed, mismatch or unsure | Invisible | Partial | M | LAC-9305 | Filed, waiting its turn |
| CU-23 | Tell the agent exactly how sure each action result is | Invisible | Partial | M | LAC-9305 | Filed, waiting its turn |
| CU-25 | Keep an element's number the same across snapshots | Invisible | Missing | M | LAC-9306 | Started 30 November, second batch |
| CU-26 | Send only what changed after an action | Invisible | Missing | M | LAC-9306 | Started 30 November, second batch |
| CU-29 | Wait for a change instead of sleeping | Invisible | Missing | M | LAC-9307 | Filed, waiting its turn |
| CU-30 | Skip empty wrapper groups in the tree sent to the model | Invisible | Missing | M | LAC-9308 | Started 30 November, second batch |
| CU-32 | Collapse a browser's open tabs to the active one | Invisible | Missing | S | LAC-9308 | Started 30 November, second batch |
| CU-38 | Tell a locked screen apart from a missing permission | Invisible | Missing | S | LAC-9311 | Filed, waiting its turn |
| CU-40 | Key chords that quit, log out, lock or force quit ask first | Invisible | Missing | S | LAC-9312 | Filed, waiting its turn |
| CU-44 | Launch apps without bringing them forward, and leave running ones alone | Invisible | Missing | M | LAC-9310 | Filed, waiting its turn |
| SH-16 | Tell me when a background task finishes or needs me | Invisible | Partial | M | LAC-9313 | Filed, waiting its turn |
| SH-24 | Getting-started checklist that ticks itself from real use | Beta | Missing | M | LAC-9314 | Filed, waiting its turn |
| SH-35 | A broken panel shows a small fallback, not a white screen | Invisible | Partial | S | LAC-9315 | Started 30 November |
| SH-36 | Panic hook and an 'ended unexpectedly' marker for the next launch | Invisible | Missing | S | LAC-9316 | Started 30 November, second batch |
| SH-41 | Repair after sleep: re-check mic, hotkey and connection on wake | Invisible | Missing | M | LAC-9317 | Filed, waiting its turn |
| SH-43 | Only one Juno runs; a second launch brings the first forward | Invisible | Partial | S | LAC-9318 | Started 30 November |
| SH-48 | One plain switch: share anonymous usage data | New control | Partial | S | LAC-7620 | Fix is built. Waiting on LAC-8594, about ten minutes of Lacy's time |
| CH-01 | Type your next message while Juno is still working; it waits and sends after | Invisible | Missing | M | LAC-9319 | Started 30 November |
| CH-15 | A 'New' line marks what arrived while you were away | Invisible | Missing | M | LAC-9320 | Filed, waiting its turn |
| CH-20 | Your half-typed message survives closing, switching chats and restarts | Invisible | Partial | M | LAC-9321 | Started 30 November, second batch |
| CH-42 | Search across all past chats | Invisible | Missing | M | LAC-9322 | Filed, waiting its turn |
| AG-02 | When the plan runs out, say when it resets, not an error | Invisible | Partial | M | LAC-9323 | Filed, waiting its turn |
| AG-09 | One button to sign back in when the AI tool is signed out | Invisible | Partial | M | LAC-9324 | Filed, waiting its turn |
| AG-11 | Offer to install the AI tool when it is missing | Invisible | Partial | M | LAC-9324 | Filed, waiting its turn |
| AG-30 | Start from a ready-made automation instead of a blank form | Invisible | Missing | S | LAC-9325 | Filed, waiting its turn |
| AG-31 | Skip a run that is too late after the computer was asleep | Invisible | Partial | S | LAC-9326 | Started 30 November, second batch |
| AG-48 | Let the person see and edit what Juno remembers | New control | Missing | M | LAC-9327 | Started 30 November, second batch |

How the rest get released: when a map ticket reaches review or done, its owner's next one moves to todo. At most two active per engineer and three waiting on Lacy's QA. The order is in tracker LAC-9297.

## 5. The full map

Size is effort then how often a person would feel it (3 is daily). Wave is ship order, 0 for skipped. The JSON holds what Orca does, the Juno evidence, the reason for the placement and every source path.

### Voice (50)

#### Engine

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| V-01 | One speech engine runs every model, on every computer Juno supports | Invisible | Missing | L3 | 2 | LAC-9302 | `orca:src/main/speech/stt-transcribe-cpp-recognizer.ts` |
| V-02 | The built-in model is good, not a last resort | Invisible | Missing | S3 | 2 | LAC-9302 | `transcribe.cpp:docs/models/parakeet.md` |
| V-03 | The recommended model gets more accurate and uses the graphics chip | Invisible | Partial | S2 | 2 | LAC-9302 | `transcribe.cpp:docs/models/parakeet.md` |
| V-04 | Pick a language, never a model | New control | Missing | M2 | 2 | LAC-9303 | `orca:src/renderer/src/components/settings/voice/VoiceDictationLanguageSetting.tsx` |
| V-05 | What a model can do is read from the model file | Invisible | Missing | S1 | 2 |  | `transcribe.cpp:bindings/rust/transcribe-cpp-types/src/model.rs` |
| V-06 | Quality labels come from measured error rates | Advanced | Partial | S1 | 2 |  | `orca:src/main/speech/speech-model-error-rates.ts` |
| V-07 | Older Intel Macs and Windows get the same models | Invisible | Partial | M2 | 2 |  | `orca:src/shared/speech/native-recognizer/speech-recognizer-package.ts` |

#### Models

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| V-08 | Juno moves you to the recommended model by itself | Invisible | Missing | S3 | 1 | LAC-9296 | `orca:src/renderer/src/components/settings/voice/VoiceSpeechModelRow.tsx` |
| V-09 | If a model is missing when you press the key, the pill offers it right there | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/dictation/DictationSetupPill.tsx` |
| V-10 | Model downloads are verified, so a blocked network cannot save a broken file | Invisible | Partial | S2 | 1 | LAC-9300 | `orca:src/main/speech/model-download-catalog.ts` |
| V-11 | Downloads survive expired links and stalled connections | Invisible | Partial | S1 | 2 |  | `orca:src/main/speech/speech-model-download-transport.ts` |
| V-12 | A model that needs replacing says so on the next press | Invisible | Missing | S2 | 2 |  | `orca:src/renderer/src/components/dictation/speech-model-update-check.ts` |
| V-13 | The model leaves memory when you stop dictating for a while | Advanced | Missing | M2 | 2 |  | `orca:src/shared/speech/models/voice-model-unload.ts` |
| V-14 | Model list basics: progress, cancel, delete, one active row | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/settings/voice/VoiceSpeechModelRow.tsx` |

#### Reliability

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| V-15 | A speech engine crash never takes Juno down | Invisible | Missing | L2 | 2 |  | `orca:src/main/speech/stt-worker-utility-process.ts` |
| V-16 | Graphics trouble heals itself | Invisible | Missing | M2 | 2 |  | `orca:src/main/speech/stt-worker-cpu-fallback.ts` |
| V-17 | A slow computer stops cutting and decodes once at the end | Invisible | Missing | S1 | 2 |  | `orca:src/main/speech/stt-transcribe-cpp-recognizer.ts` |
| V-18 | Decode threads match the fast cores | Invisible | Partial | S1 | 2 |  | `orca:src/main/speech/stt-transcribe-cpp-recognizer.ts` |

#### Capture

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| V-19 | The last word is never clipped | Invisible | Missing | S3 | 1 | LAC-9298 | `orca:src/renderer/src/components/dictation/use-audio-capture-stop-tail.ts` |
| V-20 | Nothing you say is lost while the model is still loading | Invisible | Partial | S2 | 2 |  | `orca:src/renderer/src/components/dictation/use-audio-capture.ts` |
| V-21 | Test your microphone and hear what Juno heard | New control | Missing | M2 | 3 |  | `orca:src/renderer/src/components/settings/voice/VoiceMicrophoneTestPanel.tsx` |
| V-22 | A too-loud microphone is visible | Invisible | Missing | S1 | 3 |  | `orca:src/shared/speech/dictation/dictation-audio-meter.ts` |
| V-23 | Switching to the built-in microphone when a Bluetooth headset is the input | Skipped | Missing | M2 | 0 |  | `openwhispr:src/helpers/microphoneSelection.js` |
| V-24 | Other sound can pause while you dictate | Advanced | Missing | S1 | 4 |  | `handy:src-tauri/src/settings.rs` |
| V-25 | Microphone choice survives real hardware | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/dictation/microphone-devices.ts` |

#### Accuracy

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| V-26 | Short dictations are decoded once, whole | Invisible | Partial | M3 | 1 | LAC-6492 | `handy:src-tauri/src/managers/transcription/policy.rs` |
| V-27 | Your words are given to the model, so names are heard right the first time | Invisible | Missing | M3 | 2 |  | `transcribe.cpp:docs/prompting.md` |
| V-28 | Pauses are found by voice detection, not loudness | Invisible | Missing | M2 | 2 |  | `orca:src/main/speech/stt-vad-pause-segmenter.ts` |
| V-29 | Silence is never typed as 'Thank you' | Invisible | Partial | S2 | 1 | LAC-3738 | `openwhispr:src/helpers/noSpeechSegments.js` |
| V-30 | A vocabulary prompt cannot leak into your text | Invisible | Missing | S1 | 2 |  | `openwhispr:src/utils/dictionaryEchoFilter.js` |
| V-31 | Punctuation, capitals and numbers are switches on the engine | Invisible | Missing | S2 | 2 |  | `transcribe.cpp:bindings/rust/transcribe-cpp-types/src/session.rs` |
| V-32 | Accuracy is measured on every change | Invisible | Missing | M3 | 1 | LAC-9299 | `orca:src/main/speech/speech-model-error-rates.ts` |
| V-33 | Words can appear as you speak, and the final text is still a full pass | Beta | Partial | M1 | 4 |  | `transcribe.cpp:bindings/rust/transcribe-cpp-types/src/streaming.rs` |
| V-34 | Hands-free listening knows when you finished a thought | Beta | Missing | M2 | 4 |  | `transcribe.cpp:bindings/rust/transcribe-cpp-types/src/turn.rs` |

#### Text

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| V-35 | Spacing and capitals fit the place the text lands | Invisible | Missing | M3 | 3 |  | `orca:src/shared/speech/dictation/dictation-transcript-spacing.ts` |
| V-36 | Juno learns a word when you correct it | Beta | Missing | M3 | 3 |  | `openwhispr:src/utils/correctionLearner.js` |
| V-37 | A dictionary word never replaces a real word | Invisible | Partial | S2 | 1 | LAC-9301 | `orca:src/shared/speech/dictation/dictation-near-miss.ts` |
| V-38 | Terms with symbols and several words are written your way | Invisible | Partial | S1 | 3 |  | `orca:src/shared/speech/dictation/dictation-term-spelling.ts` |
| V-39 | 'Um' and 'uh' are removed | Invisible | Missing | S2 | 1 | LAC-9301 | `orca:src/shared/speech/dictation/dictation-filler-words.ts` |
| V-40 | Say 'scratch that' to take back what you just said | Beta | Missing | S1 | 4 |  | `orca:src/shared/speech/dictation/dictation-cleanup.ts` |
| V-41 | Rewrite pass through the person's own AI with a consent step | Skipped | Has | M1 | 0 |  | `orca:src/main/speech/dictation-cleanup-service.ts` |
| V-42 | Saved phrases expanded by voice | Skipped | Missing | M1 | 0 |  | `openwhispr:src/utils/snippets.ts` |

#### Using it

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| V-43 | A forgotten microphone closes itself | Advanced | Missing | S2 | 3 |  | `orca:src/shared/speech/dictation/dictation-silence-stop.ts` |
| V-44 | A failed dictation can be retried without saying it again | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/dictation/dictation-kept-recording.ts` |
| V-45 | Send waits for your last words | Invisible | Missing | S2 | 3 |  | `orca:src/renderer/src/components/dictation/use-dictation-queued-send.ts` |
| V-46 | The busy indicator only appears when you would notice the wait | Invisible | Partial | S1 | 3 |  | `orca:src/renderer/src/components/dictation/DictationIndicator.tsx` |
| V-47 | The Voice pane says the one next step | Invisible | Partial | S1 | 3 |  | `orca:src/renderer/src/components/settings/voice/VoiceDictationSettings.tsx` |
| V-48 | Dictation says so when a password field blocks typing | Invisible | Missing | S1 | 3 |  | `handy:src-tauri/src/secure_input.rs` |
| V-49 | One key that both taps and holds | Skipped | Has | S1 | 0 |  | `orca:src/shared/speech/dictation/dictation-shortcut-mode.ts` |

#### Cloud

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| V-50 | Use any cloud transcription service | Advanced | Missing | M1 | 4 |  | `orca:src/main/speech/openai-transcription-client.ts` |

### Computer use (50)

#### Background input

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CU-01 | Detect after the fact that an action stole the front app | Invisible | Missing | S2 | 2 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/ForegroundDelivery.swift` |
| CU-02 | WebKit first click lands even when its window is not key | Invisible | Partial | S2 | 2 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/BackgroundInputTransport.swift` |
| CU-03 | Pace mouse down and up so the window server does not drop the release | Invisible | Partial | S1 | 3 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/SyntheticMouseClickDelivery.swift` |
| CU-04 | Put your mouse pointer back, without freezing it | Invisible | Partial | S2 | 2 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOS/main.swift` |
| CU-05 | Refuse background actions that would open a menu or dialog over you | Invisible | Missing | M3 | 1 | LAC-9309 | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/ForegroundEffect.swift` |
| CU-06 | Windows: write text, scroll and select without taking focus | Invisible | Missing | L2 | 3 |  | `orca:native/computer-use-windows/runtime.ps1` |
| CU-07 | Windows: keys only when the target is really in front | Invisible | Partial | S2 | 2 |  | `orca:native/computer-use-windows/runtime.ps1` |
| CU-08 | Windows: raise a window that refuses to come forward | Invisible | Partial | M2 | 3 |  | `orca:native/computer-use-windows/runtime.ps1` |
| CU-09 | Windows: screenshot a covered window from the window itself | Invisible | Partial | M2 | 3 |  | `orca:native/computer-use-windows/runtime.ps1` |

#### Actionability

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CU-10 | Check the element is enabled before clicking, briefly waiting for it | Invisible | Missing | S2 | 2 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/ElementActionability.swift` |
| CU-11 | Scroll an off-screen element into view once, then click it | Invisible | Missing | M3 | 1 | LAC-9304 | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/ElementActionability.swift` |
| CU-12 | Hit-test the click point so a covered control is never clicked | Invisible | Partial | M3 | 1 | LAC-9304 | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/ElementActionability.swift` |
| CU-13 | Re-read stale element frames before a pointer click | Invisible | Partial | S1 | 3 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOS/main.swift` |
| CU-14 | Refuse an element index once its window changed | Invisible | Missing | S2 | 2 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/ComputerSnapshotCachePolicy.swift` |
| CU-15 | Row clicks select the row without changing a neighbour | Invisible | Missing | M2 | 3 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/RowSelectionClick.swift` |
| CU-16 | Do not re-run an action after a delivered press went unanswered | Invisible | Missing | S2 | 2 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOS/main.swift` |
| CU-17 | Bound every accessibility read so a hung app cannot freeze the agent | Invisible | Partial | S2 | 2 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOS/main.swift` |
| CU-18 | Exact custom action names win over built-in ones | Invisible | Missing | S1 | 3 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOS/main.swift` |

#### Verification

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CU-19 | Read back typed text and report landed, mismatch or unsure | Invisible | Partial | M3 | 1 | LAC-9305 | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/TextInsertionReadback.swift` |
| CU-20 | Treat no-break spaces as spaces when reading text back | Invisible | Missing | S1 | 3 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/TextInsertionReadback.swift` |
| CU-21 | Skip AX value writes on Chromium; type like a person would | Invisible | Partial | S2 | 2 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOS/main.swift` |
| CU-22 | Verify value writes for pickers, sliders and scrolls with a read-back | Invisible | Partial | M2 | 3 |  | `orca:native/computer-use-windows/runtime.ps1` |
| CU-23 | Tell the agent exactly how sure each action result is | Invisible | Partial | M3 | 1 | LAC-9305 | `orca:skill-guides/orca-computer-use.md` |
| CU-24 | Do not copy secrets into tool results or transcripts | Invisible | Partial | S2 | 2 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOS/main.swift` |

#### Stable references

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CU-25 | Keep an element's number the same across snapshots | Invisible | Missing | M3 | 1 | LAC-9306 | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/StableElementIndexes.swift` |
| CU-26 | Send only what changed after an action | Invisible | Missing | M3 | 1 | LAC-9306 | `orca:src/main/computer/computer-snapshot-tree-diff.ts` |
| CU-27 | Read just one subtree of a big window | Invisible | Partial | M2 | 3 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOS/main.swift` |
| CU-28 | Find one control with a text query instead of reading everything | Invisible | Missing | S2 | 2 |  | `orca:skill-guides/orca-computer-use.md` |
| CU-29 | Wait for a change instead of sleeping | Invisible | Missing | M3 | 1 | LAC-9307 | `orca:skill-guides/orca-computer-use.md` |

#### Tree rendering

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CU-30 | Skip empty wrapper groups in the tree sent to the model | Invisible | Missing | M3 | 1 | LAC-9308 | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/SnapshotRendering.swift` |
| CU-31 | Collapse links, menu bar items and compact controls to one line | Invisible | Missing | S2 | 2 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/SnapshotRendering.swift` |
| CU-32 | Collapse a browser's open tabs to the active one | Invisible | Missing | S3 | 1 | LAC-9308 | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/SnapshotRendering.swift` |
| CU-33 | Describe roles in English whatever the person's language | Invisible | Missing | S2 | 2 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/StandardRoleDescriptions.swift` |
| CU-34 | Wake Chromium and Electron accessibility, re-asking now and then | Invisible | Partial | S2 | 2 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOS/main.swift` |
| CU-35 | Shrink screenshots to a size cap, never black corners | Invisible | Partial | S2 | 2 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/ScreenshotEncoding.swift` |
| CU-36 | See minimized, hidden and other-Space windows | Invisible | Missing | L2 | 3 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/WindowSpaces.swift` |

#### Permissions

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CU-37 | Notice a permission grant without restarting | Invisible | Partial | M2 | 3 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/PermissionTrustSettling.swift` |
| CU-38 | Tell a locked screen apart from a missing permission | Invisible | Missing | S3 | 1 | LAC-9311 | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/SessionLockProbe.swift` |
| CU-39 | A drag helper floats beside System Settings | Invisible | Partial | L3 | 2 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOS/main.swift` |

#### Safety

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CU-40 | Key chords that quit, log out, lock or force quit ask first | Invisible | Missing | S3 | 1 | LAC-9312 | `orca:src/main/computer/action-contracts/computer-blocked-key-combos.ts` |
| CU-41 | Check the right window has focus before sending keys | Invisible | Partial | S2 | 2 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/KeyboardInputSafety.swift` |
| CU-42 | Never send modifier-down and modifier-up around a click | Invisible | Partial | S1 | 3 |  | `orca:skill-guides/orca-computer-use.md` |
| CU-43 | Drags that start on a menu are refused before mouse-down | Invisible | Missing | S1 | 3 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOS/main.swift` |
| CU-44 | Launch apps without bringing them forward, and leave running ones alone | Invisible | Missing | M3 | 1 | LAC-9310 | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOS/main.swift` |

#### Agent contract

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CU-45 | Teach agents when to use the screen last and the foreground never | Invisible | Partial | S2 | 2 |  | `orca:skill-guides/orca-computer-use.md` |
| CU-46 | One capabilities call tells the agent what this computer can do | Invisible | Missing | S2 | 2 |  | `orca:skill-guides/orca-computer-use.md` |

#### Already covered

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CU-47 | Background clicks, front-app restore, Windows BM_CLICK and UIPI checks | Skipped | Has | S1 | 0 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/BackgroundInputTransport.swift` |
| CU-48 | Text write verification, no-op click detection, clipboard guard, SwiftUI names | Skipped | Has | S1 | 0 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/TextInsertionReadback.swift` |
| CU-49 | Quiet runtime, one ask at the moment of need, English permission copy | Skipped | Partial | S1 | 0 |  | `orca:native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/PermissionWindowCopy.swift` |

#### Orca-only

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CU-50 | Terminal TCC prompt watch, team policy switch, socket sidecar ownership | Skipped | Missing | S1 | 0 |  | `orca:src/main/macos-permissions/macos-tcc-prompt-watch.ts` |

### Settings and shell (56)

#### Settings search

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| SH-01 | Best match comes first when searching settings | Invisible | Partial | S2 | 2 |  | `orca:src/renderer/src/components/settings/search/settings-search.ts` |
| SH-02 | A list of matches to pick from, not just a jump | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/settings/navigation/SettingsSidebarSearch.tsx` |
| SH-03 | Search ignores accents and odd capitalisation, and caps huge pasted text | Invisible | Partial | S1 | 3 |  | `orca:src/renderer/src/components/settings/search/settings-search.ts` |
| SH-04 | Pressing the search shortcut focuses search; empty box shows the key caps | Invisible | Missing | S2 | 2 |  | `orca:src/renderer/src/components/settings/navigation/SettingsSidebarSearch.tsx` |
| SH-05 | Empty search says what was typed and offers one-click clear | Invisible | Partial | S1 | 3 |  | `orca:src/renderer/src/components/settings/navigation/SettingsSidebarSearch.tsx` |
| SH-06 | Every settings row registers its own search entry next to its UI | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/settings/section-layout/SearchableSetting.tsx` |
| SH-07 | Deep link waits for late rows, gives up politely, stops if you click | Invisible | Partial | S1 | 3 |  | `orca:src/renderer/src/components/settings/navigation/settings-deep-link-target-watcher.ts` |

#### Form controls and layout

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| SH-08 | Long lists inside a card scroll with a half-row peek | Invisible | Missing | S1 | 3 |  | `orca:src/renderer/src/components/settings/section-layout/SettingsGroup.tsx` |

#### Shortcuts

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| SH-09 | Edit shortcuts in a plain keybindings file, never overwritten when unreadable | Advanced | Partial | M1 | 4 |  | `orca:src/main/keybindings/keybinding-file.ts` |
| SH-10 | Shortcut caps follow the keyboard layout in use | Invisible | Missing | M1 | 4 |  | `orca:native/keyboard-layout-macos/main.swift` |
| SH-11 | Menu shortcuts survive dead-key keyboard layouts | Invisible | Missing | M1 | 4 |  | `orca:native/macos-menu-dead-key/README.md` |

#### Appearance and shell

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| SH-12 | Text size for the whole interface | Advanced | Missing | M1 | 4 |  | `orca:src/renderer/src/components/settings/appearance/UIZoomControl.tsx` |
| SH-13 | Follow the system's Reduce Transparency and Reduce Motion automatically | Invisible | Partial | S2 | 2 |  | `orca:src/renderer/src/components/settings/appearance/ReduceVisualEffectsSetting.tsx` |
| SH-14 | Choose the app icon | Advanced | Missing | M1 | 4 |  | `orca:src/renderer/src/components/settings/appearance/AppIconSelector.tsx` |
| SH-15 | The interface follows your system language | Invisible | Missing | L2 | 3 |  | `orca:src/renderer/src/components/settings/appearance/AppearanceLanguageSetting.tsx` |

#### Notifications

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| SH-16 | Tell me when a background task finishes or needs me | Invisible | Partial | M3 | 1 | LAC-9313 | `orca:src/renderer/src/components/settings/notifications/NotificationsPane.tsx` |
| SH-17 | No banner when you are already looking at the result | Invisible | Partial | S2 | 2 | LAC-9313 | `orca:src/main/notifications/notification-delivery-service.ts` |
| SH-18 | Don't repeat a notification you already read | Invisible | Missing | M2 | 3 |  | `orca:src/main/notifications/notification-delivery-service.ts` |
| SH-19 | In-app card when macOS notifications are blocked | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/settings/notifications/NotificationsPane.tsx` |
| SH-20 | Stay quiet while macOS Focus is on | Beta | Missing | M1 | 4 |  | `orca:src/main/notifications/macos-focus-state.ts` |

#### First run

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| SH-21 | Closing onboarding midway resumes at the next unfinished step | Invisible | Partial | S2 | 2 |  | `orca:src/shared/onboarding/onboarding-state-types.ts` |
| SH-22 | Preflight card names what is missing and offers one fix | Invisible | Partial | S2 | 2 |  | `orca:src/renderer/src/components/onboarding/landing/landing-preflight-issues.ts` |
| SH-23 | Theme step with a live look carousel and 'change any time' | Invisible | Partial | M1 | 4 |  | `orca:src/renderer/src/components/onboarding/ThemeStep.tsx` |

#### Teaching

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| SH-24 | Getting-started checklist that ticks itself from real use | Beta | Missing | M3 | 1 | LAC-9314 | `orca:src/renderer/src/components/setup-guide/SetupGuideSidebarEntry.tsx` |
| SH-25 | Tip cards: unseen first, auto-completed when you use the feature | Beta | Missing | M2 | 4 |  | `orca:src/shared/feature-education/feature-tips.ts` |
| SH-26 | Spotlight tours that start only when their target is visible | Beta | Missing | L2 | 4 |  | `orca:src/renderer/src/components/contextual-tours/contextual-tour-gate.ts` |
| SH-27 | Get to know Juno: a replayable tour from the menu | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/feature-wall/FeatureWallModal.tsx` |
| SH-28 | Quiet period after launch, snooze on close, weekly cap for suggestions | Invisible | Missing | M2 | 3 |  | `orca:src/renderer/src/components/perf-notices/perf-notice-ledger.ts` |
| SH-29 | Ask for a star or review only at a win, backing off when dismissed | Beta | Missing | M1 | 4 |  | `orca:src/main/star-nag/service.ts` |

#### Updates

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| SH-31 | Tell people whose computer is too old that a newer Juno exists | Invisible | Missing | M2 | 3 |  | `orca:src/main/updater/releases/updater-system-requirement.ts` |
| SH-32 | A short what's-new line after Juno updates | Invisible | Missing | S1 | 3 |  | `orca:src/main/updater/nudges/nudge-campaign.ts` |

#### Reliability

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| SH-33 | Keep a copy of a file that could not be read, then start clean | Invisible | Partial | S2 | 2 |  | `orca:src/main/persistence/profile-state/recovery/profile-state-database-quarantine.ts` |
| SH-34 | A window that keeps crashing stops reloading and offers one way out | Invisible | Partial | S1 | 3 |  | `orca:src/main/crash-reporting/recovery/renderer-recovery-circuit-breaker.ts` |
| SH-35 | A broken panel shows a small fallback, not a white screen | Invisible | Partial | S3 | 1 | LAC-9315 | `orca:src/renderer/src/components/error-boundaries/RecoverableRenderErrorBoundary.tsx` |
| SH-36 | Panic hook and an 'ended unexpectedly' marker for the next launch | Invisible | Missing | S3 | 1 | LAC-9316 | `orca:src/main/crash-reporting/breadcrumbs/durable-crash-breadcrumb.ts` |
| SH-37 | Native crash dumps with a signature, sent only if sharing is on | Invisible | Missing | L2 | 3 |  | `orca:src/main/crash-reporting/minidumps/minidump-crash-signature.ts` |
| SH-38 | Send diagnostics to support: review the file first, get a reference ID | New control | Partial | M2 | 3 |  | `orca:src/renderer/src/components/settings/privacy/PrivacyDiagnosticsSection.tsx` |
| SH-39 | Detect that the app froze and keep the evidence | Beta | Missing | L1 | 4 |  | `orca:src/main/hang-watchdog/hang-stall-tier.ts` |
| SH-40 | Low disk space notice with a one-click clean up | Invisible | Missing | M2 | 3 |  | `orca:src/renderer/src/components/perf-notices/perf-notice-rules.ts` |
| SH-41 | Repair after sleep: re-check mic, hotkey and connection on wake | Invisible | Missing | M3 | 1 | LAC-9317 | `orca:src/main/power/system-resume-broadcast.ts` |
| SH-42 | Keep the computer awake only while a task runs | Invisible | Missing | M2 | 3 |  | `orca:src/main/power/agent-awake-service.ts` |
| SH-43 | Only one Juno runs; a second launch brings the first forward | Invisible | Partial | S3 | 1 | LAC-9318 | `orca:src/main/startup/main-process-preflight.ts` |
| SH-44 | Quit never hangs: teardown has a deadline | Invisible | Partial | S2 | 2 |  | `orca:src/main/startup/quit/quit-teardown-deadline.ts` |
| SH-45 | Remote switch to turn a bad feature off without a release | Invisible | Missing | M2 | 3 |  | `orca:src/main/updater/rollout/rollout-flags.ts` |
| SH-46 | Proxy and compatibility settings for restrictive networks | Advanced | Missing | M1 | 4 |  | `orca:src/renderer/src/components/settings/advanced/network/` |
| SH-47 | Remove what Juno added outside its own folder | Advanced | Missing | M1 | 4 |  | `orca:src/renderer/src/components/settings/advanced/uninstall/OrcaUninstallSection.tsx` |

#### Privacy and telemetry

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| SH-48 | One plain switch: share anonymous usage data | New control | Partial | S3 | 1 | LAC-7620 | `orca:src/renderer/src/components/settings/privacy/PrivacyPane.tsx` |
| SH-49 | Environment overrides never change the saved choice | Invisible | Missing | S1 | 3 |  | `orca:src/main/telemetry/consent.ts` |
| SH-50 | Burst caps, sampling and error classes instead of raw messages | Invisible | Missing | S2 | 2 |  | `orca:src/main/telemetry/burst-cap.ts` |
| SH-51 | First-run privacy step with the switch visible | Invisible | Partial | S2 | 2 |  | `orca:src/main/telemetry/consent.ts` |

#### Skipped

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| SH-52 | Settings shell pieces Juno already has: highlight, row primitives, collapsibles, badges, appearance | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/settings/section-layout/settings-target-highlight.ts` |
| SH-53 | Settings conventions that conflict with Juno rules: disabled tooltips, leave guard, debounce | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/settings/form-controls/SettingsDisabledControlTooltip.tsx` |
| SH-54 | Notification extras Juno already has or does not need | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/settings/notifications/NotificationSoundSection.tsx` |
| SH-55 | Onboarding prompts Juno should not copy: skip confirmation, language offer, don't-ask-again | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/onboarding/OnboardingSkipConfirmationDialog.tsx` |
| SH-56 | Update behaviours Juno already has: release delay, install on quit, channels, package recovery | Skipped | Has | S1 | 0 |  | `orca:src/main/updater/releases/updater-release-delay.ts` |
| SH-57 | Reliability pieces Juno has or that are Electron, terminal or coding specific | Skipped | Has | S1 | 0 |  | `orca:src/main/persistence/atomic-snapshot-writer.ts` |

### Chat (50)

#### Queueing and stopping

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CH-01 | Type your next message while Juno is still working; it waits and sends after | Invisible | Missing | M3 | 1 | LAC-9319 | `orca:src/renderer/src/components/native-chat/queue/NativeChatQueuedMessageCard.tsx` |
| CH-02 | Send a queued message right now to steer the running task | Invisible | Missing | M2 | 3 |  | `orca:src/renderer/src/components/native-chat/composer/controls/use-native-chat-steer-chord-preview.ts` |
| CH-03 | Choose whether follow-ups queue or go straight into the running turn | Skipped | Missing | S1 | 0 |  | `orca:src/renderer/src/components/settings/chat/chat-behavior-search.ts` |
| CH-04 | Stop leaves your unsent text back in the message box | Invisible | Partial | S2 | 2 |  | `orca:src/renderer/src/components/native-chat/NativeChatStructuredSession.tsx` |
| CH-05 | Escape stops the running task from the message box | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/native-chat/conversation/turns/NativeChatWorkingStatus.tsx` |

#### Recovery

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CH-06 | Chats that were working when you quit pick up again on reopen | Invisible | Missing | L3 | 2 |  | `orca:src/renderer/src/components/native-chat/../native-chat-recovery/toast/native-chat-resume-toast-view.ts` |
| CH-07 | If resume cannot work, show one line and the one action that helps | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/native-chat-recovery/failures/native-chat-resume-failure-guidance.ts` |
| CH-08 | Update install mid-task is announced as 'interrupted by update', not a crash | Invisible | Missing | S1 | 3 |  | `orca:src/renderer/src/components/native-chat-recovery/toast/native-chat-resume-toast-view.ts` |
| CH-09 | Chat hidden while working returns where you left off, not at the end | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/native-chat/viewport/navigation/use-native-chat-reading-position.ts` |
| CH-10 | When a usage limit resets, the chat continues by itself | Beta | Missing | M2 | 4 |  | `orca:src/renderer/src/components/settings/chat/chat-behavior-search.ts` |
| CH-12 | Idle chats free their background agent but keep the conversation | Invisible | Partial | M1 | 4 |  | `orca:src/renderer/src/components/settings/chat/chat-behavior-search.ts` |

#### Scrolling

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CH-13 | Sending a message always jumps to the latest and follows the reply | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/native-chat/messages/actions/use-native-chat-reveal-latest.ts` |
| CH-14 | Reading older text is never yanked down by new streaming text | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/native-chat/viewport/scroll/native-chat-autoscroll.ts` |
| CH-15 | A 'New' line marks what arrived while you were away | Invisible | Missing | M3 | 1 | LAC-9320 | `orca:src/renderer/src/components/native-chat/viewport/new-rows/native-chat-new-rows-marker.ts` |
| CH-16 | Jump to the latest button shows only when the latest is out of sight | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/native-chat/viewport/scroll/native-chat-autoscroll.ts` |
| CH-17 | Long histories load older messages as you scroll up | Invisible | Partial | M1 | 4 |  | `orca:src/renderer/src/components/native-chat/viewport/history/use-native-chat-older-history-autoload.ts` |
| CH-18 | Jump between your own messages with a small outline rail | Skipped | Missing | M1 | 0 |  | `orca:src/renderer/src/components/native-chat/viewport/rail/NativeChatMessageRail.tsx` |
| CH-19 | Find text inside the current chat | Advanced | Missing | M1 | 4 |  | `orca:src/renderer/src/components/native-chat/viewport/find/NativeChatFindBar.tsx` |

#### Composer

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CH-20 | Your half-typed message survives closing, switching chats and restarts | Invisible | Partial | M3 | 1 | LAC-9321 | `orca:src/renderer/src/components/native-chat/drafts/native-chat-composer-draft-persistence.ts` |
| CH-21 | Pressing Up recalls your previous messages | Invisible | Missing | S2 | 2 |  | `orca:src/renderer/src/components/native-chat/drafts/native-chat-sent-prompt-history.ts` |
| CH-22 | Long pastes become a tidy 'Pasted text' chip instead of flooding the box | Invisible | Missing | M2 | 3 |  | `orca:src/renderer/src/components/native-chat/paste/native-chat-pasted-text-reference.ts` |
| CH-23 | Paste or drop images and files; they show as removable chips | Invisible | Partial | S2 | 2 |  | `orca:src/renderer/src/components/native-chat/attachments/chips/use-native-chat-composer-attachments.ts` |
| CH-24 | Wrong red squiggles gone: spellcheck and autocorrect on in the message box | Invisible | Missing | S2 | 2 |  | `orca:src/renderer/src/components/settings/chat/chat-behavior-search.ts` |
| CH-25 | Type / for skills and commands, @ for files or earlier chats | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/native-chat/composer/pickers/NativeChatComposerMenus.tsx` |
| CH-26 | Tab fills the box with Juno's guess at your next message | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/native-chat/composer/editor/native-chat-prompt-suggestion-accept.ts` |
| CH-27 | Enter sends, Shift+Enter adds a line, and IME composition is respected | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/native-chat/composer/editor/use-native-chat-composer-keydown.ts` |
| CH-28 | Dictate into the message box with a mic button | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/native-chat/composer/controls/NativeChatDictationButton.tsx` |
| CH-29 | The input explains why it is disabled: placeholder tells you what is possible | Invisible | Partial | S1 | 3 |  | `orca:src/renderer/src/components/native-chat/composer/controls/native-chat-composer-placeholder.ts` |

#### Message rendering

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CH-30 | Replies reveal smoothly as they stream, with code and tables intact | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/native-chat/markdown/NativeChatPacedMarkdown.tsx` |
| CH-31 | Code blocks get a language label, copy, and syntax colours | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/native-chat/markdown/code/NativeChatCodeBlock.tsx` |
| CH-32 | Thinking and tool steps fold into one quiet line per turn | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/native-chat/messages/reasoning/NativeChatReasoningDisclosure.tsx` |
| CH-33 | A visible 'working' row with elapsed time while Juno acts | Invisible | Partial | S2 | 2 |  | `orca:src/renderer/src/components/native-chat/conversation/turns/NativeChatWorkingStatus.tsx` |
| CH-34 | Errors read as one plain sentence with the next step | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/native-chat/messages/notices/NativeChatNoticeRow.tsx` |
| CH-35 | Copy any reply, or select text and add it to the next message | Invisible | Partial | M1 | 4 |  | `orca:src/renderer/src/components/native-chat/messages/actions/NativeChatCopyButton.tsx` |
| CH-36 | Click an image to open it large, copy or save it | Invisible | Partial | S2 | 2 |  | `orca:src/renderer/src/components/native-chat/media/images/NativeChatMarkdownImage.tsx` |

#### Inline visuals

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CH-37 | Charts, diagrams and mockups appear inside the reply, themed to the app | Beta | Partial | L1 | 4 |  | `orca:src/renderer/src/components/native-chat/media/visuals/NativeChatInlineVisual.tsx` |
| CH-38 | Frames never block dragging or leak keyboard into the reply | Skipped | Missing | S1 | 0 |  | `orca:src/renderer/src/components/native-chat/media/visuals/NativeChatVisualFrame.tsx` |

#### Links

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CH-39 | Hover a web link to see a small preview card | Beta | Missing | M1 | 4 |  | `orca:src/main/link-preview/link-preview-address-guard.ts` |
| CH-40 | Clicking a link or file path does the right thing, and missing files say so quietly | Invisible | Partial | S1 | 3 |  | `orca:src/renderer/src/components/native-chat/links/actions/native-chat-file-link-existence.ts` |

#### Naming and history

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CH-41 | Each chat gets a short name written from its first message | Invisible | Partial | M2 | 3 |  | `orca:src/main/native-chat/structured-chat-naming.ts` |
| CH-42 | Search across all past chats | Invisible | Missing | M3 | 1 | LAC-9322 | `orca:src/renderer/src/components/cmd-j/palette-results.ts` |
| CH-43 | Continue an old chat in a different agent or model with its context carried over | Advanced | Partial | L1 | 4 |  | `orca:src/renderer/src/components/agent-session-continuation/AgentSessionContinuationDialog.tsx` |
| CH-44 | Rewind or fork a chat from any message | Advanced | Missing | M1 | 4 |  | `orca:src/renderer/src/components/native-chat/messages/actions/NativeChatRewindAction.tsx` |
| CH-45 | Stale chats do not pile up: retention and one-tap delete with undo | Invisible | Partial | S2 | 2 |  | `orca:src/main/native-chat/retention/subscriber-live-text-cap.ts` |
| CH-46 | Chat names appear on the tab and in the session switcher, with a fork marker | Invisible | Partial | S1 | 3 |  | `orca:src/renderer/src/components/settings/chat/chat-naming-search.ts` |

#### Prompts and approvals

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CH-47 | Questions from the agent appear as a card with options, a free-text field and keyboard keys | Invisible | Partial | S2 | 2 |  | `orca:src/renderer/src/components/native-chat/prompts/NativeChatQuestionCard.tsx` |
| CH-48 | Permission asks as cards with per-chat mode | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/native-chat/prompts/NativeChatApprovalCard.tsx` |

#### Empty and error states

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CH-49 | A fresh chat shows a few starter ideas that fit what the person has set up | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/native-chat/prompts` |

#### Coding-only

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| CH-51 | Turn diffs, pull request lines, CI lines, branch and folder details, worktree chips | Skipped | Missing | S1 | 0 |  | `orca:src/renderer/src/components/native-chat/tools/diffs` |
| CH-52 | Terminal-backed chat paths, shell env, goals, plan chips, Slack mirrors, bots and webhooks | Skipped | Missing | S1 | 0 |  | `orca:src/renderer/src/components/native-chat/session/terminal` |

### Agents and automation (57)

#### Usage and limits

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| AG-01 | See how much of your AI plan is left and when it resets | Beta | Missing | L2 | 4 |  | `orca:src/renderer/src/components/status-bar/usage/UsageRosterPanel.tsx` |
| AG-02 | When the plan runs out, say when it resets, not an error | Invisible | Partial | M3 | 1 | LAC-9323 | `orca:src/renderer/src/components/native-chat/usage/NativeChatUsageLimitRow.tsx` |
| AG-04 | Show spend cap for work seats that have no 5-hour or weekly window | Advanced | Missing | S1 | 4 |  | `orca:src/main/rate-limits/providers/claude/claude-usage-credits.ts` |
| AG-05 | See what each automation or chat cost in tokens and money | Advanced | Partial | M1 | 4 |  | `orca:src/main/claude-usage/usage-aggregation.ts` |

#### Accounts

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| AG-06 | Always show whose AI account Juno is using | Invisible | Partial | S2 | 2 |  | `orca:src/renderer/src/components/status-bar/accounts/ProviderIdentityCard.tsx` |
| AG-07 | Switch between two AI accounts without signing out | Advanced | Missing | L1 | 4 |  | `orca:src/renderer/src/components/status-bar/accounts/AccountSwitchList.tsx` |
| AG-08 | Add a second AI account from inside the app | Advanced | Missing | L1 | 4 |  | `orca:src/main/claude-accounts/sign-in/claude-login-session.ts` |
| AG-09 | One button to sign back in when the AI tool is signed out | Invisible | Partial | M3 | 1 | LAC-9324 | `orca:src/main/claude-accounts/sign-in/claude-sign-in-browser.ts` |
| AG-10 | Keep sign-in tokens in the system keychain, never plain files | Skipped | Has | S1 | 0 |  | `orca:src/main/credentials/encrypted-api-key-file-store.ts` |

#### Agent tools setup

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| AG-11 | Offer to install the AI tool when it is missing | Invisible | Partial | M3 | 1 | LAC-9324 | `orca:src/renderer/src/components/agent/AgentLaunchInstallPrompt.tsx` |
| AG-12 | Ship a private copy of the AI tool so nothing needs installing | Beta | Missing | L2 | 4 |  | `orca:src/main/managed-agent-cli/managed-agent-cli-registry.ts` |
| AG-13 | Update the AI tool when a feature needs a newer version | Invisible | Partial | M2 | 3 |  | `orca:src/main/agent-cli-update/agent-cli-model-requirements.ts` |
| AG-14 | Show a plain reason and a retry when an AI tool fails to start | Invisible | Partial | S2 | 2 |  | `orca:src/renderer/src/components/agent-command-failure/AgentCommandFailedDialog.tsx` |
| AG-15 | Tell the person when the AI tool stops at a prompt that needs them | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/automations/runs/automation-run-error-copy.ts` |
| AG-16 | Hide old models and add a refresh for the model list | Advanced | Partial | S1 | 4 |  | `orca:src/renderer/src/components/agent/AgentPickerLegacyModelsToggle.tsx` |
| AG-17 | Pick how much the AI may do without asking | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/agent/AgentLaunchSetupPermission.tsx` |

#### MCP servers

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| AG-18 | Add a tool server by pasting a link, command or config | Advanced | Partial | M2 | 4 |  | `orca:src/main/mcp-servers/mcp-server-paste.ts` |
| AG-19 | Browse popular tool servers and add one in a click | Advanced | Missing | M2 | 4 |  | `orca:src/renderer/src/components/settings/mcp-servers/McpServersCatalog.tsx` |
| AG-20 | One tool list reaches every AI the person uses | Invisible | Partial | M2 | 3 |  | `orca:src/main/mcp-servers/session-host-mcp-delivery.ts` |
| AG-21 | Sign in to a tool server, with a paste fallback | Invisible | Partial | M2 | 3 |  | `orca:src/main/mcp-servers/mcp-host-list-sign-in.ts` |
| AG-22 | Check a tool server is working, only complain if it matters | Advanced | Partial | S1 | 4 |  | `orca:src/main/mcp-servers/mcp-host-list-health-checks.ts` |
| AG-23 | Restart the idle spare AI process after tools change | Invisible | Partial | S1 | 3 |  | `orca:src/renderer/src/components/settings/mcp-servers/McpStaleTerminalsStartupOffer.tsx` |
| AG-24 | Choose which agents or folders get each tool server | Skipped | Missing | M1 | 0 |  | `orca:src/renderer/src/components/settings/mcp-servers/McpServerAgentsGroup.tsx` |

#### Connected apps

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| AG-25 | Connect Gmail or Calendar by asking in the chat | Invisible | Partial | L3 | 2 |  | `orca:src/main/composio/composio-setup.ts` |
| AG-26 | Stop sending connector calls when the key is refused or capped | Invisible | Missing | S1 | 3 |  | `orca:src/main/composio/composio-key-health.ts` |
| AG-27 | Tidy up leftover triggers and connections in the background | Invisible | Missing | M1 | 4 |  | `orca:src/main/composio/composio-upkeep.ts` |
| AG-28 | Start an automation when something happens in a connected app | Beta | Missing | L2 | 4 |  | `orca:src/main/automations/automation-event-prompt.ts` |
| AG-29 | Show real brand icons for connected apps | Invisible | Missing | S1 | 3 |  | `orca:src/main/connector-avatars/connector-avatar-cache.ts` |

#### Automations

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| AG-30 | Start from a ready-made automation instead of a blank form | Invisible | Missing | S3 | 1 | LAC-9325 | `orca:src/renderer/src/components/automations/authoring/automation-templates.ts` |
| AG-31 | Skip a run that is too late after the computer was asleep | Invisible | Partial | S3 | 1 | LAC-9326 | `orca:src/shared/automations/automation-definition.ts` |
| AG-32 | Wait for the computer to wake fully before running a task | Invisible | Missing | M2 | 3 |  | `orca:src/main/automations/dispatch/automation-wake-settle.ts` |
| AG-34 | See every past run of an automation and run it again | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/automations/runs/AutomationRunHistory.tsx` |
| AG-35 | Say why a run failed in plain words | Invisible | Partial | S2 | 2 |  | `orca:src/shared/automations/history/automation-run-failure-copy.ts` |
| AG-36 | Do something once later, or once when something happens | Invisible | Missing | M2 | 3 |  | `orca:src/shared/automations/automation-wait-label.ts` |
| AG-37 | Keep every run in one conversation instead of a new chat each time | Advanced | Missing | S1 | 4 |  | `orca:src/shared/automations/history/automation-session-reuse.ts` |
| AG-38 | Only wake the AI if a quick check says there is work | Advanced | Missing | S1 | 4 |  | `orca:src/shared/automations/automation-definition.ts` |
| AG-40 | One place that shows everything waiting on the person | Invisible | Partial | M2 | 3 |  | `orca:src/renderer/src/components/status-bar/attention/StatusBarAttentionPill.tsx` |
| AG-41 | Run now, pause and delete an automation | Skipped | Has | S1 | 0 |  | `orca:src/renderer/src/components/automations/listing/AutomationListLocalRow.tsx` |

#### Skills

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| AG-42 | Find skills from every AI tool the person uses | Invisible | Partial | S2 | 2 |  | `orca:src/main/skills/discovery/skill-discovery-sources.ts` |
| AG-43 | A Skills page to browse, filter and read what each skill does | Advanced | Missing | M1 | 4 |  | `orca:src/renderer/src/components/skills/SkillsPage.tsx` |
| AG-44 | Install a skill from a link, with a look inside first | Beta | Missing | L2 | 4 |  | `orca:src/renderer/src/components/skills/installation/SkillBundleInstallFlow.tsx` |
| AG-45 | Share your skills with an unlisted link | Beta | Missing | L1 | 4 |  | `orca:src/renderer/src/components/skills/sharing/SkillShareDialog.tsx` |
| AG-46 | Keep installed Juno skills current and back up what is replaced | Invisible | Missing | M2 | 3 |  | `orca:src/renderer/src/components/skills/freshness/skill-freshness-auto-update.ts` |
| AG-47 | One click to let other AI tools use Juno | New control | Partial | M2 | 3 |  | `orca:src/renderer/src/components/skills/setup/AgentSkillSetupPanel.tsx` |

#### Memory

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| AG-48 | Let the person see and edit what Juno remembers | New control | Missing | M3 | 1 | LAC-9327 | `orca:src/renderer/src/components/bots/BotTidyUpReview.tsx` |
| AG-49 | Tidy memory overnight and say what changed | Beta | Missing | L2 | 4 |  | `orca:src/main/bots/bot-memory-tidy-up.ts` |
| AG-50 | Show a short 'remembered' receipt after a turn changes memory | Invisible | Missing | S2 | 2 |  | `orca:src/main/bots/bot-turn-memory-receipt.ts` |
| AG-51 | Restore a memory line that was removed by mistake | Advanced | Missing | M1 | 4 |  | `orca:src/shared/bots/bot-memory-history.ts` |
| AG-52 | Do not let a stale chat re-add a line the person removed | Invisible | Missing | S1 | 3 |  | `orca:src/main/bots/bot-memory-readd-guard.ts` |

#### Browser

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| AG-53 | Reuse the person's logins and cookies in the agent's browser | Skipped | Has | S1 | 0 |  | `orca:src/main/browser/cookies/browser-cookie-import-write.ts` |
| AG-54 | Site permissions, tab memory saver, extensions and per-profile cookies | Skipped | Has | S1 | 0 |  | `orca:src/main/browser/site-settings` |
| AG-55 | Built-in password vault with save prompts and CSV or Chrome import | Skipped | Has | S1 | 0 |  | `orca:src/main/browser-passwords/browser-password-vaults.ts` |
| AG-56 | Agent can grab a page element to point at what it means | Beta | Partial | M1 | 4 |  | `orca:src/main/browser/element-grab` |

#### Orchestration and other

| ID | What the person gets | Shows as | Juno today | Size | Wave | Ticket | Read first |
|---|---|---|---|---|---|---|---|
| AG-58 | Coordinate several agents with task graphs and decision gates | Skipped | Partial | L1 | 0 |  | `orca:src/renderer/src/components/settings/orchestration` |
| AG-59 | Other providers' plan meters and keys (Cursor, Grok, GLM, MiniMax, OpenCode, Antigravity) | Skipped | Missing | S1 | 0 |  | `orca:src/main/cursor-accounts` |
| AG-60 | Coding items: worktrees, git hosts, issue trackers, SSH machines, terminals, WSL | Skipped | Missing | S1 | 0 |  | `orca:src/main/github` |
| AG-61 | Status-bar pet, caffeinate menu, star prompt, chat prompt-cache timer | Skipped | Missing | S1 | 0 |  | `orca:src/renderer/src/components/status-bar/PetStatusSegment.tsx` |

## 6. Skipped on purpose (41)

| ID | What it was | Why not |
|---|---|---|
| V-23 | Switching to the built-in microphone when a Bluetooth headset is the input | Ruled out by Lacy on 2026-11-30: Juno uses whatever microphone the person has selected. |
| V-14 | Model list basics: progress, cancel, delete, one active row | Juno already does this. |
| V-25 | Microphone choice survives real hardware | Juno already does this. |
| V-41 | Rewrite pass through the person's own AI with a consent step | Cut on 2026-10-13: no cloud rewrite, no prompt editor. A failure notice breaks the fail-silently rule. |
| V-42 | Saved phrases expanded by voice | A new feature, not a fix. The agent can already paste saved text on request. |
| V-49 | One key that both taps and holds | Ruled out on 2026-09-29: no key both holds and taps. |
| CU-47 | Background clicks, front-app restore, Windows BM_CLICK and UIPI checks | Juno matches Orca here. |
| CU-48 | Text write verification, no-op click detection, clipboard guard, SwiftUI names | Juno already does these, some better (type-level gate). |
| CU-49 | Quiet runtime, one ask at the moment of need, English permission copy | Juno flow is simpler; localisation and disclaim are separate calls. |
| CU-50 | Terminal TCC prompt watch, team policy switch, socket sidecar ownership | Coding-terminal and team features; Juno architecture differs. |
| SH-52 | Settings shell pieces Juno already has: highlight, row primitives, collapsibles, badges, appearance | Juno already matches or beats these. |
| SH-53 | Settings conventions that conflict with Juno rules: disabled tooltips, leave guard, debounce | Rules 2 and 4; no Save buttons. |
| SH-54 | Notification extras Juno already has or does not need | Already covered, or no phone app, or decided against. |
| SH-55 | Onboarding prompts Juno should not copy: skip confirmation, language offer, don't-ask-again | Rule 3: no approval prompts. |
| SH-56 | Update behaviours Juno already has: release delay, install on quit, channels, package recovery | Electron and Squirrel specific; Juno flow avoids mid-session swaps. |
| SH-57 | Reliability pieces Juno has or that are Electron, terminal or coding specific | Covered, Electron architecture, or terminal specific. |
| CH-03 | Choose whether follow-ups queue or go straight into the running turn | Fold into queueing row: pick the default, add no toggle. |
| CH-05 | Escape stops the running task from the message box | Already done; add elapsed-time row via CH-36. |
| CH-13 | Sending a message always jumps to the latest and follows the reply | Already done; skip the opt-out setting. |
| CH-14 | Reading older text is never yanked down by new streaming text | Juno already covers it; check threshold only. |
| CH-16 | Jump to the latest button shows only when the latest is out of sight | Already present. |
| CH-18 | Jump between your own messages with a small outline rail | Density: a floating bar pane is too small for a side rail. |
| CH-27 | Enter sends, Shift+Enter adds a line, and IME composition is respected | Verify IME guard only. |
| CH-28 | Dictate into the message box with a mic button | Core Juno feature. |
| CH-31 | Code blocks get a language label, copy, and syntax colours | Covered. |
| CH-38 | Frames never block dragging or leak keyboard into the reply | Fold into inline visuals row. |
| CH-48 | Permission asks as cards with per-chat mode | Conflicts with permissive-by-default. |
| CH-49 | A fresh chat shows a few starter ideas that fit what the person has set up | Covered. |
| CH-51 | Turn diffs, pull request lines, CI lines, branch and folder details, worktree chips | Coding-only. |
| CH-52 | Terminal-backed chat paths, shell env, goals, plan chips, Slack mirrors, bots and webhooks | Orca-specific infrastructure. |
| AG-10 | Keep sign-in tokens in the system keychain, never plain files | Juno already does this, and the plaintext warning breaks fail-silently. |
| AG-17 | Pick how much the AI may do without asking | Conflicts with the no-approval-prompts rule; Juno already decides by consequence. |
| AG-24 | Choose which agents or folders get each tool server | Coding-workspace scoping; Juno has one assistant. |
| AG-41 | Run now, pause and delete an automation | Juno already covers it; prefer undo over a confirm. |
| AG-53 | Reuse the person's logins and cookies in the agent's browser | No import needed; the real Chrome profile is used. |
| AG-54 | Site permissions, tab memory saver, extensions and per-profile cookies | Chrome already provides these for the person's browser. |
| AG-55 | Built-in password vault with save prompts and CSV or Chrome import | Chrome and system autofill already fill sign-ins; do not store site passwords. |
| AG-58 | Coordinate several agents with task graphs and decision gates | Coding-agent coordination; Juno's parallel sessions already cover the useful part. |
| AG-59 | Other providers' plan meters and keys (Cursor, Grok, GLM, MiniMax, OpenCode, Antigravity) | Coding-agent vendors Juno does not use; the meter row covers the idea. |
| AG-60 | Coding items: worktrees, git hosts, issue trackers, SSH machines, terminals, WSL | Not applicable to a non-coder app. |
| AG-61 | Status-bar pet, caffeinate menu, star prompt, chat prompt-cache timer | Decoration or coding detail; fails the remove-everything test. |

## 7. Method and limits

- Read at: orca `9d0b640`, openwhispr `3e66bd2`, whisper-flow `5d09acf`, handy `e95d488`, transcribe.cpp `af4ea6d`, Juno `origin/main` at `6e29c9fa` (v0.8.311). All five sources are MIT. Parakeet weights are CC-BY-4.0.
- Voice rows: read directly from the speech code of all five projects, Juno's pipeline, the settings file and three days of logs.
- Other areas: four Sonnet readers, one per subsystem, working from Orca's settings search index (270 entries), its feature lists and its `Why:` comments, each row checked against `origin/main` with targeted searches.
- Every cited path was checked mechanically: 0 missing. Eleven Juno paths exist only on open-PR branches and their rows say which.
- Status can be wrong. 25 high-value rows were rechecked by hand; SH-34 and CU-12 said missing where Juno had part of it, and both are corrected. Confirm a row's evidence before starting it.
- Seven duplicate rows across areas were merged into their strongest row (`merged` in the JSON).
- Placement rules: Invisible means on for everyone with no control. New control is one visible control in the plain view. Advanced and Beta use the two switches Juno already has. Rows follow the standing rules: fail silently, capability-shaped options, permissive by default, events instead of timers, outcomes instead of specs, partials are display only.

## 8. Jobs standard check

- For: Lacy, deciding what goes into Juno and why dictation is inaccurate.
- Verdict: SHIP, as a map. Build order is section 1 first, then section 4.
- Removed: 40 rows skipped with reasons, 7 duplicates merged, the tall sticky filter bar on phones, per-model quality labels from the plain view, Orca's tap-and-hold key, its cloud rewrite pass and its GPU toggle.
- One point: the model in use is the accuracy problem; two presses fix it today, V-08 fixes it for everyone.
- Evidence: settings and log lines above; the page was rendered at desktop and phone width in light and dark before publishing.
- DRI: CTO owns both trackers, LAC-6447 for dictation and LAC-9297 for the rest. Each ticket names its engineer. The three decisions in section 3 are made.
