#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    // Ensure the library name matches the `name` field in `[lib]` section of Cargo.toml
    juno_lib::run();
    // Not `std::process::exit`: returning lets the app shut down normally.
    std::process::ExitCode::from(juno_lib::exit_code())
}
