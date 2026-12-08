//! The words of keeps: `keep`, `unkeep`, the keeps `status` lists, and the
//! reason a workspace was left alone for a keep.
//!
//! ```text
//!   keep    kept <path>  by <owner>, until <time>          (or without `, until ..` when it has no end)
//!           kept <path>  by <owner>, until unused for <secs>s (lapses at <time> at the earliest)
//!                                                          (an idle keep: <time> is its declaration plus <secs>;
//!                                                           a later use of its place moves the lapse later)
//!             (replaces <owner>'s keep until <time>)       (when it replaced one)
//!   unkeep  unkept <path>  by <owner>
//!             still kept: <path>  by <other>, until <time> (one line for each keep that still names the path)
//!           nothing to unkeep: <owner> has no keep on <path>
//!   status  keeps
//!             <path>  by <owner>, until <time>
//!             <path>  by <owner>, until unused for <secs>s (lapses at <time> at the earliest)
//!             <path>  from the settings (cleanup.keep)
//!   clean   kept: <owner> asked to keep <path> (until <time>)   (or (until unused for <secs>s))
//!           kept: could not tell whether the keep on <path> (<owner>) covers it
//!                 (<owner> is `cleanup.keep` for a line of the settings)
//!           (a keep inside a workspace is no reason to keep the workspace: the
//!            rest of it is cleaned, and the directory that holds the keep is
//!            reported as `kept <dir> (<recipe>): .. inside it ..`)
//!           kept: no job of lanectl is known in it, and the time its output was written is not trusted ..
//!           kept: when it was last used could not be told ..
//! ```
//!
//! # Invariants
//!
//! - Every line is made from the values the use case returned; which keeps
//!   count, which one a reason names and what became of an owner's keep were
//!   decided by the domain. A keep is named by its path and its owner (the
//!   settings by their key), by its id only when the id is all there is (see
//!   below).
//! - A reason that names a keep (a keep that covers the workspace, or one whose
//!   path could not be read) is told who asked for it from the keeps the
//!   workspace was judged against
//!   ([`Keeps::find`](lanectl::domain::cleanup::Keeps::find) of
//!   [`WorkspaceReport::keeps`]); a reference that is not among them (which the
//!   use case does not produce) is worded by what the reference carries, the
//!   same as the JSON shows it: the path of a settings line, the id of a
//!   declared keep. The names of the settings in these words come from
//!   [`CleanupKey`], not from text written here.
//! - The keeps `status` lists are worded from the form its JSON holds them in
//!   ([`KeepDto`]), with the same words as a [`Keep`]: `status` reads its text
//!   from that form alone.

use lanectl::app::settings::key::{self, CleanupKey};
use lanectl::app::{UnkeepReport, WorkspaceReport};
use lanectl::domain::cleanup::{
    CleanMode, Declaration, DeclaredKeep, Keep, KeepEnd, KeepLookup, KeepReason, KeepRef,
};
use lanectl::domain::time::{Span, Timestamp};

use super::utc;
use crate::cli::dto::keep::KeepDto;

/// What the settings call themselves where a keep is told whose it is; the
/// key is [`CleanupKey::Keep`]'s, so a rename of it reaches this text.
fn settings_name() -> String {
    format!("the settings ({})", CleanupKey::Keep.key())
}

/// How a declared keep ends, in words: `until <time>`, `until unused for
/// <secs>s`, or `None` for a keep that does not end.
fn end_words(keep: &DeclaredKeep) -> Option<String> {
    match keep.end {
        KeepEnd::Never => None,
        KeepEnd::At(until) => Some(format!("until {}", utc(until))),
        KeepEnd::Idle(idle) => Some(format!("until unused for {}s", idle.as_secs())),
    }
}

/// One keep as a line: its path, and who asked for it and until when.
pub(super) fn keep_line(keep: &Keep) -> String {
    match keep {
        Keep::Settings { path } => format!("{path}  from {}", settings_name()),
        Keep::Declared(declared) => declared_line(declared),
    }
}

/// `<path>  by <owner>`, then how it ends, and for an idle keep the earliest
/// moment it can lapse (its declaration plus its span; a use of its place after
/// the declaration moves the lapse later).
fn declared_line(keep: &DeclaredKeep) -> String {
    let end = end_words(keep).map_or_else(String::new, |words| format!(", {words}"));
    let lapse = keep.lapses_if_unused().map_or_else(String::new, |at| {
        format!(" (lapses at {} at the earliest)", utc(at))
    });
    format!("{}  by {}{end}{lapse}", keep.path, keep.owner)
}

