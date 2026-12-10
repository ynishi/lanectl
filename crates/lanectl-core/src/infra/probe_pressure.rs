//! The stage of the memory pressure of the machine, as the operating system
//! itself tells it.
//!
//! ```text
//!   read()   in-flight flag ──> spawn_blocking ──> by platform:
//!
//!   macOS  /usr/sbin/sysctl -n kern.memorystatus_vm_pressure_level     (own process group, under a time limit)
//!            "1" ──> Normal    "2" ──> Elevated    "4" ──> Critical    anything else ──> an error
//!   Linux  /proc/pressure/memory   (PSI)
//!            full avg10 >= CRITICAL_FULL_AVG10  ──> Critical
//!            some avg10 >= ELEVATED_SOME_AVG10  ──> Elevated
//!            otherwise                          ──> Normal
//!   other  not asked: every read is an error
//!
//!   ──> Reading::MemoryPressure(PressureLevel)
//! ```
//!
//! # Invariants
//!
//! - Only the stage leaves this module. The numbers of the platform (the
//!   values of the sysctl, the averages of PSI) are read here and nowhere
//!   else, so the app and the domain never see them.
//! - Reading blocks (a program is run, or a file of the kernel is read), so a
//!   read runs on tokio's blocking pool under the in-flight flag of
//!   [`probe_sysinfo`](super::probe_sysinfo): a read that has not returned is
//!   not started again, and costs one thread, not one per round. Nothing is
//!   kept between reads except that flag.
//! - A value that is not understood is an error and never a stage: a sysctl
//!   answer other than 1, 2 or 4, a line of PSI without its average, a number
//!   that is not finite. A caller that cannot read the pressure takes the
//!   machine for neither loaded nor idle.
//! - Nothing here is `unsafe`.
//!
//! # Thresholds on Linux
//!
//! PSI gives time shares, not stages, so the stage is a rule of this module:
//! `some` is the share of the last 10 seconds in which at least one task
//! waited for memory, and `full` the share in which all of them did. At 10 %
//! or more of `some` the machine is [`Elevated`](PressureLevel::Elevated), and
//! at 10 % or more of `full` it is [`Critical`](PressureLevel::Critical). The
//! two numbers are the constants [`ELEVATED_SOME_AVG10`] and
//! [`CRITICAL_FULL_AVG10`], not settings. They lie among the values that the
//! programs that act on the same averages use: lmkd of Android, which
//! documents a `some` of 7 to 20 %
//! (<https://android.googlesource.com/platform/system/memory/lmkd/+/master/README.md>),
//! oomd, whose configuration example uses 5 % for a workload
//! (<https://github.com/facebookincubator/oomd/blob/main/docs/configuration.md>),
//! and systemd-oomd, whose 60 % is a limit for killing and so is far above a
//! stage that only reports
//! (<https://www.freedesktop.org/software/systemd/man/latest/oomd.conf.html>).
//! The meaning of the two lines is in the kernel's own document
//! (<https://docs.kernel.org/accounting/psi.html>). The two numbers have not
//! been measured on a real Linux machine. The macOS side does not choose
//! numbers: it takes the stage that the kernel itself reports
//! (<https://github.com/apple-oss-distributions/xnu/blob/main/doc/vm/memorystatus_notify.md>).
//!
//! # Errors
//!
//! [`ProbeError::Pressure`], with the cause as its source: the sysctl could
//! not be run, was late, failed or answered a value that is not 1, 2 or 4
//! (macOS); `/proc/pressure/memory` could not be read or has no `some` or no
//! `full` line with an `avg10` that is a finite number (Linux); the previous
//! read has not returned; the blocking task failed; the platform has no such
//! reading (any other).
//!
//! On Linux the file does not exist when the kernel was built without PSI
//! (`CONFIG_PSI` off), was started with `psi=0`, or has `CONFIG_PSI_DEFAULT_DISABLED`
//! and no `psi=1`: the pressure is then always an error ("cannot be read"),
//! and so the burst gate, which needs it, never opens. The sysctl of macOS is
//! not in the public headers of the system, so a later release may change it;
//! then every read is an error too, which is told and not guessed.

#[cfg(lanectl_platform = "macos")]
use std::process::Command;
#[cfg(lanectl_platform = "macos")]
use std::time::Duration;

use thiserror::Error;

#[cfg(lanectl_platform = "macos")]
use super::command_output::output_within;
use super::probe_sysinfo::{InFlight, blocking};
use crate::app::ports::ProbeError;
use crate::domain::health::{PressureLevel, Reading};

/// The program that tells the pressure on macOS.
#[cfg(lanectl_platform = "macos")]
const SYSCTL: &str = "/usr/sbin/sysctl";

/// What the sysctl is asked for.
#[cfg(lanectl_platform = "macos")]
const SYSCTL_KEY: &str = "kern.memorystatus_vm_pressure_level";

/// How long the sysctl may take before the read is given up.
#[cfg(lanectl_platform = "macos")]
const SYSCTL_LIMIT: Duration = Duration::from_secs(5);

