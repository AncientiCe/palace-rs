//! Printing that survives a closed stdout.
//!
//! The standard `print!` and `println!` panic when stdout can't be written,
//! which is what happens in `palace status | head` once `head` has read enough
//! and exits. The macros here shadow them in every module of this crate and
//! drop the output instead, so a command that also writes still finishes.

use std::fmt::Arguments;
use std::io::{ErrorKind, Write};

/// Print to stdout, ignoring a reader that has gone away. Any other failure,
/// such as a full disk behind a redirect, panics like the standard macros.
pub(crate) fn print(args: Arguments<'_>) {
    match std::io::stdout().lock().write_fmt(args) {
        Err(error) if error.kind() != ErrorKind::BrokenPipe => {
            panic!("failed printing to stdout: {error}")
        }
        _ => {}
    }
}

macro_rules! print {
    ($($arg:tt)*) => { $crate::output::print(format_args!($($arg)*)) };
}

macro_rules! println {
    () => { $crate::output::print(format_args!("\n")) };
    ($($arg:tt)*) => {
        $crate::output::print(format_args!("{}\n", format_args!($($arg)*)))
    };
}