/// One keep `status` lists, as a line, from the form `status` holds it in: the
/// same words as [`keep_line`]. A keep that is only an id (which `status` does
/// not list) is that id.
pub(super) fn status_keep_line(keep: &KeepDto) -> String {
    match keep {
        KeepDto::Settings { path } => format!("{path}  from {}", settings_name()),
        KeepDto::Declared {
            path,
            owner,
            until_micros,
            idle_micros,
            lapses_if_unused_micros,
            ..
        } => {
            let end = match (until_micros, idle_micros) {
                (Some(until), _) => format!(", until {}", utc(Timestamp::from_micros(*until))),
                (None, Some(idle)) => {
                    format!(", until unused for {}s", Span::from_micros(*idle).as_secs())
                }
                (None, None) => String::new(),
            };
            let lapse = lapses_if_unused_micros.map_or_else(String::new, |at| {
                format!(
                    " (lapses at {} at the earliest)",
                    utc(Timestamp::from_micros(at))
                )
            });
            format!("{path}  by {owner}{end}{lapse}")
        }
        KeepDto::Unlisted { id } => id.clone(),
    }
}

/// The text of `keep`.
pub(super) fn declaration_text(declaration: &Declaration) -> String {
    let mut text = format!("kept {}\n", declared_line(&declaration.keep));
    if let Some(before) = &declaration.replaced {
        let was = end_words(before).unwrap_or_else(|| "that had no end".to_owned());
        text.push_str(&format!("  (replaces {}'s keep {was})\n", before.owner));
    }
    text
}

/// The text of `unkeep`.
pub(super) fn unkept_text(report: &UnkeepReport) -> String {
    let mut text = match &report.removed {
        Some(_) => format!("unkept {}  by {}\n", report.path, report.owner),
        None => format!(
            "nothing to unkeep: {} has no keep on {}\n",
            report.owner, report.path
        ),
    };
    for standing in &report.standing {
        text.push_str(&format!("  still kept: {}\n", keep_line(standing)));
    }
    text
}

