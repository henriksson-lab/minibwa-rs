//! Diagnostic messages for the minibwa command paths.
//!
//! C minibwa writes progress, warnings, and errors to the process stderr and
//! gates them on the global `kom_verbose` (`minibwa/kommon.c:9`). A [`Diag`]
//! carries that verbosity level for a single command run, together with the
//! message destination. The destination is either the process stderr, written
//! as each message is produced, or a buffer that the caller drains into its own
//! writer. Worker threads can share a `Diag`, and concurrent runs that use
//! separate values do not affect each other.

use std::fmt;
use std::io;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

/// Default C verbosity: errors, warnings, and messages.
pub(crate) const DEFAULT_VERBOSE: i32 = 3;
/// Messages that C prints without checking `kom_verbose`.
pub(crate) const LEVEL_ALWAYS: i32 = i32::MIN;
/// `kom_verbose` level for errors.
pub(crate) const LEVEL_ERROR: i32 = 1;
/// `kom_verbose` level for warnings.
pub(crate) const LEVEL_WARNING: i32 = 2;
/// `kom_verbose` level for informational messages.
pub(crate) const LEVEL_MESSAGE: i32 = 3;

#[derive(Debug)]
struct Inner {
    verbose: AtomicI32,
    buffer: Option<Mutex<Vec<u8>>>,
    /// First failure to write a message, kept for the caller to report.
    error: Mutex<Option<io::Error>>,
}

/// Verbosity level and destination for one command run's diagnostics.
#[derive(Clone, Debug)]
pub(crate) struct Diag(Arc<Inner>);

impl Default for Diag {
    fn default() -> Self {
        Self::process()
    }
}

impl Diag {
    /// Messages go to the process stderr as they are produced.
    pub(crate) fn process() -> Self {
        Self(Arc::new(Inner {
            verbose: AtomicI32::new(DEFAULT_VERBOSE),
            buffer: None,
            error: Mutex::new(None),
        }))
    }

    /// Messages are collected in order until [`Diag::take_buffered`] is called.
    pub(crate) fn buffered() -> Self {
        Self(Arc::new(Inner {
            verbose: AtomicI32::new(DEFAULT_VERBOSE),
            buffer: Some(Mutex::new(Vec::new())),
            error: Mutex::new(None),
        }))
    }

    pub(crate) fn verbose(&self) -> i32 {
        self.0.verbose.load(Ordering::Relaxed)
    }

    pub(crate) fn set_verbose(&self, level: i32) {
        self.0.verbose.store(level, Ordering::Relaxed);
    }

    /// Whether a message at `level` would be written.
    pub(crate) fn enabled(&self, level: i32) -> bool {
        self.verbose() >= level
    }

    /// Write `args` unchanged if the verbosity is at least `level`. The caller
    /// supplies any trailing newline. A write failure never panics: the first
    /// one is kept for [`Diag::take_error`], and later messages are still tried.
    pub(crate) fn emit(&self, level: i32, args: fmt::Arguments<'_>) {
        if !self.enabled(level) {
            return;
        }
        // Format first: `io::Write::write_fmt` panics if a `Display` impl fails.
        let mut text = String::new();
        if fmt::write(&mut text, args).is_err() {
            self.keep_error(io::Error::other("failed to format a diagnostic message"));
        } else {
            self.write_bytes(text.as_bytes());
        }
    }

    /// Write raw `bytes` unchanged if the verbosity is at least `level`, for
    /// messages that carry input bytes C would print as they are with `%s`.
    pub(crate) fn emit_bytes(&self, level: i32, bytes: &[u8]) {
        if self.enabled(level) {
            self.write_bytes(bytes);
        }
    }

    fn write_bytes(&self, bytes: &[u8]) {
        let result = match &self.0.buffer {
            Some(buffer) => {
                let mut buffer = buffer.lock().unwrap_or_else(|e| e.into_inner());
                buffer.extend_from_slice(bytes);
                Ok(())
            }
            None => write_process_stderr(bytes),
        };
        if let Err(error) = result {
            self.keep_error(error);
        }
    }

    fn keep_error(&self, error: io::Error) {
        let mut slot = self.0.error.lock().unwrap_or_else(|e| e.into_inner());
        slot.get_or_insert(error);
    }

    /// Remove and return the first write failure, if any.
    pub(crate) fn take_error(&self) -> Option<io::Error> {
        self.0
            .error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Remove and return the buffered messages. A process `Diag` returns nothing.
    pub(crate) fn take_buffered(&self) -> Vec<u8> {
        match &self.0.buffer {
            Some(buffer) => std::mem::take(&mut *buffer.lock().unwrap_or_else(|e| e.into_inner())),
            None => Vec::new(),
        }
    }
}

#[cfg(not(test))]
fn write_process_stderr(bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    io::stderr().lock().write_all(bytes)
}

/// Unit tests use `eprint!` so that libtest captures the messages.
#[cfg(test)]
fn write_process_stderr(bytes: &[u8]) -> io::Result<()> {
    eprint!("{}", String::from_utf8_lossy(bytes));
    Ok(())
}

/// Emit one line, with a trailing newline, at a `kom_verbose` level.
macro_rules! diagln {
    ($diag:expr, $level:expr, $($arg:tt)*) => {
        $diag.emit($level, format_args!("{}\n", format_args!($($arg)*)))
    };
}
pub(crate) use diagln;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffered_messages_respect_the_verbosity_level() {
        let diag = Diag::buffered();
        diagln!(diag, LEVEL_MESSAGE, "message {}", 1);
        diag.set_verbose(LEVEL_WARNING);
        diagln!(diag, LEVEL_MESSAGE, "hidden");
        diagln!(diag, LEVEL_WARNING, "warning");
        diag.set_verbose(0);
        diagln!(diag, LEVEL_ERROR, "hidden error");
        assert_eq!(diag.take_buffered(), b"message 1\nwarning\n");
        assert!(diag.take_buffered().is_empty());
    }

    #[test]
    fn clones_share_level_and_buffer() {
        let diag = Diag::buffered();
        let other = diag.clone();
        other.set_verbose(1);
        assert_eq!(diag.verbose(), 1);
        std::thread::scope(|s| {
            s.spawn(|| diagln!(other, LEVEL_ERROR, "from worker"));
        });
        assert_eq!(diag.take_buffered(), b"from worker\n");
    }

    #[test]
    fn formatting_failure_is_recorded_not_panicked() {
        struct Failing;
        impl fmt::Display for Failing {
            fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
                Err(fmt::Error)
            }
        }
        let diag = Diag::buffered();
        diagln!(diag, LEVEL_ERROR, "{}", Failing);
        diagln!(diag, LEVEL_ERROR, "next");
        assert!(diag.take_error().is_some());
        assert!(diag.take_error().is_none());
        assert_eq!(diag.take_buffered(), b"next\n");
    }
}
