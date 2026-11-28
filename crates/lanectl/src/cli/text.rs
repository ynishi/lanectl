//! The text a person or a script reads on stdout.
//!
//! ```text
//!   run         nothing: the command's own output is the output
//!   acquire     the lease id, alone on one line, so `LEASE=$(lanectl acquire ..)` works
//!   release     "released <id>" or "already released"
//!   heartbeat   "renewed <id>"
//!   status      each lane with its leases, the leases the next command reclaims,
//!               and the line of waiting jobs with where each stands; then one
//!               line saying whether the daemon runs, and the guard's block:
//!               the builds outside a lease, what was cleared lately and how
//!               many builds ran below each lease; then the health block: one
//!               line when nothing is watched, otherwise one line for each
//!               watched resource
//!   daemon      nothing: it runs until a signal and has no result to print
//!   config show one `key = value` per line, with `(origin)` after it if asked
//! ```
//!
//! # Invariants
//!
//! - What did not go as asked (no slot, a lease that cannot be released) is
//!   not on stdout: it is explained on stderr (see [`super::explain`]), so a
//!   script that captures stdout never takes an explanation for a result.
//! - A line is made from the values the use case returned. Which lease
//!   expires, which job has a slot and why a job waits were decided by the
//!   domain; this module words them.
//! - Times are UTC to the second, `YYYY-MM-DDTHH:MM:SSZ`.

use std::fmt::Write as _;

use lanectl::app::settings::ConfigValue;
use lanectl::app::{
    AcquireReport, ConfigLine, DaemonStatus, ExpiringLease, GuardStatus, HealthStatus, LaneStatus,
    LoadStatus, StatusReport, WaitingEntry, WatchedStatus,
};
use lanectl::domain::guard::{GuardMode, ProcessPattern, Sighting, SightingEnd, SightingState};
use lanectl::domain::health::{DiskReaction, GaugeView, ProbeView, Subject};
use lanectl::domain::job::{CommandLine, JobState, Work, WorkKind};
use lanectl::domain::lane::LaneKind;
use lanectl::domain::lease::{ActiveLease, LeaseExpiry};
use lanectl::domain::queue::{HeartbeatDecision, Placement, ReleaseDecision, WaitReason};
use lanectl::domain::time::Timestamp;

use super::exit::CliOutcome;

/// The text for stdout: every line ends with a newline, and the text is empty
/// when there is nothing to say.
pub fn stdout_text(outcome: &CliOutcome) -> String {
    match outcome {
        CliOutcome::Help(text) => format!("{}\n", text.trim_end()),
        CliOutcome::Run(_) => String::new(),
        CliOutcome::Acquire(AcquireReport::Granted { lease }) => format!("{lease}\n"),
        CliOutcome::Acquire(_) => String::new(),
        CliOutcome::Release(ReleaseDecision::Released { lease, .. }) => {
            format!("released {}\n", lease.id())
        }
        CliOutcome::Release(ReleaseDecision::AlreadyReleased) => "already released\n".to_owned(),
        CliOutcome::Release(_) => String::new(),
        CliOutcome::Heartbeat(HeartbeatDecision::Renewed(lease)) => {
            format!("renewed {}\n", lease.id())
        }
        CliOutcome::Heartbeat(_) => String::new(),
        CliOutcome::Status(report) => status_text(report),
        CliOutcome::Daemon(_) => String::new(),
        CliOutcome::ConfigShow(lines) => config_text(lines),
    }
}

/// The name of a lane kind, as written in the settings file.
pub fn lane_kind(kind: LaneKind) -> &'static str {
    kind.name()
}

/// Why a job has no slot, in words.
pub fn wait_reason_text(reason: &WaitReason) -> String {
    match reason {
        WaitReason::NoFreeSlot { holders } if holders.is_empty() => "every slot is held".to_owned(),
        WaitReason::NoFreeSlot { holders } => {
            let names: Vec<String> = holders.iter().map(ToString::to_string).collect();
            format!("every slot is held (by {})", names.join(", "))
        }
        WaitReason::BehindOthers => "free slots are taken by the jobs ahead".to_owned(),
        WaitReason::NoCapableLane => "no lane runs this class".to_owned(),
        WaitReason::LaneOff => "every lane that runs this class is turned off".to_owned(),
    }
}

