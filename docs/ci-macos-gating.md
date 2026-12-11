# Which PRs get a macOS runner

`ci.yml` decides per PR whether its one macOS job, `rust-macos`, runs. That job also does the x86_64 `cargo check` and the BSD leg of the Homebrew formula test, which used to be two more macOS jobs per push (LAC-10095). The account is on GitHub Free, which runs at most 5 macOS jobs at once across every repo, so a PR that cannot reach the Rust suite does not ask for one, and a new check that needs macOS belongs as a step in `rust-macos`, not a new job.

- A `changes` job lists the PR's files. These paths skip macOS: `docs/`, `marketing/`, `media/`, root `*.md`, and `src/` except `src/components/settings/` (read by a Rust test in `src-tauri/src/settings/registry.rs`).
- Every other path runs Rust. A push to `main` always runs it.
- The required check `Rust (fmt + clippy + test)` is an ubuntu job that always reports, so a skipped macOS job never leaves the PR `BLOCKED`.

If you add a Rust test that reads a file outside `src-tauri/`, make sure that path is not in the skip list above.
