use std::env;
use std::fmt;
use std::sync::atomic::{AtomicU8, Ordering};

/// Maximum characters emitted per sanitized diagnostic log line.
const MAX_LOG_CHARS: usize = 512;

/// Minimal zero-dependency log severity controlled by `WLS_TERM_LOG` and `--verbose`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum LogLevel {
    Off = 0,
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
}

static MAX_LEVEL: AtomicU8 = AtomicU8::new(LogLevel::Warn as u8);

/// Parses a `WLS_TERM_LOG` level string (`off|error|warn|info|debug`, case-insensitive, zero-alloc).
pub fn parse_level(raw: &str) -> Option<LogLevel> {
    let s = raw.trim();
    if s.eq_ignore_ascii_case("off")
        || s.eq_ignore_ascii_case("none")
        || s.eq_ignore_ascii_case("quiet")
    {
        Some(LogLevel::Off)
    } else if s.eq_ignore_ascii_case("error") || s.eq_ignore_ascii_case("err") {
        Some(LogLevel::Error)
    } else if s.eq_ignore_ascii_case("warn") || s.eq_ignore_ascii_case("warning") {
        Some(LogLevel::Warn)
    } else if s.eq_ignore_ascii_case("info") {
        Some(LogLevel::Info)
    } else if s.eq_ignore_ascii_case("debug") || s.eq_ignore_ascii_case("trace") {
        Some(LogLevel::Debug)
    } else {
        None
    }
}

/// Initializes the global log level from `WLS_TERM_LOG` and `--verbose`.
pub fn init(verbose: bool) {
    let mut level = env::var("WLS_TERM_LOG")
        .ok()
        .and_then(|v| parse_level(&v))
        .unwrap_or(LogLevel::Warn);
    if verbose && level < LogLevel::Debug {
        level = LogLevel::Debug;
    }
    MAX_LEVEL.store(level as u8, Ordering::Relaxed);
}

#[inline]
pub fn enabled(level: LogLevel) -> bool {
    let current = MAX_LEVEL.load(Ordering::Relaxed);
    level != LogLevel::Off && (level as u8) <= current
}

struct BoundedSanitizedWriter {
    buf: String,
    chars: usize,
    truncated: bool,
}

impl BoundedSanitizedWriter {
    fn new() -> Self {
        Self {
            buf: String::with_capacity(128),
            chars: 0,
            truncated: false,
        }
    }

    fn finish(mut self) -> String {
        if self.truncated {
            self.buf.push_str("...");
        }
        self.buf
    }
}

impl fmt::Write for BoundedSanitizedWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for ch in s.chars() {
            let safe = if matches!(ch, '\n' | '\r' | '\t') {
                ' '
            } else if crate::pty::is_unsafe_label_char(ch) {
                continue;
            } else {
                ch
            };
            if self.chars >= MAX_LOG_CHARS {
                self.truncated = true;
                break;
            }
            self.buf.push(safe);
            self.chars += 1;
        }
        Ok(())
    }
}

/// Formats diagnostic arguments into a single bounded, control/Bidi-free log line.
pub fn format_sanitized(args: fmt::Arguments<'_>) -> String {
    let mut writer = BoundedSanitizedWriter::new();
    let _ = fmt::write(&mut writer, args);
    writer.finish()
}

/// Emits a sanitized diagnostic log line to stderr.
#[cold]
#[inline(never)]
pub fn emit(tag: &str, args: fmt::Arguments<'_>) {
    let msg = format_sanitized(args);
    eprintln!("wls-term [{tag}]: {msg}");
}

#[macro_export]
macro_rules! log_error {
    ($($arg:tt)*) => {
        if $crate::log::enabled($crate::log::LogLevel::Error) {
            $crate::log::emit("error", format_args!($($arg)*));
        }
    };
}

#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => {
        if $crate::log::enabled($crate::log::LogLevel::Warn) {
            $crate::log::emit("warn", format_args!($($arg)*));
        }
    };
}

#[macro_export]
macro_rules! log_info {
    ($($arg:tt)*) => {
        if $crate::log::enabled($crate::log::LogLevel::Info) {
            $crate::log::emit("info", format_args!($($arg)*));
        }
    };
}

#[macro_export]
macro_rules! log_debug {
    ($($arg:tt)*) => {
        if $crate::log::enabled($crate::log::LogLevel::Debug) {
            $crate::log::emit("debug", format_args!($($arg)*));
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_log_levels_case_insensitively() {
        assert_eq!(parse_level("error"), Some(LogLevel::Error));
        assert_eq!(parse_level("WARN"), Some(LogLevel::Warn));
        assert_eq!(parse_level("Warning"), Some(LogLevel::Warn));
        assert_eq!(parse_level("info"), Some(LogLevel::Info));
        assert_eq!(parse_level("Debug"), Some(LogLevel::Debug));
        assert_eq!(parse_level("off"), Some(LogLevel::Off));
        assert_eq!(parse_level("bogus"), None);
    }

    #[test]
    fn log_formatter_strips_escapes_crlf_bidi_and_bounds_length() {
        let untrusted = "bad\x1b]52;c;AAAA\x07path\r\nforged\u{202E}rtl\u{009B}31m\tok";
        let sanitized = format_sanitized(format_args!("font: {untrusted}"));
        assert!(!sanitized.contains('\x1b'));
        assert!(!sanitized.contains('\x07'));
        assert!(!sanitized.contains('\r'));
        assert!(!sanitized.contains('\n'));
        assert!(!sanitized.contains('\u{202E}'));
        assert!(!sanitized.contains('\u{009B}'));
        assert_eq!(sanitized, "font: bad]52;c;AAAApath  forgedrtl31m ok");

        let huge = "A".repeat(2048);
        let bounded = format_sanitized(format_args!("{huge}"));
        assert_eq!(bounded.len(), MAX_LOG_CHARS + 3);
        assert!(bounded.ends_with("..."));
    }
}