/// Why a lease is about to be reclaimed, in words.
pub fn lease_expiry_text(reason: LeaseExpiry) -> &'static str {
    match reason {
        LeaseExpiry::OwnerGone => "its holder's process is gone",
        LeaseExpiry::OwnerReplaced => "its holder's process id was taken by another process",
        LeaseExpiry::HeartbeatOverdue => "its heartbeat is overdue",
    }
}

fn work_kind(kind: WorkKind) -> &'static str {
    kind.name()
}

fn status_text(report: &StatusReport) -> String {
    let mut text = String::new();
    for lane in &report.lanes {
        lane_text(&mut text, lane);
    }
    if !report.expiring.is_empty() {
        text.push_str("expiring\n");
        for expiring in &report.expiring {
            let _ = writeln!(text, "  {}", expiring_text(expiring));
        }
    }
    if report.waiting.is_empty() {
        text.push_str("waiting: none\n");
    } else {
        text.push_str("waiting\n");
        for (index, entry) in report.waiting.iter().enumerate() {
            waiting_text(&mut text, index + 1, entry);
        }
    }
    let _ = writeln!(text, "{}", daemon_text(&report.daemon));
    guard_text(&mut text, &report.guard);
    health_text(&mut text, &report.health);
    text
}

/// What one watched resource is called on a line: the disk by the path it is
/// watched at, the others by their name.
fn watched_label(watched: &WatchedStatus) -> String {
    let name = watched.subject.kind().name();
    match &watched.subject {
        Subject::Disk { path } => format!("{name} {path}"),
        Subject::Memory | Subject::Swap => name.to_owned(),
    }
}

/// Where one watched resource stands, in words.
fn watched_text(watched: &WatchedStatus) -> String {
    let short = |since, reported| {
        let reported = if reported {
            "alerting"
        } else {
            "not yet reported"
        };
        format!("short since {} ({reported})", utc(since))
    };
    let gauge = match watched.gauge {
        GaugeView::NotRead => "not read yet".to_owned(),
        GaugeView::Ok => "ok".to_owned(),
        GaugeView::Short { since, reported } => short(since, reported),
    };
    match (watched.probe, watched.gauge) {
        (ProbeView::Readable, _) => gauge,
        (ProbeView::Failing { since }, GaugeView::Short { .. }) => {
            format!("cannot be read since {} (last known: {gauge})", utc(since))
        }
        (ProbeView::Failing { since }, GaugeView::NotRead) => {
            format!("{gauge} (cannot be read since {})", utc(since))
        }
        (ProbeView::Failing { since }, GaugeView::Ok) => {
            format!("cannot be read since {}", utc(since))
        }
    }
}

/// The health check's block, which ends the text of `status`: one line saying
/// nothing is watched, or a header and one line for each watched resource (and,
/// when the daemon is not running, that they are as of its last round). Which
/// resources are listed and whether they are current is decided in
/// [`HealthStatus`]; this only words it.
fn health_text(text: &mut String, health: &HealthStatus) {
    if health.watched.is_empty() {
        text.push_str("health: nothing watched\n");
        return;
    }
    let stale = if health.is_stale() {
        " as of the daemon's last round (the daemon is not running)"
    } else {
        ""
    };
    let _ = writeln!(text, "health:{stale}");
    for watched in &health.watched {
        let _ = writeln!(
            text,
            "  {}: {}",
            watched_label(watched),
            watched_text(watched)
        );
    }
}

/// The program and arguments of a sighted process, as one command line.
fn command_text(sighting: &Sighting) -> String {
    let command = sighting.command();
    let mut words = vec![command.program.clone()];
    words.extend(command.args.iter().cloned());
    words.join(" ")
}

fn sighting_text(sighting: &Sighting) -> String {
    format!(
        "pid {} {} (recipe {}), outside since {}",
        sighting.process().pid(),
        command_text(sighting),
        sighting.recipe(),
        utc(sighting.began_at()),
    )
}

/// Why a sighting ended, in words.
fn sighting_end_text(end: SightingEnd) -> &'static str {
    match end {
        SightingEnd::CoveredLater => "a lease covers it now",
        SightingEnd::NoLongerJudged => "it is no longer one the guard judges",
        SightingEnd::ExitedItself => "it ended",
        SightingEnd::GuardOff => "the guard was turned off",
    }
}