/// The file of the kernel that tells the pressure on Linux.
#[cfg(lanectl_platform = "linux")]
const PSI_MEMORY: &str = "/proc/pressure/memory";

/// The share (in per cent) of the last 10 seconds in which at least one task
/// waited for memory, from which the stage is `Elevated`. Not measured on a
/// real Linux machine; see the module document for where it comes from.
#[cfg_attr(not(lanectl_platform = "linux"), allow(dead_code))]
pub const ELEVATED_SOME_AVG10: f64 = 10.0;

/// The share (in per cent) of the last 10 seconds in which all tasks waited
/// for memory, from which the stage is `Critical`. Not measured on a real
/// Linux machine; see the module document for where it comes from.
#[cfg_attr(not(lanectl_platform = "linux"), allow(dead_code))]
pub const CRITICAL_FULL_AVG10: f64 = 10.0;

/// Why the pressure could not be read.
#[derive(Debug, Error)]
pub enum PressureFailure {
    /// The sysctl could not be run, was late, or failed.
    #[cfg(lanectl_platform = "macos")]
    #[error("the sysctl that tells the memory pressure gave no answer")]
    NoAnswer,
    /// The sysctl answered a value that is not a stage.
    #[cfg_attr(not(lanectl_platform = "macos"), allow(dead_code))]
    #[error("the sysctl answered {0:?}, which is not a stage of the memory pressure")]
    NotAStage(String),
    /// The file of the kernel could not be read.
    #[cfg(lanectl_platform = "linux")]
    #[error("/proc/pressure/memory could not be read (a kernel without PSI has no such file)")]
    Unreadable(#[source] std::io::Error),
    /// A line of PSI that was needed is not there.
    #[cfg_attr(not(lanectl_platform = "linux"), allow(dead_code))]
    #[error("the `{0}` line of the pressure is missing")]
    MissingLine(&'static str),
    /// The average of a line of PSI is not a finite number.
    #[cfg_attr(not(lanectl_platform = "linux"), allow(dead_code))]
    #[error("the avg10 of the `{0}` line of the pressure is not a number")]
    NotANumber(&'static str),
    /// This platform has no reading of the memory pressure.
    #[cfg(not(lanectl_platform))]
    #[error("this platform has no reading of the memory pressure")]
    Unsupported,
}

/// Reads the stage of the memory pressure of the machine lanectl runs on.
/// Clones share what is in flight.
#[derive(Debug, Clone, Default)]
pub struct PressureProbe {
    in_flight: InFlight,
}

impl PressureProbe {
    /// A fresh read of the stage. The error says why it could not be told.
    ///
    /// # Errors
    ///
    /// [`ProbeError::Pressure`], as the module document lists.
    pub async fn read(&self) -> Result<Reading, ProbeError> {
        blocking(&self.in_flight, read_pressure)
            .await
            .map(Reading::MemoryPressure)
            .map_err(ProbeError::Pressure)
    }
}

/// Reads the stage by the sysctl. Blocks, for the limit of the sysctl at most.
#[cfg(lanectl_platform = "macos")]
fn read_pressure() -> Result<PressureLevel, PressureFailure> {
    let mut command = Command::new(SYSCTL);
    command.args(["-n", SYSCTL_KEY]);
    let text = output_within(command, SYSCTL_LIMIT).ok_or(PressureFailure::NoAnswer)?;
    pressure_from_sysctl(&text)
}

/// Reads the stage from PSI. Blocks.
#[cfg(lanectl_platform = "linux")]
fn read_pressure() -> Result<PressureLevel, PressureFailure> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in blocking())"
    let text = std::fs::read_to_string(PSI_MEMORY).map_err(PressureFailure::Unreadable)?;
    pressure_from_psi(&text)
}

/// There is no reading of the memory pressure here.
#[cfg(not(lanectl_platform))]
fn read_pressure() -> Result<PressureLevel, PressureFailure> {
    Err(PressureFailure::Unsupported)
}

/// The stage that the answer of `kern.memorystatus_vm_pressure_level` stands
/// for: 1 is normal, 2 is warning and 4 is critical. Any other text is an
/// error.
#[cfg_attr(not(lanectl_platform = "macos"), allow(dead_code))]
pub(super) fn pressure_from_sysctl(text: &str) -> Result<PressureLevel, PressureFailure> {
    match text.trim() {
        "1" => Ok(PressureLevel::Normal),
        "2" => Ok(PressureLevel::Elevated),
        "4" => Ok(PressureLevel::Critical),
        other => Err(PressureFailure::NotAStage(other.chars().take(32).collect())),
    }
}

/// The stage that the text of `/proc/pressure/memory` stands for: `Critical`
/// when the `full` average of 10 seconds is at [`CRITICAL_FULL_AVG10`] or more,
/// else `Elevated` when the `some` average is at [`ELEVATED_SOME_AVG10`] or
/// more, else `Normal`. A text without either line, or with an average that is
/// not a finite number, is an error.
#[cfg_attr(not(lanectl_platform = "linux"), allow(dead_code))]
pub(super) fn pressure_from_psi(text: &str) -> Result<PressureLevel, PressureFailure> {
    let some = avg10(text, "some")?;
    let full = avg10(text, "full")?;
    Ok(if full >= CRITICAL_FULL_AVG10 {
        PressureLevel::Critical
    } else if some >= ELEVATED_SOME_AVG10 {
        PressureLevel::Elevated
    } else {
        PressureLevel::Normal
    })
}

/// The `avg10` of the first line that begins with `kind`.
#[cfg_attr(not(lanectl_platform = "linux"), allow(dead_code))]
fn avg10(text: &str, kind: &'static str) -> Result<f64, PressureFailure> {
    let line = text
        .lines()
        .find(|line| line.split_whitespace().next() == Some(kind))
        .ok_or(PressureFailure::MissingLine(kind))?;
    let value = line
        .split_whitespace()
        .find_map(|word| word.strip_prefix("avg10="))
        .ok_or(PressureFailure::NotANumber(kind))?;
    value
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite() && *number >= 0.0)
        .ok_or(PressureFailure::NotANumber(kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sysctl_values_are_the_three_stages() {
        assert_eq!(pressure_from_sysctl("1\n").unwrap(), PressureLevel::Normal);
        assert_eq!(
            pressure_from_sysctl("2\n").unwrap(),
            PressureLevel::Elevated
        );
        assert_eq!(
            pressure_from_sysctl(" 4 ").unwrap(),
            PressureLevel::Critical
        );
    }

    #[test]
    fn any_other_sysctl_text_is_an_error_and_not_a_stage() {
        for text in ["", "\n", "0", "3", "5", "8", "normal", "1 2", "-1", "2.0"] {
            let error = pressure_from_sysctl(text).unwrap_err();
            assert!(matches!(error, PressureFailure::NotAStage(_)), "{text:?}");
        }
    }

    #[test]
    fn a_long_sysctl_text_is_cut_in_the_error() {
        let long = "x".repeat(500);
        let Err(PressureFailure::NotAStage(shown)) = pressure_from_sysctl(&long) else {
            panic!("a stage was not expected");
        };
        assert_eq!(shown.chars().count(), 32);
    }

    fn psi(some: &str, full: &str) -> String {
        format!(
            "some avg10={some} avg60=1.00 avg300=2.00 total=123\n\
             full avg10={full} avg60=0.50 avg300=1.00 total=45\n"
        )
    }

    #[test]
    fn psi_with_little_waiting_is_normal() {
        assert_eq!(
            pressure_from_psi(&psi("0.00", "0.00")).unwrap(),
            PressureLevel::Normal
        );
        assert_eq!(
            pressure_from_psi(&psi("9.99", "0.00")).unwrap(),
            PressureLevel::Normal
        );
    }

    #[test]
    fn psi_with_some_waiting_is_elevated_from_the_threshold() {
        assert_eq!(
            pressure_from_psi(&psi("10.00", "0.00")).unwrap(),
            PressureLevel::Elevated
        );
        assert_eq!(
            pressure_from_psi(&psi("42.50", "9.99")).unwrap(),
            PressureLevel::Elevated
        );
    }

    #[test]
    fn psi_with_full_waiting_is_critical_from_the_threshold() {
        assert_eq!(
            pressure_from_psi(&psi("0.00", "10.00")).unwrap(),
            PressureLevel::Critical
        );
        assert_eq!(
            pressure_from_psi(&psi("80.00", "35.00")).unwrap(),
            PressureLevel::Critical
        );
    }

    #[test]
    fn psi_with_a_line_missing_is_an_error() {
        let only_some = "some avg10=50.00 avg60=1.00 avg300=2.00 total=1\n";
        assert!(matches!(
            pressure_from_psi(only_some),
            Err(PressureFailure::MissingLine("full"))
        ));
        let only_full = "full avg10=50.00 avg60=1.00 avg300=2.00 total=1\n";
        assert!(matches!(
            pressure_from_psi(only_full),
            Err(PressureFailure::MissingLine("some"))
        ));
        assert!(matches!(
            pressure_from_psi(""),
            Err(PressureFailure::MissingLine(_))
        ));
    }

    #[test]
    fn psi_with_an_average_that_is_not_a_number_is_an_error() {
        for bad in ["x", "", "NaN", "inf", "-1.00"] {
            let text = psi(bad, "0.00");
            assert!(
                matches!(
                    pressure_from_psi(&text),
                    Err(PressureFailure::NotANumber("some"))
                ),
                "{bad:?}"
            );
        }
        let no_average = "some avg60=1.00 total=1\nfull avg10=0.00 total=1\n";
        assert!(matches!(
            pressure_from_psi(no_average),
            Err(PressureFailure::NotANumber("some"))
        ));
    }

    #[test]
    fn psi_is_read_by_the_name_of_the_line_and_not_by_its_place() {
        let swapped = "full avg10=20.00 avg60=0.00 avg300=0.00 total=1\n\
                       some avg10=30.00 avg60=0.00 avg300=0.00 total=1\n";
        assert_eq!(pressure_from_psi(swapped).unwrap(), PressureLevel::Critical);
    }
}
