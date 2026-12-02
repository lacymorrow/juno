//! How the CLI writes to the terminal.
//!
//! `println!` panics when the reader has gone (`juno config show | head -1`),
//! and the panic hook logs that as a crash. `outln!` and `errln!` drop the line
//! instead, so the command finishes and exits as it would have. `cli` denies
//! clippy's `print_stdout` and `print_stderr` to keep it that way.

use std::fmt::Arguments;
use std::io::{ErrorKind, Write};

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
