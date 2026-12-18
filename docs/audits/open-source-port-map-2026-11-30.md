# Open-source port map for Juno (2026-11-30)

> **Superseded for ranking by `docs/plans/orca-improvement-map.md`** (263 rows, each placed as invisible default, one control, Advanced, Beta or skipped).
> The license gate and engine facts below still stand. Two corrections: item 3, words appearing as you speak, is display only and Beta, because partial
> transcripts are never acted on (rule of 2026-10-09). Item 7 is smaller than stated: Juno already has settings search in `ModularSettingsWindow.tsx`.

**One line:** Yes, Orca is MIT, so its Voice pane is fair game. But the picker UI is the cheap part. The thing worth taking is the engine under it, transcribe.cpp (MIT, ggml), which Handy (Rust + Tauri, Juno's stack) already ships on. One crate swap turns Juno's two-engine, English-only, non-streaming dictation into Orca's full list and brings Intel Macs back.

## License gate (Juno is FSL-1.1-MIT)

Checked with `gh api repos/<owner>/<repo>` on 2026-11-30.

| Repo | License | Stack | Verdict |
|---|---|---|---|
| stablyai/orca | MIT (Lovecast Inc.) | Electron, React, radix, zustand | copy with attribution |
| handy-computer/transcribe.cpp | MIT | C++ on ggml, GGUF | copy / depend |
| cjpais/Handy | MIT | Rust + Tauri | copy with attribution |
| cjpais/transcribe-rs | MIT | Rust | older Handy engine layer |
| thewh1teagle/vibe, OpenWhispr/openwhispr | MIT | Tauri / Electron | copy |
| FluidInference/FluidAudio, k2-fsa/sherpa-onnx | Apache-2.0 | Swift / C++ | copy, keep NOTICE |
| BloopAI/vibe-kanban, e2b-dev/fragments, block/goose, kyutai-labs/delayed-streams-modeling | Apache-2.0 | Rust / TS / Python | copy, keep NOTICE |
| slopus/happy, stravu/crystal, mediar-ai/terminator, mediar-ai/MacosUseSDK, trycua/cua, vercel-labs/skills | MIT | mixed | copy |
| epicenter-so/epicenter (Whispering) | AGPL-3.0 | Svelte + Tauri | never |
| smtg-ai/claude-squad | AGPL-3.0 | Go | never |
| Beingpax/VoiceInk | custom (NOASSERTION) | Swift | never |
| usefulsensors/moonshine | no license file | C++ | never (models reachable through transcribe.cpp anyway) |

Rules: keep the upstream copyright line and license text next to every ported file (`THIRD_PARTY_NOTICES.md`), Apache code also keeps its NOTICE. Model weights have their own licenses: Parakeet and Nemotron are CC-BY-4.0 (credit NVIDIA in About), Whisper is MIT, SenseVoice needs a check before it goes in the catalog.

## What Orca's Voice pane actually is

- Repo: github.com/stablyai/orca (146k stars, pushed daily). Installed copy at `/Applications/Orca.app` confirms the same model ids.
- UI: `src/renderer/src/components/settings/voice/` (VoicePane.tsx 14 KB, VoiceSpeechModelSection.tsx, VoiceSpeechModelRow.tsx, VoiceSpeechModelQuality.tsx, VoiceMicrophoneTestPanel.tsx, OpenAiTranscriptionKeyDialog.tsx, OpenAiCompatibleProviderDialog.tsx, VoiceModelUnloadSetting.tsx, VoiceSpeechGpuSetting.tsx, voice-pane-search.ts).
- Catalog: `src/main/speech/model-catalog.ts` (11 local rows + OpenAI + OpenAI-compatible), `model-download-catalog.ts` (Hugging Face resolve URLs per file), `speech-model-error-rates.ts` (WER per language mapped to Excellent / Very good / Good / Fair).
- Engine: npm `transcribe-cpp` 0.4.1 = bindings for transcribe.cpp. Every row in that table exists because the library runs it. The table is a thin catalog.
- Juno already has most of the UI: `src/components/settings/sections/ModelsSettings.tsx` (361 lines: tiers, download with progress and cancel, trash) and `useSttModels.ts`. The rows Juno lacks are missing because its engines cannot run them, not because the picker is weak.

## Juno today

- Engines: whisper-rs (Metal) + parakeet-rs (ort / ONNX). ort-sys has no x86_64 macOS prebuilt, so releases are Apple Silicon only (branch LAC-4089 open).
- No streaming engine (`supports_streaming()` false everywhere), English only in practice, cloud STT cut on 2026-09-22, no VAD, no mic test, no GPU fallback, no idle unload.
- Branch `LAC-3738-dictation-latency-round-2-mic-pre-roll-event-driven-start-streaming-commit` and PR #1047 (LAC-6492, full stop at every pause) touch the same path. Read them before starting item 1.

## Ranked ports

### 1. Engine swap: `transcribe-cpp` crate replaces whisper-rs + parakeet-rs

- crates.io `transcribe-cpp` 0.5.2 (MIT), features `metal`, `vulkan`, `cuda`, `shared`. API: `Model::load("x.gguf")?.session()?.run(&pcm, &RunOptions::default())`, plus a stream session. Metal is automatic on Apple Silicon, CPU path restores Intel, `vulkan` covers the Windows build (PR #935).
- Builds the C++ from source: CMake in CI. Juno already compiles in CI only, so this is a runner image change, not a workflow change.
- One ggml in the tree. That also removes the "ggml clash with whisper-rs" that killed the local LLM cleanup option in PR #791.
- Pre-1.0 crate (API moved at 0.2). Handy, 40k stars, ships on 0.5.
- Copy from Handy `src-tauri/src/`: `managers/model.rs` + `managers/model/download.rs` (cancellable hf-hub fork, progress events, resume), `catalog/catalog.json` (76 entries, trim to about eight), `managers/model_capabilities.rs`, `managers/gguf_meta.rs`, `engine_supervisor/` (model runs in a worker process, a crash never takes the app), `audio_toolkit/vad/silero.rs` + `smoothed.rs`.
- Model list after the swap (all GGUF from huggingface.co/handy-computer): Parakeet TDT v2 (English, most accurate), Parakeet TDT v3 (25 European languages), Parakeet Unified EN (streaming), Nemotron 3.5 ASR streaming 0.6B, SenseVoice (zh/ja/ko/yue), Whisper tiny and large-v3-turbo, Canary (translate), Silero VAD v6.2, SAVA end-of-turn.

### 2. Catalog and quality labels (Orca)

- Port the row shape from `model-catalog.ts` (id, label, type, languages, streaming, recommended, suggestedFor, sampleRate, license) and the WER table from `speech-model-error-rates.ts` into `src-tauri/src/commands/stt_models.rs`.
- Keep Juno's three tier rows in the plain view. Under Advanced, render Orca's table columns (Model, Quality, Size, one action). The "On this computer | Cloud" segmented control waits for item 4.

### 3. Streaming dictation ("words appear as you speak")

- Orca `src/main/speech/stt-live-decode.ts`, `stt-vad-pause-segmenter.ts`, `stt-offline-audio-chunker.ts`, `stt-session-prewarm.ts`, `speech-model-warmup.ts`.
- Juno already emits live partials (PR #1015). Wire the transcribe-cpp stream session into `dictation_monitor.rs`, segment on VAD pauses instead of fixed windows. That retires the LAC-6492 defect class.

### 4. Cloud STT, OpenAI and OpenAI-compatible

- Orca `src/main/speech/openai-transcription-client.ts` (6 KB), `openai-compatible-speech-provider-store.ts`, `openai-api-key-store.ts`, `openai-api-key-verification.ts`, `cloud-transcription-target.ts`; UI `OpenAiTranscriptionKeyDialog.tsx`, `OpenAiCompatibleProviderDialog.tsx`, `OpenAiTranscriptionSettingsRow.tsx`.
- It is a URL plus a key, which is why Orca's "Cloud" toggle is cheap. Any OpenAI-compatible endpoint (Groq, Deepgram's compat layer, a self-hosted Speaches) works through one client.

### 5. Dictation text pipeline (pure TypeScript, port to Rust)

- Orca `src/shared/speech/dictation/`: `dictation-filler-words.ts` (5.5 KB), `dictation-near-miss.ts` (4.3 KB), `dictation-term-spelling.ts` (5.3 KB), `dictation-transcript-spacing.ts`, `dictation-word-filter.ts`, `dictation-silence-stop.ts`, `dictation-finish-deadlines.ts`, `dictation-text-pipeline.ts`.
- Juno has the dictionary (PR #913) and pause-ellipsis strip. It lacks filler-word removal, near-miss correction against the dictionary, and term spelling. Juno's rule is Rust owns logic, so these land in `src-tauri/src/dictation_cleanup.rs`, not the webview.
- Skip `dictation-english-words.ts` (135 KB word list). Build the near-miss list from `/usr/share/dict/words` at runtime instead.

### 6. Mic test, GPU fallback, idle unload

- `VoiceMicrophoneTestPanel.tsx` + `use-voice-microphone-test.ts` + `voice-microphone-test-wav.ts`: record three seconds, level meter, play back. First thing a person with a broken mic needs.
- `stt-worker-cpu-fallback.ts` + `stt-gpu-failure-marker.ts`: mark a GPU failure, relaunch on CPU, stop retrying. Juno hit this exact class for TTS in PR #1061.
- `VoiceModelUnloadSetting.tsx` + `shared/speech/models/voice-model-unload.ts`: free the model after N idle minutes. Matters for an always-on bar.

### 7. Settings search (Cmd+F)

- Orca pattern: one `*-search.ts` anchor table per pane (`voice-pane-search.ts` 11.6 KB) feeding a cmdk palette. Juno has `revealRow.ts` and shadcn Command already. Add anchors per section, one palette. Small.

### 8. Onboarding checklist

- `feature-wall/setup/FeatureWallSetupChecklist.tsx` (15 KB): persistent sidebar checklist until every step is done. Juno has `OnboardingGroup.tsx`. Low priority.

## Beyond voice, same license gate

- **Computer use, macOS.** Orca `native/computer-use-macos/Sources/OrcaComputerUseMacOS/main.swift` (5,503 lines) plus `OrcaComputerUseMacOSCore/`: `ElementActionability.swift`, `SyntheticMouseClickDelivery.swift`, `BackgroundInputTransport.swift` (clicks delivered to a window that is not frontmost, guarded by `requireNoForegroundEffect`), `TextInsertionReadback.swift` (read the field back through AX after typing), `StableElementIndexes.swift`, `RowSelectionClick.swift`, `PermissionTrustSettling.swift`. Direct hits on Juno's AX-first targeting and the dead-control defect class. Juno already has a `src-tauri/swift/` directory.
- **Computer use, Windows.** `native/computer-use-windows/runtime.ps1` (2,784 lines): UIA ValuePattern / InvokePattern / ScrollPattern / SelectionItemPattern, BM_CLICK and SendMessage for clicks, SetForegroundWindow used three times in total. Same conclusion PR #928 reached by hand. mediar-ai/terminator (Rust, MIT) is the Rust-native UIA option.
- **macOS permissions.** `src/main/macos-permissions/macos-tcc-prompt-watch.ts` watches `log stream` for TCC prompts and shows a notice; `macos-tcc-reset.ts` wraps tccutil. Fits Juno's onboarding permission steps.
- **Orchestration and worktree cleanup.** `src/main/workspaces/` (132 files, `cleanup/workspace-cleanup-runner.ts`, `catalog/repo-worktree-catalog-owner.ts`) and renderer `workspace-cleanup/` (85 files). Rust alternative: BloopAI/vibe-kanban executor profiles. Only if Juno takes on agent-per-worktree.
- **Mobile remote.** Orca `mobile/` is Expo; its `mobile/packages/expo-two-way-audio` module does on-device speech on iOS and Android. slopus/happy is the MIT alternative. Not a current Juno target.
- **Skills sharing.** `src/main/skills/` (130 files: install transaction, package identity, discovery). Lighter option for Juno's skill autocomplete: vercel-labs/skills (`npx skills add`).
- **Artifacts, bots, automations.** Orca's artifacts are a cloud publish flow, its bots (310 files) are tied to its runtime. Juno's JSX cards and the fleet's existing channel tooling cover this. Skip.

## Do not port

- Anything from Whispering, VoiceInk or claude-squad (license).
- Orca's components verbatim. They depend on Electron IPC, zustand, `useTranslate` and Orca's SettingsGroup. Port the data shapes and row logic, rebuild rows on Juno's `SettingsRow` and shadcn.
- Orca's catalog breadth. Eight rows is the ceiling for the Advanced list, three tiers stay the default view.

## Order

1, 2, 3 ship as one PR series ("voice engine v2"), then 4, 5 and 6 as independent small PRs, 7 and 8 whenever. Items 1 to 3 are a few CI-built days, 4 to 8 are each under a day.

## Jobs standard check

- For: Lacy, deciding what to port into Juno's voice stack.
- Verdict: CUT. Ship 1 to 3 as one series first, nothing else until it lands.
- Remove: UI-verbatim port, mobile, bots, artifacts, orchestration.
- Fails: principle 10, no screenshot yet. Evidence owed with the PR: Juno Models pane before and after, side by side, plus a ten-second recording of streaming dictation.
- DRI: Juno Founding Engineer, Lacy approves the engine swap.