fn cleared_text(sighting: &Sighting) -> String {
    let ended = match sighting.state() {
        SightingState::Ended { at, end } => {
            format!(", cleared {} ({})", utc(at), sighting_end_text(end))
        }
        SightingState::Suspected { .. } | SightingState::Flagged { .. } => String::new(),
    };
    format!("{}{ended}", sighting_text(sighting))
}

fn load_text(status: &LoadStatus) -> String {
    format!(
        "lease {} {} {}: build entries seen in {} rounds, 2 or more at once in {}, at most {}",
        status.lease,
        status.owner,
        work_kind(status.kind),
        status.load.ticks_with_entries,
        status.load.ticks_shared,
        status.load.max_entries,
    )
}

/// The guard's block, which ends the text of `status`: a line saying what it
/// found outside a lease (and, when the daemon is not running, that this is as
/// of its last round), then each such build, what was cleared lately and how
/// many builds ran below each lease. Which of them are shown is decided in
/// [`GuardStatus`]; this only words it.
fn guard_text(text: &mut String, guard: &GuardStatus) {
    let found = match (guard.mode, guard.strays.len()) {
        (GuardMode::Off, _) => "guard: off".to_owned(),
        (GuardMode::Shadow, 0) => "guard: shadow, nothing outside a lease".to_owned(),
        (GuardMode::Shadow, 1) => "guard: shadow, 1 build outside a lease".to_owned(),
        (GuardMode::Shadow, count) => format!("guard: shadow, {count} builds outside a lease"),
    };
    // Strays that a daemon that is not running left are from its last round.
    let stale = if guard.current || guard.strays.is_empty() {
        ""
    } else {
        " as of the daemon's last round (the daemon is not running)"
    };
    let _ = writeln!(text, "{found}{stale}");
    for stray in &guard.strays {
        let _ = writeln!(text, "  {}", sighting_text(stray));
    }
    if !guard.recently_cleared.is_empty() {
        text.push_str("recently cleared\n");
        for cleared in &guard.recently_cleared {
            let _ = writeln!(text, "  {}", cleared_text(cleared));
        }
    }
    if !guard.loads.is_empty() {
        text.push_str("lease loads\n");
        for load in &guard.loads {
            let _ = writeln!(text, "  {}", load_text(load));
        }
    }
}

/// The one line about the daemon that ends the text of `status`.
fn daemon_text(daemon: &DaemonStatus) -> String {
    match daemon {
        DaemonStatus::NeverRan => "daemon: never started".to_owned(),
        DaemonStatus::Running { beat } => {
            let pid = beat
                .process()
                .map_or_else(String::new, |process| format!(" (pid {})", process.pid()));
            format!("daemon: running{pid}, last round {}", utc(beat.beat_at()))
        }
        DaemonStatus::NotRunning { beat } => {
            format!("daemon: not running (last round {})", utc(beat.beat_at()))
        }
        DaemonStatus::Unknown { beat } => format!(
            "daemon: unknown (its process could not be read; last round {})",
            utc(beat.beat_at())
        ),
    }
}

fn lane_text(text: &mut String, lane: &LaneStatus) {
    let capacities: Vec<String> = lane
        .capacities
        .iter()
        .map(|(class, capacity)| format!("{class} {}", capacity.get()))
        .collect();
    let _ = writeln!(
        text,
        "lane {} ({}) capacity: {}",
        lane.name,
        lane_kind(lane.kind),
        capacities.join(", ")
    );
    if lane.leases.is_empty() {
        text.push_str("  no leases\n");
    }
    for lease in &lane.leases {
        let _ = writeln!(text, "  {}", lease_text(lease));
    }
}

fn lease_text(lease: &ActiveLease) -> String {
    format!(
        "{}  {}  {}  {}  since {}, last heartbeat {}",
        lease.id(),
        lease.holder().name(),
        lease.class(),
        work_kind(lease.kind()),
        utc(lease.granted_at()),
        utc(lease.heartbeat_at()),
    )
}

