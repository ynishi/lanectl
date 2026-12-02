//! Which processes are zombies, asked of the operating system itself.
//!
//! ```text
//!   macOS  /bin/ps -axo pid=,stat=   (own process group, output captured, under a time limit)
//!            a pid whose `stat` begins with `Z` is a zombie
//!   Linux  /proc/<pid>/stat          the state is the first field after the LAST `)`
//!            (the command in the second field may hold spaces and parentheses)
//!   other  not asked
//! ```
//!
//! # Invariants
//!
//! - The library's own status is not trusted for this: when `proc_pidinfo`
//!   fails, which it does for a zombie, `sysinfo` builds a process with no
//!   status, so a zombie looks like a live process whose directory cannot be
//!   read.
//! - The answer is `None` when the question could not be answered (the program
//!   failed, was late, or printed what is not understood). A caller then takes
//!   no process for a zombie: it never guesses that one is, only that one is
//!   not known to be.
//! - Nothing here is `unsafe`, and nothing is kept between calls.

use std::collections::HashSet;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// The pids that are zombies now, or `None` when that could not be told.
/// Blocks, for `limit` at most.
pub(super) fn zombie_pids(limit: Duration) -> Option<HashSet<u32>> {
    #[cfg(lanectl_platform = "macos")]
    {
        let text = ps_output(limit)?;
        parse_ps(&text)
    }
    #[cfg(lanectl_platform = "linux")]
    {
        let _ = limit;
        proc_zombies()
    }
    #[cfg(not(lanectl_platform))]
    {
        let _ = limit;
        None
    }
}

/// What `/bin/ps -axo pid=,stat=` printed, or `None` when it failed or was late.
#[cfg_attr(not(lanectl_platform = "macos"), allow(dead_code))]
fn ps_output(limit: Duration) -> Option<String> {
    use std::os::unix::process::CommandExt;
    let mut child = Command::new("/bin/ps")
        .args(["-axo", "pid=,stat="])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let read = out.read_to_string(&mut text);
        // The receiver may be gone when the limit passed.
        let _ = send.send(read.map(|_| text));
    });
    match receive.recv_timeout(limit) {
        Ok(Ok(text)) => {
            let status = child.wait().ok()?;
            status.success().then_some(text)
        }
        Ok(Err(_)) | Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

/// The zombie pids in the output of `ps -axo pid=,stat=`; `None` when a line
/// is not understood or there is none.
#[cfg_attr(not(lanectl_platform = "macos"), allow(dead_code))]
pub(super) fn parse_ps(text: &str) -> Option<HashSet<u32>> {
    let mut zombies = HashSet::new();
    let mut lines = 0usize;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let mut words = line.split_whitespace();
        let pid: u32 = words.next()?.parse().ok()?;
        let stat = words.next()?;
        lines += 1;
        if stat.starts_with('Z') {
            zombies.insert(pid);
        }
    }
    (lines > 0).then_some(zombies)
}

/// The state letter of `/proc/<pid>/stat`: the first character after the last
/// `)`. `None` when the text has no such place.
#[cfg_attr(not(lanectl_platform = "linux"), allow(dead_code))]
pub(super) fn proc_state(stat: &str) -> Option<char> {
    let after = stat.get(stat.rfind(')')? + 1..)?;
    after.trim_start().chars().next()
}

/// What one read of `/proc/<pid>/stat` says.
#[cfg_attr(not(lanectl_platform = "linux"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StatAnswer {
    /// The state is `Z`.
    Zombie,
    /// It is another state, or the process is gone (no such file).
    NotZombie,
    /// It could not be told: any other failure, or a text with no state.
    Unknown,
}

/// The one decision about a read of `/proc/<pid>/stat`: only "no such file or
/// directory" (the process ended meanwhile) is "not a zombie"; every other
/// failure is not known.
#[cfg_attr(not(lanectl_platform = "linux"), allow(dead_code))]
pub(super) fn stat_answer(read: Result<&str, std::io::ErrorKind>) -> StatAnswer {
    match read {
        Ok(text) => match proc_state(text) {
            Some('Z') => StatAnswer::Zombie,
            Some(_) => StatAnswer::NotZombie,
            None => StatAnswer::Unknown,
        },
        Err(std::io::ErrorKind::NotFound) => StatAnswer::NotZombie,
        Err(_) => StatAnswer::Unknown,
    }
}

/// The zombies among the entries of `/proc`; `None` when it cannot be read, or
/// when any entry could not be told.
#[cfg(lanectl_platform = "linux")]
fn proc_zombies() -> Option<HashSet<u32>> {
    // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in list_all)"
    let entries = std::fs::read_dir("/proc").ok()?;
    let mut zombies = HashSet::new();
    for entry in entries {
        // An entry that cannot be read means the answer cannot be told.
        let entry = entry.ok()?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        // arch-lint: allow(no-sync-io) reason="runs on the blocking pool (spawn_blocking in list_all)"
        let read = std::fs::read_to_string(entry.path().join("stat"));
        let answer = match &read {
            Ok(text) => stat_answer(Ok(text)),
            Err(error) => stat_answer(Err(error.kind())),
        };
        match answer {
            StatAnswer::Zombie => {
                zombies.insert(pid);
            }
            StatAnswer::NotZombie => {}
            StatAnswer::Unknown => return None,
        }
    }
    Some(zombies)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ps_output_gives_the_zombies_and_refuses_what_it_does_not_understand() {
        let text = "    1 Ss\n 4589 Z+\n  77 S\n 9 Zs\n";
        assert_eq!(parse_ps(text), Some(HashSet::from([4589, 9])));
        assert_eq!(parse_ps(" 1 S\n"), Some(HashSet::new()));
        assert_eq!(parse_ps(""), None);
        assert_eq!(parse_ps("x S\n"), None);
        assert_eq!(parse_ps("12\n"), None);
    }

    #[test]
    fn only_no_such_file_means_not_a_zombie_and_any_other_failure_is_not_known() {
        use std::io::ErrorKind::{NotFound, PermissionDenied};
        assert_eq!(stat_answer(Ok("1 (x) Z 0")), StatAnswer::Zombie);
        assert_eq!(stat_answer(Ok("1 (x) S 0")), StatAnswer::NotZombie);
        assert_eq!(stat_answer(Err(NotFound)), StatAnswer::NotZombie);
        assert_eq!(stat_answer(Err(PermissionDenied)), StatAnswer::Unknown);
        assert_eq!(stat_answer(Ok("garbage")), StatAnswer::Unknown);
    }

    #[test]
    fn the_state_is_read_after_the_last_parenthesis() {
        assert_eq!(proc_state("12 (bash) S 1 2"), Some('S'));
        assert_eq!(proc_state("12 (a b) (c) Z 1"), Some('Z'));
        assert_eq!(proc_state("12 (weird) name) Z 1"), Some('Z'));
        assert_eq!(proc_state("no parenthesis"), None);
        assert_eq!(proc_state("12 (x)"), None);
    }
}
