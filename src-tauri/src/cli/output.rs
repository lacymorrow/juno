//! How the CLI writes to the terminal.
//!
//! `println!` panics when the reader has gone (`juno config show | head -1`),
//! and the panic hook logs that as a crash. `outln!` and `errln!` drop the line
//! instead, so the command finishes and exits as it would have. `cli` denies
//! clippy's `print_stdout` and `print_stderr` to keep it that way.

use std::fmt::Arguments;
use std::io::{ErrorKind, Write};
use std::sync::atomic::{AtomicU8, Ordering};

static EXIT_CODE: AtomicU8 = AtomicU8::new(0);

/// A CLI command failed: the process exits 1 instead of 0, so a script
/// (`juno ... && next`) can tell. Read by `exit_code`.
pub(crate) fn mark_failed() {
    EXIT_CODE.store(1, Ordering::Relaxed);
}

/// The status the process should exit with once `run` returns.
pub(crate) fn exit_code() -> u8 {
    EXIT_CODE.load(Ordering::Relaxed)
}

pub(crate) fn write_line(mut to: impl Write, line: Arguments<'_>) {
    if let Err(e) = writeln!(to, "{line}") {
        // A closed pipe is the reader's choice. Anything else, such as a full
        // disk behind a redirect, is worth a line in the log.
        if e.kind() != ErrorKind::BrokenPipe {
            tracing::warn!("CLI output was not written: {e}");
        }
    }
}

macro_rules! outln {
    () => {
        $crate::cli::output::write_line(std::io::stdout(), format_args!(""))
    };
    ($($arg:tt)*) => {
        $crate::cli::output::write_line(std::io::stdout(), format_args!($($arg)*))
    };
}

macro_rules! errln {
    ($($arg:tt)*) => {
        $crate::cli::output::write_line(std::io::stderr(), format_args!($($arg)*))
    };
}

pub(crate) use {errln, outln};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_command_sets_a_nonzero_exit_code() {
        // The only test that touches the flag, so it cannot race another.
        assert_eq!(exit_code(), 0);
        mark_failed();
        assert_eq!(exit_code(), 1);
    }

    #[test]
    fn a_line_is_written_with_its_newline() {
        let mut out = Vec::new();
        write_line(&mut out, format_args!("juno {}", 1));
        assert_eq!(out, b"juno 1\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_reader_that_has_gone_is_not_a_panic() {
        let (writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
        drop(reader);
        write_line(writer, format_args!("nobody is listening"));
    }
}