fn expiring_text(expiring: &ExpiringLease) -> String {
    format!(
        "{}  on lane {}: {}; the next command reclaims it",
        lease_text(&expiring.lease),
        expiring.lease.lane(),
        lease_expiry_text(expiring.reason),
    )
}

fn waiting_text(text: &mut String, position: usize, entry: &WaitingEntry) {
    let job = &entry.job;
    let work = match job.work() {
        Work::Command(line) => {
            let mut words = vec![line.program().to_owned()];
            words.extend(line.args().iter().cloned());
            format!("command: {}", words.join(" "))
        }
        Work::Manual { what } => format!("manual: {what}"),
    };
    let queued = match job.state() {
        JobState::Queued { queued_at, .. } => format!(", queued {}", utc(*queued_at)),
        _ => String::new(),
    };
    let _ = writeln!(
        text,
        "  {position}. {}  {}  {}  priority {}  {work}{queued}",
        job.id(),
        job.owner().name(),
        job.class(),
        job.priority().get(),
    );
    let placement = match &entry.placement {
        Placement::Open { lane } => format!("a slot is free on lane {lane}"),
        Placement::Waiting { ahead, reason } => {
            format!("{}; {ahead} ahead", wait_reason_text(reason))
        }
    };
    let _ = writeln!(text, "     {placement}");
}

fn config_text(lines: &[ConfigLine]) -> String {
    let mut text = String::new();
    for line in lines {
        let _ = write!(text, "{} = {}", line.key, value_text(&line.value));
        if let Some(layer) = line.layer {
            let _ = write!(text, "  ({})", layer.as_str());
        }
        text.push('\n');
    }
    text
}

fn value_text(value: &ConfigValue) -> String {
    match value {
        ConfigValue::Class(class) => class.to_string(),
        ConfigValue::Priority(priority) => priority.get().to_string(),
        ConfigValue::Span(span) => seconds_text(span.as_micros()),
        ConfigValue::Capacity(capacity) => capacity.get().to_string(),
        ConfigValue::Kind(kind) => lane_kind(*kind).to_owned(),
        ConfigValue::Patterns(patterns) => {
            let quoted: Vec<String> = patterns.iter().map(|p| format!("{p:?}")).collect();
            format!("[{}]", quoted.join(", "))
        }
        ConfigValue::Text(text) => text.clone(),
        ConfigValue::GuardMode(mode) => mode.name().to_owned(),
        ConfigValue::Processes(patterns) => {
            let shown: Vec<String> = patterns.iter().map(pattern_text).collect();
            format!("[{}]", shown.join(", "))
        }
        ConfigValue::Size(size) => size.unit_text(),
        ConfigValue::Path(path) => path.display().to_string(),
        ConfigValue::Commands(commands) => {
            let shown: Vec<String> = commands.iter().map(command_action_text).collect();
            format!("[{}]", shown.join(", "))
        }
        ConfigValue::Reactions(reactions) => {
            let shown: Vec<String> = reactions
                .iter()
                .map(|reaction| match reaction {
                    DiskReaction::Command(line) => command_action_text(line),
                })
                .collect();
            format!("[{}]", shown.join(", "))
        }
    }
}

/// A command as the settings file writes it in an `on_alert` list.
fn command_action_text(line: &CommandLine) -> String {
    let mut words = vec![format!("{:?}", line.program())];
    words.extend(line.args().iter().map(|arg| format!("{arg:?}")));
    format!("{{ do = \"command\", argv = [{}] }}", words.join(", "))
}

/// A process pattern as the settings file writes it, leaving out the lists
/// that are empty.
fn pattern_text(pattern: &ProcessPattern) -> String {
    let list = |words: &[String]| {
        let quoted: Vec<String> = words.iter().map(|word| format!("{word:?}")).collect();
        format!("[{}]", quoted.join(", "))
    };
    let mut parts = vec![format!("program = {}", list(pattern.program()))];
    if !pattern.any_arg().is_empty() {
        parts.push(format!("any_arg = {}", list(pattern.any_arg())));
    }
    if !pattern.no_arg().is_empty() {
        parts.push(format!("no_arg = {}", list(pattern.no_arg())));
    }
    format!("{{ {} }}", parts.join(", "))
}

