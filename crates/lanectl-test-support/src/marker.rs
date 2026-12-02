//! The marker a test puts on its own processes.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// A number that only one caller gives to `sleep` (or to a shell). The integer
/// part is `90 + n`: the seconds a `sleep` with it lives if a failed test leaves
/// it behind, well over the ten seconds a test waits. What is not found on any
/// other process is the fraction: the id of this process, the time and a count
/// of the markers this process has given. The time alone is not enough: the
/// clock ticks coarsely, so tests that run on several threads often draw the
/// same instant. The fraction has a fixed width, so no marker is the start of
/// another, and the process pattern matches the whole argument.
pub fn marker(n: u32) -> String {
    static GIVEN: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    let given = GIVEN.fetch_add(1, Ordering::Relaxed);
    format!(
        "{}.{:03}{nanos:09}{given:04}",
        90 + n,
        std::process::id() % 1000
    )
}
