//! Lightweight opt-in debug logging enabled only when `--debug` is passed on
//! the command line.
//!
//! Kept in the `parts` layer (zero `gpui` and zero internal dependencies) so
//! both parsers and UI code can emit timestamped diagnostics with near-zero
//! overhead when disabled.

use std::fmt;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

static ENABLED: AtomicBool = AtomicBool::new(false);
static START: OnceLock<Instant> = OnceLock::new();

/// Enables debug logging and records the process start instant if not already
/// initialized.
pub fn enable() {
    let _ = START.get_or_init(Instant::now);
    ENABLED.store(true, Ordering::Relaxed);
}

/// Whether `--debug` was passed on startup.
#[inline]
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Writes formatted arguments to stderr when debug logging is enabled.
#[inline]
pub fn log_fmt(scope: &str, args: fmt::Arguments<'_>) {
    if !enabled() {
        return;
    }
    let elapsed = START.get_or_init(Instant::now).elapsed();
    eprintln!("{}", format_line(elapsed, scope, &args.to_string()));
}

fn format_line(elapsed: std::time::Duration, scope: &str, msg: &str) -> String {
    let secs = elapsed.as_secs();
    let ms = elapsed.subsec_millis();
    format!("[rosier-debug +{secs:04}.{ms:03}s] [{scope}] {msg}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn format_line_includes_elapsed_scope_and_message() {
        let line = format_line(Duration::from_millis(12_345), "rebuild", "hello");
        assert_eq!(line, "[rosier-debug +0012.345s] [rebuild] hello");
    }

    #[test]
    fn format_line_pads_seconds_and_millis() {
        let line = format_line(Duration::from_millis(7), "startup", "ok");
        assert_eq!(line, "[rosier-debug +0000.007s] [startup] ok");
    }
}
