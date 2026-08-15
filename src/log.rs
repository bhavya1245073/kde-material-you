//! A three-level stderr logger.
//!
//! Small enough not to warrant a dependency: the binary only ever needs
//! warnings on by default, `--verbose` for what it touched, and `--debug` for
//! the external commands it shelled out to.

use std::io::Write;
use std::sync::atomic::{AtomicU8, Ordering};

pub const WARN: u8 = 1;
pub const INFO: u8 = 2;
pub const DEBUG: u8 = 3;

static LEVEL: AtomicU8 = AtomicU8::new(WARN);

pub fn set_level(level: u8) {
    LEVEL.store(level, Ordering::Relaxed);
}

pub fn enabled(level: u8) -> bool {
    LEVEL.load(Ordering::Relaxed) >= level
}

pub fn emit(prefix: &str, message: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{prefix}{message}");
}

#[macro_export]
macro_rules! warn_at {
    ($($arg:tt)*) => {
        if $crate::log::enabled($crate::log::WARN) {
            $crate::log::emit("warning: ", &format!($($arg)*));
        }
    };
}

#[macro_export]
macro_rules! info_at {
    ($($arg:tt)*) => {
        if $crate::log::enabled($crate::log::INFO) {
            $crate::log::emit("", &format!($($arg)*));
        }
    };
}

#[macro_export]
macro_rules! debug_at {
    ($($arg:tt)*) => {
        if $crate::log::enabled($crate::log::DEBUG) {
            $crate::log::emit("debug: ", &format!($($arg)*));
        }
    };
}
