# Third-party notices

Juno ports small pieces of other projects rather than depending on them. Each
one is listed here with its licence and what was taken.

## Orca

<https://github.com/stablyai/orca>, MIT. Ported at commit
`9d0b6406a7a0c6d7bc8e04f080f97123fa183e58`.

| Juno | Orca | What was taken |
|---|---|---|
| `src-tauri/mcp-server-os-level/src/ax_elements.rs` | `native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/SnapshotRendering.swift` | The browser tab strip rule: with ten or more tabs, keep the active one, say how many were left out, and count only what is kept against the limit. Juno recognises a tab by its accessibility subrole and never collapses tabs inside a web page. |
| `src-tauri/mcp-server-os-level/src/element_snapshots.rs` | `native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/StableElementIndexes.swift`, `src/main/computer/computer-snapshot-tree-diff.ts` | Stable element numbers across listings of a window, and listings that carry only what changed (changed lines, removed ranges, or no change), falling back to the full list when elements were added or moved or the change is over half the list. Rewritten in Rust over Juno's flat element list. |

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
