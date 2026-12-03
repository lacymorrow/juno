# Third-party notices

Juno ports small pieces of other projects rather than depending on them. Each
one is listed here with its licence and what was taken.

## Orca

<https://github.com/stablyai/orca>, MIT. Ported at commit
`9d0b6406a7a0c6d7bc8e04f080f97123fa183e58`.

| Juno | Orca | What was taken |
|---|---|---|
| `src-tauri/mcp-server-os-level/src/ax_elements.rs` | `native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/SnapshotRendering.swift` | The browser tab strip rule: with ten or more tabs, keep the active one, say how many were left out, and count only what is kept against the limit. Juno recognises a tab by its accessibility subrole and never collapses tabs inside a web page. |
| `tauri-plugin-voice-transcription/src/fillers.rs` | `src/shared/speech/dictation/dictation-filler-words.ts` | The shapes of the English thinking sounds, and the rules for the punctuation around a removed one (the pause after it, the comma before it, the capital it hands on, when it is a question instead). Rewritten as a scanner: Rust's `regex` crate has no lookbehind, which is what the original uses to decide a sound stands alone. |
| `tauri-plugin-voice-transcription/src/english_words.rs` | `src/shared/speech/dictation/dictation-word-filter.ts` | The Bloom filter: double hashing over two FNV-1a variants, about a byte a word. Juno builds its filter at runtime from the system word list instead of shipping one. |
| `tauri-plugin-voice-transcription/src/dictionary.rs` | `src/shared/speech/dictation/dictation-near-miss.ts` | The idea the near-miss tier rests on: repair a heard word toward a term only when the heard word is not an ordinary word of the language, and exempt terms too short to be sure of. |
| `src-tauri/mcp-server-os-level/src/element_snapshots.rs` | `native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/StableElementIndexes.swift`, `src/main/computer/computer-snapshot-tree-diff.ts` | Stable element numbers across listings of a window, and listings that carry only what changed (changed lines, removed ranges, or no change), falling back to the full list when elements were added or moved or the change is over half the list. Rewritten in Rust over Juno's flat element list. |
| `src-tauri/src/platform/session_lock.rs` | `native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/SessionLockProbe.swift` | Reading `CGSSessionScreenIsLocked` from the session dictionary to tell a locked screen from a missing permission. Re-implemented in Rust, with the decision as a tested pure function. |
| `src-tauri/mcp-server-os-level/src/ax_reach.rs` | `native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/ElementActionability.swift` | Whether the pointer can reach an element: ask the app to scroll it into view once and re-read its frame until it stops moving, click an oversized element where it shows, and hit-test the centre then each quadrant, walking ancestors to tell a cover from a container. Juno blocks only on a sheet, popover or modal window of the same app. |

```
MIT License

Copyright (c) 2026 Lovecast Inc.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## The system word list

`english_words.rs` reads `/usr/share/dict/words` at runtime on the machine
Juno is running on. Nothing from it is redistributed. On macOS that file is
the BSD `web2` list, drawn from Webster's Second International Dictionary
(1934), which is in the public domain.

## Speech models

Juno downloads these when they are first needed. Unmodified copies are kept on
the `models-v1` GitHub release for networks that block Hugging Face.

- **Parakeet TDT 0.6B v2** by NVIDIA, licensed under
  [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). ONNX export by
  [istupakov](https://huggingface.co/istupakov/parakeet-tdt-0.6b-v2-onnx).
- **Kokoro-82M** by [hexgrad](https://huggingface.co/hexgrad/Kokoro-82M),
  licensed under [Apache 2.0](https://www.apache.org/licenses/LICENSE-2.0).