/// Why a workspace was left alone, in words.
pub(super) fn reason_text(reason: &KeepReason, report: &WorkspaceReport) -> String {
    match reason {
        KeepReason::ModeOff => format!(
            "cleaning is off ({} = \"{}\")",
            CleanupKey::Mode.key(),
            CleanMode::Off.name()
        ),
        KeepReason::Declared(reference) => match report.keeps.find(reference) {
            KeepLookup::Found(Keep::Settings { path })
            | KeepLookup::Unlisted(KeepRef::Settings(path)) => {
                format!("{} say to keep {path}", settings_name())
            }
            KeepLookup::Found(Keep::Declared(declared)) => {
                let until =
                    end_words(declared).map_or_else(String::new, |words| format!(" ({words})"));
                format!("{} asked to keep {}{until}", declared.owner, declared.path)
            }
            KeepLookup::Unlisted(KeepRef::Declared(id)) => {
                format!("the keep {id} covers it, or is inside it")
            }
        },
        KeepReason::KeepUnknown(reference) => match report.keeps.find(reference) {
            KeepLookup::Found(keep) => {
                let owner = keep
                    .owner()
                    .map_or_else(|| CleanupKey::Keep.key().to_owned(), ToString::to_string);
                format!(
                    "could not tell whether the keep on {} ({owner}) covers it",
                    keep.path()
                )
            }
            KeepLookup::Unlisted(KeepRef::Settings(path)) => format!(
                "could not tell whether the keep on {path} ({}) covers it",
                CleanupKey::Keep.key()
            ),
            KeepLookup::Unlisted(KeepRef::Declared(id)) => {
                format!("whether the keep {id} covers it could not be told")
            }
        },
        KeepReason::ActivityUnknown => {
            "when it was last used could not be told (a directory of it, or the time of its output, could not be read)"
                .to_owned()
        }
        KeepReason::NotTracked => format!(
            "no job of lanectl is known in it, and the time its output was written is not trusted to show a build ({})",
            key::recipe_output_clock("<recipe>")
        ),
        KeepReason::RecentlyUsed => {
            format!("used less than {} ago", CleanupKey::IdleAfter.key())
        }
        KeepReason::OtherVolume => "on another volume than the one that ran short".to_owned(),
        KeepReason::VolumeUnknown => "which volume it is on could not be told".to_owned(),
        KeepReason::Busy => {
            "a build, or a process of a build system, runs in it or in a workspace that overlaps it"
                .to_owned()
        }
        KeepReason::BusyUnknown => {
            "whether a build runs in it or in a workspace that overlaps it could not be told"
                .to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lanectl::domain::cleanup::{KeepPath, KeepRef, Keeps};
    use lanectl::domain::ids::{KeepId, OwnerName, WorkspaceKey};
    use lanectl::domain::time::{Span, Timestamp};

    fn declared(n: u128, path: &str, owner: &str, until: Option<i64>) -> DeclaredKeep {
        DeclaredKeep {
            id: KeepId::new(uuid::Uuid::from_u128(n)),
            path: KeepPath::new(path).unwrap(),
            owner: OwnerName::new(owner).unwrap(),
            at: Timestamp::from_micros(0),
            end: until.map_or(KeepEnd::Never, |secs| {
                KeepEnd::At(Timestamp::from_micros(secs * 1_000_000))
            }),
        }
    }

    /// A keep declared at 1_700_000_000 s that lapses after `idle` seconds
    /// unused.
    fn idle(n: u128, path: &str, owner: &str, idle: u64) -> DeclaredKeep {
        DeclaredKeep {
            at: Timestamp::from_micros(1_700_000_000 * 1_000_000),
            end: KeepEnd::Idle(Span::from_secs(idle)),
            ..declared(n, path, owner, None)
        }
    }

    #[test]
    fn an_idle_keep_says_its_span_and_the_earliest_moment_it_lapses() {
        let one = Keep::Declared(idle(1, "/w/a", "alpha", 3600));
        assert_eq!(
            keep_line(&one),
            "/w/a  by alpha, until unused for 3600s (lapses at 2023-11-14T23:13:20Z at the earliest)"
        );
        let renewed = Declaration {
            keep: idle(1, "/w/a", "alpha", 60),
            replaced: Some(idle(1, "/w/a", "alpha", 3600)),
        };
        assert_eq!(
            declaration_text(&renewed),
            "kept /w/a  by alpha, until unused for 60s (lapses at 2023-11-14T22:14:20Z at the earliest)\n  (replaces alpha's keep until unused for 3600s)\n"
        );
        let report = judged(vec![idle(2, "/w/a", "beta", 60)], []);
        let by_id = KeepReason::Declared(KeepRef::Declared(KeepId::new(uuid::Uuid::from_u128(2))));
        assert_eq!(
            reason_text(&by_id, &report),
            "beta asked to keep /w/a (until unused for 60s)"
        );
    }

    fn line(path: &str) -> Keep {
        Keep::Settings {
            path: KeepPath::new(path).unwrap(),
        }
    }

    /// The report of a workspace judged against `declared` and the `lines` of
    /// the settings.
    fn judged<const N: usize>(declared: Vec<DeclaredKeep>, lines: [&str; N]) -> WorkspaceReport {
        WorkspaceReport {
            workspace: WorkspaceKey::new("/w/a").unwrap(),
            removed: Vec::new(),
            kept: Vec::new(),
            keeps: Keeps::new(declared, lines.map(|raw| KeepPath::new(raw).unwrap())),
            tools: Vec::new(),
        }
    }

    #[test]
    fn a_keep_is_a_line_with_its_path_its_owner_and_its_end() {
        let until = Keep::Declared(declared(1, "/w/a", "alpha", Some(1_700_000_000)));
        assert_eq!(
            keep_line(&until),
            "/w/a  by alpha, until 2023-11-14T22:13:20Z"
        );
        let forever = Keep::Declared(declared(2, "/w/b", "alpha", None));
        assert_eq!(keep_line(&forever), "/w/b  by alpha");
        assert_eq!(
            keep_line(&line("/w/c")),
            "/w/c  from the settings (cleanup.keep)"
        );
    }

    #[test]
    fn a_keep_status_lists_reads_the_same_from_its_json_form() {
        let keeps = [
            Keep::Declared(declared(1, "/w/a", "alpha", Some(1_700_000_000))),
            Keep::Declared(declared(2, "/w/b", "alpha", None)),
            Keep::Declared(idle(3, "/w/c", "beta", 3600)),
            line("/w/d"),
        ];
        for keep in &keeps {
            assert_eq!(status_keep_line(&KeepDto::from(keep)), keep_line(keep));
        }
    }

    #[test]
    fn keep_says_what_it_declared_and_what_it_replaced() {
        let fresh = Declaration {
            keep: declared(1, "/w/a", "alpha", Some(1_700_000_000)),
            replaced: None,
        };
        assert_eq!(
            declaration_text(&fresh),
            "kept /w/a  by alpha, until 2023-11-14T22:13:20Z\n"
        );
        let again = Declaration {
            keep: declared(1, "/w/a", "alpha", None),
            replaced: Some(declared(1, "/w/a", "alpha", Some(1_700_000_000))),
        };
        assert_eq!(
            declaration_text(&again),
            "kept /w/a  by alpha\n  (replaces alpha's keep until 2023-11-14T22:13:20Z)\n"
        );
        let endless = Declaration {
            keep: declared(1, "/w/a", "alpha", Some(5)),
            replaced: Some(declared(1, "/w/a", "alpha", None)),
        };
        assert!(declaration_text(&endless).contains("(replaces alpha's keep that had no end)"));
    }

    #[test]
    fn unkeep_says_what_it_removed_what_it_did_not_and_what_still_stands() {
        let removed = UnkeepReport {
            path: KeepPath::new("/w/a").unwrap(),
            owner: lanectl::domain::ids::OwnerQuery::new("alpha").unwrap(),
            removed: Some(declared(1, "/w/a", "alpha", None)),
            standing: vec![
                Keep::Declared(declared(2, "/w/a", "beta", None)),
                line("/w/a"),
            ],
        };
        assert_eq!(
            unkept_text(&removed),
            "unkept /w/a  by alpha\n  still kept: /w/a  by beta\n  still kept: /w/a  from the settings (cleanup.keep)\n"
        );
        let nothing = UnkeepReport {
            removed: None,
            standing: Vec::new(),
            ..removed
        };
        assert_eq!(
            unkept_text(&nothing),
            "nothing to unkeep: alpha has no keep on /w/a\n"
        );
    }

    #[test]
    fn a_workspace_kept_for_a_keep_says_who_asked_and_until_when() {
        let one = declared(1, "/w/a", "alpha", Some(1_700_000_000));
        let report = judged(vec![one.clone()], ["/w"]);
        let by_id = KeepReason::Declared(KeepRef::Declared(one.id));
        assert_eq!(
            reason_text(&by_id, &report),
            "alpha asked to keep /w/a (until 2023-11-14T22:13:20Z)"
        );
        let by_line = KeepReason::Declared(KeepRef::Settings(KeepPath::new("/w").unwrap()));
        assert_eq!(
            reason_text(&by_line, &report),
            "the settings (cleanup.keep) say to keep /w"
        );
        let forever = declared(2, "/w/b", "beta", None);
        let report = judged(vec![forever.clone()], []);
        let by_id = KeepReason::Declared(KeepRef::Declared(forever.id));
        assert_eq!(reason_text(&by_id, &report), "beta asked to keep /w/b");
    }

    #[test]
    fn a_keep_that_could_not_be_told_is_named_by_its_path_and_who_asked() {
        let one = declared(1, "/w/a/gone", "alpha", None);
        let report = judged(vec![one.clone()], ["/w/line"]);
        let by_id = KeepReason::KeepUnknown(KeepRef::Declared(one.id));
        assert_eq!(
            reason_text(&by_id, &report),
            "could not tell whether the keep on /w/a/gone (alpha) covers it"
        );
        let by_line = KeepReason::KeepUnknown(KeepRef::Settings(KeepPath::new("/w/line").unwrap()));
        assert_eq!(
            reason_text(&by_line, &report),
            "could not tell whether the keep on /w/line (cleanup.keep) covers it"
        );
    }

    #[test]
    fn a_keep_that_is_not_among_the_judged_is_worded_by_what_its_reference_carries() {
        let report = judged(Vec::new(), []);
        let id = KeepId::new(uuid::Uuid::from_u128(9));
        let missing = KeepRef::Declared(id);
        assert_eq!(
            reason_text(&KeepReason::KeepUnknown(missing.clone()), &report),
            format!("whether the keep {id} covers it could not be told")
        );
        let gone = KeepReason::Declared(missing);
        assert_eq!(
            reason_text(&gone, &report),
            format!("the keep {id} covers it, or is inside it")
        );
        let line = KeepRef::Settings(KeepPath::new("/w/line").unwrap());
        assert_eq!(
            reason_text(&KeepReason::Declared(line.clone()), &report),
            "the settings (cleanup.keep) say to keep /w/line"
        );
        assert_eq!(
            reason_text(&KeepReason::KeepUnknown(line), &report),
            "could not tell whether the keep on /w/line (cleanup.keep) covers it"
        );
    }
}