/// A length of time in seconds, with a fraction only when there is one.
fn seconds_text(micros: u64) -> String {
    let (secs, rest) = (micros / 1_000_000, micros % 1_000_000);
    if rest == 0 {
        return format!("{secs}s");
    }
    let fraction = format!("{rest:06}");
    format!("{secs}.{}s", fraction.trim_end_matches('0'))
}

/// A time as `YYYY-MM-DDTHH:MM:SSZ`, in UTC.
fn utc(at: Timestamp) -> String {
    let seconds = at.as_micros().div_euclid(1_000_000);
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// The calendar date of a day count since 1970-01-01 (proleptic Gregorian).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::testkit;
    use lanectl::app::Layer;
    use lanectl::domain::time::Span;

    #[test]
    fn a_time_is_written_in_utc() {
        assert_eq!(utc(Timestamp::from_micros(0)), "1970-01-01T00:00:00Z");
        let known = Timestamp::from_micros(1_700_000_000_000_000);
        assert_eq!(utc(known), "2023-11-14T22:13:20Z");
        let leap_day = Timestamp::from_micros(1_709_164_800_000_000);
        assert_eq!(utc(leap_day), "2024-02-29T00:00:00Z");
    }

    #[test]
    fn a_length_of_time_shows_a_fraction_only_when_it_has_one() {
        assert_eq!(seconds_text(10_000_000), "10s");
        assert_eq!(seconds_text(500_000), "0.5s");
        assert_eq!(seconds_text(2_250_000), "2.25s");
    }

    #[test]
    fn acquire_prints_the_lease_id_alone_on_one_line() {
        let (_, lease) = testkit::granted();
        let granted = CliOutcome::Acquire(AcquireReport::Granted { lease: lease.id() });
        assert_eq!(stdout_text(&granted), format!("{}\n", lease.id()));
        let busy = AcquireReport::Busy {
            ahead: 0,
            reason: WaitReason::BehindOthers,
        };
        assert_eq!(stdout_text(&CliOutcome::Acquire(busy)), "");
    }

    #[test]
    fn status_lists_the_leases_and_the_line() {
        let (mut queue, lease) = testkit::granted();
        let job = testkit::waiting_behind(&mut queue);
        let mut report = testkit::status_holding(lease.clone());
        report.waiting.push(WaitingEntry {
            job: job.clone(),
            placement: Placement::Waiting {
                ahead: 0,
                reason: WaitReason::NoFreeSlot {
                    holders: vec![lease.holder().name().clone()],
                },
            },
        });
        let text = stdout_text(&CliOutcome::Status(report));
        let expected = format!(
            "lane local (local) capacity: build 1\n\
             \x20 {lease}  alpha  build  manual  since 1970-01-01T00:00:01Z, last heartbeat 1970-01-01T00:00:01Z\n\
             waiting\n\
             \x20 1. {job}  beta  build  priority 3  manual: testing, queued 1970-01-01T00:00:05Z\n\
             \x20    every slot is held (by alpha); 0 ahead\n\
             daemon: never started\n\
             guard: shadow, nothing outside a lease\n\
             health: nothing watched\n",
            lease = lease.id(),
            job = job.id(),
        );
        assert_eq!(text, expected);
    }

    #[test]
    fn a_lease_the_next_command_reclaims_says_why_and_that() {
        let (_, lease) = testkit::granted();
        let mut report = testkit::status_holding(lease.clone());
        report.lanes.clear();
        report.expiring.push(ExpiringLease {
            lease,
            reason: LeaseExpiry::OwnerGone,
        });
        let text = stdout_text(&CliOutcome::Status(report));
        assert!(
            text.contains("its holder's process is gone; the next command reclaims it"),
            "{text}"
        );
    }

    #[test]
    fn config_lines_show_the_layer_only_when_it_is_known() {
        let line = |layer| ConfigLine {
            key: "timing.poll_interval".into(),
            value: ConfigValue::Span(Span::from_secs(2)),
            layer,
        };
        let without = stdout_text(&CliOutcome::ConfigShow(vec![line(None)]));
        assert_eq!(without, "timing.poll_interval = 2s\n");
        let with = stdout_text(&CliOutcome::ConfigShow(vec![line(Some(Layer::Env))]));
        assert_eq!(with, "timing.poll_interval = 2s  (env)\n");
    }
}
