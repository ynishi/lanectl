//! Turning the text and numbers of a layer into the typed values of
//! [`PartialSettings`](crate::app::settings::PartialSettings), with the key
//! each came from.
//!
//! ```text
//!   raw value + key ──name / kind / guard_mode / pattern / whole_seconds / fractional_seconds / seconds_text──> value | ValueError { key }
//! ```
//!
//! # Invariants
//!
//! - A length is rounded to the microsecond and must be finite, not negative
//!   and at most about 285 years; a zero is passed on, because refusing it is
//!   the layering's check.
//!
//! # Errors
//!
//! `ValueError` names the key and what is wrong; the callers put it in a
//! [`ConfigReadError::Parse`](super::ConfigReadError::Parse) with the origin.

use thiserror::Error;

use crate::domain::guard::{GuardMode, InvalidPattern, ProcessPattern};
use crate::domain::ids::InvalidName;
use crate::domain::lane::LaneKind;
use crate::domain::time::Span;

/// Why one value has the wrong shape. Names the key, as `config show` does.
#[derive(Debug, Error)]
#[error("{key}: {problem}")]
pub(super) struct ValueError {
    pub(super) key: String,
    #[source]
    pub(super) problem: Problem,
}

/// What is wrong with a value.
#[derive(Debug, Error)]
pub(super) enum Problem {
    #[error("not a valid name")]
    Name(#[source] InvalidName),
    #[error("{0:?} is not a lane kind")]
    Kind(String),
    #[error("{0:?} is not a length of time in seconds")]
    Seconds(String),
    #[error("{0:?} is not a priority from -128 to 127")]
    Priority(String),
    #[error("the value is not valid UTF-8")]
    NotUnicode,
    #[error("{0:?} is not a guard mode; the modes are \"off\" and \"shadow\"")]
    GuardMode(String),
    #[error("the mode \"enforce\" is not available yet; the modes are \"off\" and \"shadow\"")]
    GuardModeNotAvailable,
    #[error("not a valid process pattern")]
    Pattern(#[source] InvalidPattern),
}

impl Problem {
    pub(super) fn at(self, key: impl Into<String>) -> ValueError {
        ValueError {
            key: key.into(),
            problem: self,
        }
    }
}

/// A checked name, or the error naming `key`.
pub(super) fn name<T>(
    key: impl Into<String>,
    raw: &str,
    make: impl FnOnce(String) -> Result<T, InvalidName>,
) -> Result<T, ValueError> {
    make(raw.to_owned()).map_err(|error| Problem::Name(error).at(key))
}

/// The guard mode a setting names. `enforce` is refused with its own message:
/// it is a mode the guard is meant to have, and is not available yet.
pub(super) fn guard_mode(key: impl Into<String>, raw: &str) -> Result<GuardMode, ValueError> {
    match GuardMode::from_name(raw) {
        Some(mode) => Ok(mode),
        None if raw == "enforce" => Err(Problem::GuardModeNotAvailable.at(key)),
        None => Err(Problem::GuardMode(raw.to_owned()).at(key)),
    }
}

/// A process pattern from its three lists.
pub(super) fn pattern(
    key: impl Into<String>,
    program: Vec<String>,
    any_arg: Vec<String>,
    no_arg: Vec<String>,
) -> Result<ProcessPattern, ValueError> {
    ProcessPattern::new(program, any_arg, no_arg).map_err(|error| Problem::Pattern(error).at(key))
}

/// A lane kind by its name.
pub(super) fn kind(key: impl Into<String>, raw: &str) -> Result<LaneKind, ValueError> {
    LaneKind::from_name(raw).ok_or_else(|| Problem::Kind(raw.to_owned()).at(key))
}

/// The longest length a value may give, in microseconds: the largest whole
/// number an `f64` holds exactly, about 285 years.
const MAX_MICROS: f64 = 9_007_199_254_740_992.0;

/// [`MAX_MICROS`] as an integer, the same limit for a whole number of seconds.
const MAX_WHOLE_MICROS: u64 = 9_007_199_254_740_992;

/// Whole seconds as a length, at most [`MAX_WHOLE_MICROS`], so that every
/// length a layer gives can be stored.
pub(super) fn whole_seconds(key: impl Into<String>, secs: u64) -> Result<Span, ValueError> {
    secs.checked_mul(1_000_000)
        .filter(|micros| *micros <= MAX_WHOLE_MICROS)
        .map(Span::from_micros)
        .ok_or_else(|| Problem::Seconds(secs.to_string()).at(key))
}

/// Seconds with a fraction as a length, rounded to the microsecond.
pub(super) fn fractional_seconds(key: impl Into<String>, secs: f64) -> Result<Span, ValueError> {
    let micros = (secs * 1_000_000.0).round();
    if micros.is_finite() && (0.0..=MAX_MICROS).contains(&micros) {
        // In range and whole, so the conversion is exact.
        Ok(Span::from_micros(micros as u64))
    } else {
        Err(Problem::Seconds(secs.to_string()).at(key))
    }
}

/// Seconds written as text: a whole number or a decimal fraction.
pub(super) fn seconds_text(key: &str, raw: &str) -> Result<Span, ValueError> {
    if let Ok(secs) = raw.parse::<u64>() {
        return whole_seconds(key, secs);
    }
    match raw.parse::<f64>() {
        Ok(secs) if raw.bytes().all(|b| b.is_ascii_digit() || b == b'.') => {
            fractional_seconds(key, secs)
        }
        Ok(_) | Err(_) => Err(Problem::Seconds(raw.to_owned()).at(key)),
    }
}
