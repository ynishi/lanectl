//! Whether a worktree is a candidate for removal, and if not the first reason
//! it is kept (rule R-W4).
//!
//! ```text
//!   plan(WorktreeSeen, WorktreeFacts, ignored entries, Protection, RemovalTerms, now)
//!     shields, in this order, the first that applies keeps:
//!        main checkout ─ prunable ─ locked ─ keep ─ process inside ─ a fact that could not be read
//!        ─ operation in progress ─ submodules ─ changes ─ commits only it reaches
//!        ─ ignored files that are not a cache, or ignored files that could not be read (Shield::of_ignored)
//!     terms, in this order, the first that is not met keeps:
//!        grace ─ pushed ─ merged ─ idle
//!     nothing applies ──> Candidate
//! ```
//!
//! # Invariants
//!
//! - The order is fixed, and it is the order of the code: a worktree that is
//!   kept for two reasons says the first.
//! - **What "a fact that could not be read" keeps.** A fact a shield needs
//!   (the changes, the commits only it reaches, the operation in progress, the
//!   submodules) and the time it was made are always read; if one could not
//!   be, the worktree is kept. The fact of a term is read only when the term is
//!   written: the commits on no remote when `pushed`, whether it is merged when
//!   `merged`, and the last movement when `idle`. A fact of a term that is not
//!   written may be unreadable and does not keep the worktree. The files git
//!   ignores are always read too; if they could not be, the worktree is kept
//!   (after the other facts of the shields, as `Fact::Ignored`).
//! - Being clean, pushed and merged is not enough: a file git ignores exists
//!   nowhere else, so any ignored entry that is not a cache keeps the
//!   worktree, whatever the terms say.
//! - Nothing here looks at another work tree inside the worktree, or at a
//!   lease, a job or a hold: those are answered by their own entries after
//!   this says `Candidate` ([`Shield::of_inner`], the hold).
//! - Pure: the clock is the argument `now`, and no path is compared.
//!
//! # Errors
//!
//! None.

use super::facts::{Changes, LastTouch, Merged, OperationKind, Read, WorktreeFacts, WorktreeSeen};
use super::ignored::IgnoredEntry;
use super::protect::Protection;
use super::shield::{Doubt, Fact, Shield};
use super::terms::RemovalTerms;
use crate::domain::cleanup::{Keep, KeepAnswer};
use crate::domain::guard::Inside;
use crate::domain::time::Timestamp;

/// A term that a worktree does not meet yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum UnmetTerm {
    /// It was made too recently.
    Fresh {
        /// When the grace is over.
        until: Timestamp,
    },
    /// Commits reachable from HEAD are on no remote.
    Unpushed {
        /// How many.
        commits: u32,
    },
    /// HEAD is not in the main branch.
    Unmerged,
    /// It was touched too recently.
    Active {
        /// When it will have been idle long enough.
        until: Timestamp,
    },
}

/// Why a worktree is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "infra", derive(serde::Serialize))]
pub enum WhyKept {
    /// A shield, which no term turns off.
    Shield(Shield),
    /// A term that is not met.
    Term(UnmetTerm),
}

/// What is decided for one worktree, before the hold and before another work
/// tree inside is looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreePlan {
    /// Nothing here keeps it.
    Candidate,
    /// It is kept, for this.
    Keep(WhyKept),
}

impl WorktreePlan {
    /// The plan for a worktree whose protection could not be collected.
    pub const fn unread(doubt: Doubt) -> Self {
        Self::Keep(WhyKept::Shield(Shield::Unknown(doubt)))
    }
}

/// The facts a candidate is judged on, all read.
struct Known {
    born: Timestamp,
    changes: Changes,
    unreferenced: u32,
    operation: Option<OperationKind>,
    submodules: bool,
    unpushed: Option<u32>,
    merged: Option<Merged>,
    last: Option<Timestamp>,
}

/// Reads `read`, or says it was not read as the shield's doubt.
fn must<T>(read: Read<T>, fact: Fact) -> Result<T, Doubt> {
    read.got().ok_or(Doubt::Fact(fact))
}

/// The facts the shields always need, and those of the terms that are written;
/// the first that could not be read is the doubt.
fn known(
    facts: &WorktreeFacts,
    protection: &Protection,
    terms: &RemovalTerms,
) -> Result<Known, Doubt> {
    let born = must(facts.born, Fact::Born)?;
    let changes = must(facts.changes, Fact::Changes)?;
    let unreferenced = must(facts.unreferenced, Fact::Unreferenced)?;
    let operation = must(facts.operation, Fact::Operation)?;
    let submodules = must(facts.submodules, Fact::Submodules)?;
    let last = match terms.idle() {
        None => None,
        Some(_) => match LastTouch::of(
            facts.commit_at,
            facts.head_at,
            facts.reflog_at,
            protection.job,
        ) {
            LastTouch::At(at) => Some(at),
            LastTouch::Unknown => return Err(Doubt::Fact(Fact::LastTouch)),
        },
    };
    let unpushed = if terms.pushed() {
        Some(must(facts.unpushed, Fact::Unpushed)?)
    } else {
        None
    };
    let merged = if terms.merged() {
        Some(must(facts.merged, Fact::Merged)?)
    } else {
        None
    };
    Ok(Known {
        born,
        changes,
        unreferenced,
        operation,
        submodules,
        unpushed,
        merged,
        last,
    })
}

/// The shield of the keeps in force, when they give one.
fn keep_shield(answer: &KeepAnswer) -> Option<Shield> {
    match answer {
        KeepAnswer::Covers(reference) => Some(Shield::Kept(reference.clone())),
        KeepAnswer::Inside(keeps) => Some(
            keeps
                .first()
                .map_or(Shield::Unknown(Doubt::KeepsUnclear), |keep| {
                    Shield::KeptInside(Keep::reference(keep))
                }),
        ),
        KeepAnswer::Unknown(reference) => Some(Shield::Unknown(Doubt::Keep(reference.clone()))),
        KeepAnswer::NotCovered => None,
    }
}

/// The shield of the processes inside, when they give one.
fn process_shield(inside: &Inside) -> Option<Shield> {
    match inside {
        Inside::Clear { .. } => None,
        Inside::Some { count } => Some(Shield::ProcessInside { count: *count }),
        Inside::Unknown(doubt) => Some(Shield::Unknown(Doubt::Processes(doubt.clone()))),
    }
}

/// The shield of what the facts say, once all of them are read.
fn fact_shield(known: &Known) -> Option<Shield> {
    if let Some(operation) = known.operation {
        return Some(Shield::Operation(operation));
    }
    if known.submodules {
        return Some(Shield::Submodules);
    }
    if known.changes == Changes::Dirty {
        return Some(Shield::Dirty);
    }
    (known.unreferenced > 0).then_some(Shield::Unreferenced {
        commits: known.unreferenced,
    })
}

/// The first term that is not met.
fn unmet_term(known: &Known, terms: &RemovalTerms, now: Timestamp) -> Option<UnmetTerm> {
    let grace_ends = known.born.saturating_add(terms.grace());
    if grace_ends > now {
        return Some(UnmetTerm::Fresh { until: grace_ends });
    }
    if let Some(commits) = known.unpushed.filter(|commits| *commits > 0) {
        return Some(UnmetTerm::Unpushed { commits });
    }
    if known.merged == Some(Merged::No) {
        return Some(UnmetTerm::Unmerged);
    }
    let (Some(idle), Some(last)) = (terms.idle(), known.last) else {
        return None;
    };
    let idle_ends = last.saturating_add(idle);
    (idle_ends > now).then_some(UnmetTerm::Active { until: idle_ends })
}

/// Decides one worktree, in the order the module doc says.
pub fn plan(
    seen: &WorktreeSeen,
    facts: &WorktreeFacts,
    ignored: &Read<Vec<IgnoredEntry>>,
    protection: &Protection,
    terms: &RemovalTerms,
    now: Timestamp,
) -> WorktreePlan {
    let kept = |shield| WorktreePlan::Keep(WhyKept::Shield(shield));
    if seen.main {
        return kept(Shield::MainCheckout);
    }
    if seen.prunable {
        return kept(Shield::Prunable);
    }
    if seen.locked {
        return kept(Shield::Locked);
    }
    if let Some(shield) = keep_shield(&protection.keep) {
        return kept(shield);
    }
    if let Some(shield) = process_shield(&protection.processes) {
        return kept(shield);
    }
    let known = match known(facts, protection, terms) {
        Ok(known) => known,
        Err(doubt) => return WorktreePlan::unread(doubt),
    };
    if let Some(shield) = fact_shield(&known) {
        return kept(shield);
    }
    if let Some(shield) = Shield::of_ignored(ignored) {
        return kept(shield);
    }
    match unmet_term(&known, terms, now) {
        Some(term) => WorktreePlan::Keep(WhyKept::Term(term)),
        None => WorktreePlan::Candidate,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A change of the facts of a worktree.
    type FactsEdit = fn(&mut WorktreeFacts);

    /// What takes one reason away from a worktree that has every reason.
    type TakeAway = Box<dyn Fn(&mut WorktreeSeen, &mut WorktreeFacts, &mut Protection)>;
    use crate::domain::cleanup::{KeepPath, KeepRef};
    use crate::domain::guard::InsideDoubt;
    use crate::domain::ids::WorkspaceKey;
    use crate::domain::time::Span;
    use crate::domain::worktree::facts::BranchRef;
    use Read::{Failed, Got};

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_micros(secs * 1_000_000)
    }

    const NOW: i64 = 100_000;

    fn seen() -> WorktreeSeen {
        WorktreeSeen {
            key: WorkspaceKey::new("/w/a").unwrap(),
            shown: "/w/a".into(),
            head: "abc".into(),
            branch: BranchRef::Detached,
            main: false,
            locked: false,
            prunable: false,
        }
    }

    /// Facts of a worktree made long ago, clean, pushed, merged and idle.
    fn facts() -> WorktreeFacts {
        WorktreeFacts {
            born: Got(at(1_000)),
            changes: Got(Changes::Clean),
            unpushed: Got(0),
            unreferenced: Got(0),
            merged: Got(Merged::Yes),
            operation: Got(None),
            submodules: Got(false),
            commit_at: Got(at(2_000)),
            head_at: Got(at(2_000)),
            reflog_at: Got(Some(at(2_000))),
        }
    }

    fn protection() -> Protection {
        Protection {
            keep: KeepAnswer::NotCovered,
            processes: Inside::Clear { unplaced: 0 },
            job: Got(None),
        }
    }

    fn terms(idle: Option<u64>, pushed: bool, merged: bool) -> RemovalTerms {
        RemovalTerms::new(
            Span::from_secs(900),
            idle.map(Span::from_secs),
            pushed,
            merged,
        )
        .unwrap()
    }

    fn all_terms() -> RemovalTerms {
        terms(Some(3_600), true, true)
    }

    fn run(
        seen: &WorktreeSeen,
        facts: &WorktreeFacts,
        protection: &Protection,
        terms: &RemovalTerms,
    ) -> WorktreePlan {
        plan(seen, facts, &Got(Vec::new()), protection, terms, at(NOW))
    }

    fn ignored(paths: &[&str]) -> Read<Vec<IgnoredEntry>> {
        Got(paths
            .iter()
            .map(|path| IgnoredEntry {
                path: (*path).to_owned(),
                beside: Vec::new(),
            })
            .collect())
    }

    fn shield(shield: Shield) -> WorktreePlan {
        WorktreePlan::Keep(WhyKept::Shield(shield))
    }

    fn term(term: UnmetTerm) -> WorktreePlan {
        WorktreePlan::Keep(WhyKept::Term(term))
    }

    fn a_keep() -> KeepRef {
        KeepRef::Settings(KeepPath::new("/w/a").unwrap())
    }

    #[test]
    fn a_worktree_that_meets_every_term_and_has_no_shield_is_a_candidate() {
        assert_eq!(
            run(&seen(), &facts(), &protection(), &all_terms()),
            WorktreePlan::Candidate
        );
    }

    #[test]
    fn each_shield_keeps_the_worktree() {
        let mut main = seen();
        main.main = true;
        let mut prunable = seen();
        prunable.prunable = true;
        let mut locked = seen();
        locked.locked = true;
        let with = |change: fn(&mut WorktreeFacts)| {
            let mut changed = facts();
            change(&mut changed);
            changed
        };
        let protected = |keep: KeepAnswer, processes: Inside| Protection {
            keep,
            processes,
            job: Got(None),
        };
        let terms = all_terms();
        let cases: Vec<(WorktreePlan, Shield)> = vec![
            (
                run(&main, &facts(), &protection(), &terms),
                Shield::MainCheckout,
            ),
            (
                run(&prunable, &facts(), &protection(), &terms),
                Shield::Prunable,
            ),
            (
                run(&locked, &facts(), &protection(), &terms),
                Shield::Locked,
            ),
            (
                run(
                    &seen(),
                    &facts(),
                    &protected(KeepAnswer::Covers(a_keep()), Inside::Clear { unplaced: 0 }),
                    &terms,
                ),
                Shield::Kept(a_keep()),
            ),
            (
                run(
                    &seen(),
                    &facts(),
                    &protected(KeepAnswer::Unknown(a_keep()), Inside::Clear { unplaced: 0 }),
                    &terms,
                ),
                Shield::Unknown(Doubt::Keep(a_keep())),
            ),
            (
                run(
                    &seen(),
                    &facts(),
                    &protected(KeepAnswer::NotCovered, Inside::Some { count: 3 }),
                    &terms,
                ),
                Shield::ProcessInside { count: 3 },
            ),
            (
                run(
                    &seen(),
                    &facts(),
                    &protected(KeepAnswer::NotCovered, Inside::Unknown(InsideDoubt::Owners)),
                    &terms,
                ),
                Shield::Unknown(Doubt::Processes(InsideDoubt::Owners)),
            ),
            (
                run(
                    &seen(),
                    &with(|f| f.operation = Got(Some(OperationKind::Merge))),
                    &protection(),
                    &terms,
                ),
                Shield::Operation(OperationKind::Merge),
            ),
            (
                run(
                    &seen(),
                    &with(|f| f.submodules = Got(true)),
                    &protection(),
                    &terms,
                ),
                Shield::Submodules,
            ),
            (
                run(
                    &seen(),
                    &with(|f| f.changes = Got(Changes::Dirty)),
                    &protection(),
                    &terms,
                ),
                Shield::Dirty,
            ),
            (
                run(
                    &seen(),
                    &with(|f| f.unreferenced = Got(2)),
                    &protection(),
                    &terms,
                ),
                Shield::Unreferenced { commits: 2 },
            ),
        ];
        for (got, expected) in cases {
            assert_eq!(got, shield(expected.clone()), "{expected:?}");
        }
    }

    #[test]
    fn a_keep_inside_the_worktree_is_a_shield_of_its_own_apart_from_one_that_covers_it() {
        use crate::domain::cleanup::Keep;
        let inside = Keep::Settings {
            path: KeepPath::new("/w/a/dir").unwrap(),
        };
        let protected = Protection {
            keep: KeepAnswer::Inside(vec![inside.clone()]),
            ..protection()
        };
        assert_eq!(
            run(&seen(), &facts(), &protected, &all_terms()),
            shield(Shield::KeptInside(inside.reference()))
        );
    }

    #[test]
    fn each_term_that_is_not_met_keeps_the_worktree() {
        let with = |change: fn(&mut WorktreeFacts)| {
            let mut changed = facts();
            change(&mut changed);
            changed
        };
        let t = all_terms();
        assert_eq!(
            run(
                &seen(),
                &with(|f| f.born = Got(at(NOW - 60))),
                &protection(),
                &t
            ),
            term(UnmetTerm::Fresh {
                until: at(NOW - 60 + 900)
            })
        );
        assert_eq!(
            run(&seen(), &with(|f| f.unpushed = Got(4)), &protection(), &t),
            term(UnmetTerm::Unpushed { commits: 4 })
        );
        assert_eq!(
            run(
                &seen(),
                &with(|f| f.merged = Got(Merged::No)),
                &protection(),
                &t
            ),
            term(UnmetTerm::Unmerged)
        );
        assert_eq!(
            run(
                &seen(),
                &with(|f| f.commit_at = Got(at(NOW - 10))),
                &protection(),
                &t
            ),
            term(UnmetTerm::Active {
                until: at(NOW - 10 + 3_600)
            })
        );
    }

    #[test]
    fn a_job_that_ran_lately_counts_as_a_movement() {
        let busy = Protection {
            job: Got(Some(at(NOW - 5))),
            ..protection()
        };
        assert_eq!(
            run(&seen(), &facts(), &busy, &all_terms()),
            term(UnmetTerm::Active {
                until: at(NOW - 5 + 3_600)
            })
        );
    }

    #[test]
    fn the_grace_is_met_exactly_when_it_is_over() {
        let mut f = facts();
        f.born = Got(at(NOW - 900));
        assert_eq!(
            run(&seen(), &f, &protection(), &all_terms()),
            WorktreePlan::Candidate
        );
        f.born = Got(at(NOW - 899));
        assert!(matches!(
            run(&seen(), &f, &protection(), &all_terms()),
            WorktreePlan::Keep(WhyKept::Term(UnmetTerm::Fresh { .. }))
        ));
    }

    /// Every pair of reasons that apply together says the earlier one in the
    /// fixed order of the rule.
    #[test]
    fn two_reasons_say_the_first_in_the_fixed_order() {
        // One worktree that has every reason at once, and a way to take each
        // reason away; the reasons are listed in the order of the rule.
        let mut s = seen();
        s.main = true;
        s.prunable = true;
        s.locked = true;
        let mut f = facts();
        f.born = Got(at(NOW - 1));
        f.changes = Got(Changes::Dirty);
        f.unreferenced = Got(1);
        f.operation = Got(Some(OperationKind::Rebase));
        f.submodules = Got(true);
        f.unpushed = Got(1);
        f.merged = Got(Merged::No);
        f.commit_at = Got(at(NOW));
        let mut p = Protection {
            keep: KeepAnswer::Covers(a_keep()),
            processes: Inside::Some { count: 1 },
            job: Got(None),
        };
        let t = all_terms();
        let order: Vec<TakeAway> = vec![
            Box::new(|s, _, _| s.main = false),
            Box::new(|s, _, _| s.prunable = false),
            Box::new(|s, _, _| s.locked = false),
            Box::new(|_, _, p| p.keep = KeepAnswer::NotCovered),
            Box::new(|_, _, p| p.processes = Inside::Clear { unplaced: 0 }),
            Box::new(|_, f, _| f.operation = Got(None)),
            Box::new(|_, f, _| f.submodules = Got(false)),
            Box::new(|_, f, _| f.changes = Got(Changes::Clean)),
            Box::new(|_, f, _| f.unreferenced = Got(0)),
            Box::new(|_, f, _| f.born = Got(at(1_000))),
            Box::new(|_, f, _| f.unpushed = Got(0)),
            Box::new(|_, f, _| f.merged = Got(Merged::Yes)),
            Box::new(|_, f, _| f.commit_at = Got(at(2_000))),
        ];
        let expected: Vec<WorktreePlan> = vec![
            shield(Shield::MainCheckout),
            shield(Shield::Prunable),
            shield(Shield::Locked),
            shield(Shield::Kept(a_keep())),
            shield(Shield::ProcessInside { count: 1 }),
            shield(Shield::Operation(OperationKind::Rebase)),
            shield(Shield::Submodules),
            shield(Shield::Dirty),
            shield(Shield::Unreferenced { commits: 1 }),
            term(UnmetTerm::Fresh {
                until: at(NOW - 1 + 900),
            }),
            term(UnmetTerm::Unpushed { commits: 1 }),
            term(UnmetTerm::Unmerged),
            term(UnmetTerm::Active {
                until: at(NOW + 3_600),
            }),
        ];
        for (remove, expect) in order.iter().zip(expected) {
            assert_eq!(run(&s, &f, &p, &t), expect);
            remove(&mut s, &mut f, &mut p);
        }
        assert_eq!(run(&s, &f, &p, &t), WorktreePlan::Candidate);
    }

    #[test]
    fn a_fact_a_shield_needs_that_could_not_be_read_keeps_the_worktree() {
        // No term is written but the grace, so only the shields' facts count.
        let t = terms(None, true, false);
        let cases: [(FactsEdit, Fact); 5] = [
            (|f| f.born = Failed, Fact::Born),
            (|f| f.changes = Failed, Fact::Changes),
            (|f| f.unreferenced = Failed, Fact::Unreferenced),
            (|f| f.operation = Failed, Fact::Operation),
            (|f| f.submodules = Failed, Fact::Submodules),
        ];
        for (change, fact) in cases {
            let mut f = facts();
            change(&mut f);
            assert_eq!(
                run(&seen(), &f, &protection(), &t),
                shield(Shield::Unknown(Doubt::Fact(fact))),
                "{fact:?}"
            );
        }
    }

    #[test]
    fn the_fact_of_a_term_that_is_not_written_does_not_keep_the_worktree() {
        // pushed only: merged and the last movement may be unreadable.
        let mut f = facts();
        f.merged = Failed;
        f.commit_at = Failed;
        f.head_at = Failed;
        f.reflog_at = Failed;
        let p = Protection {
            job: Failed,
            ..protection()
        };
        assert_eq!(
            run(&seen(), &f, &p, &terms(None, true, false)),
            WorktreePlan::Candidate
        );
        // merged only: the commits on no remote may be unreadable.
        let mut g = facts();
        g.unpushed = Failed;
        assert_eq!(
            run(&seen(), &g, &protection(), &terms(None, false, true)),
            WorktreePlan::Candidate
        );
        // idle only: neither pushed nor merged is read.
        let mut h = facts();
        h.unpushed = Failed;
        h.merged = Failed;
        assert_eq!(
            run(
                &seen(),
                &h,
                &protection(),
                &terms(Some(3_600), false, false)
            ),
            WorktreePlan::Candidate
        );
    }

    #[test]
    fn the_fact_of_a_term_that_is_written_keeps_the_worktree_when_unreadable() {
        let mut unpushed = facts();
        unpushed.unpushed = Failed;
        assert_eq!(
            run(&seen(), &unpushed, &protection(), &terms(None, true, false)),
            shield(Shield::Unknown(Doubt::Fact(Fact::Unpushed)))
        );
        let mut merged = facts();
        merged.merged = Failed;
        assert_eq!(
            run(&seen(), &merged, &protection(), &terms(None, false, true)),
            shield(Shield::Unknown(Doubt::Fact(Fact::Merged)))
        );
        let idle = terms(Some(3_600), false, false);
        let unknown_touch = shield(Shield::Unknown(Doubt::Fact(Fact::LastTouch)));
        for change in [
            (|f: &mut WorktreeFacts| f.commit_at = Failed) as fn(&mut WorktreeFacts),
            |f| f.head_at = Failed,
            |f| f.reflog_at = Failed,
        ] {
            let mut f = facts();
            change(&mut f);
            assert_eq!(run(&seen(), &f, &protection(), &idle), unknown_touch);
        }
        let job_failed = Protection {
            job: Failed,
            ..protection()
        };
        assert_eq!(run(&seen(), &facts(), &job_failed, &idle), unknown_touch);
    }

    #[test]
    fn an_unreadable_fact_is_not_hidden_by_a_term_that_is_met_or_not() {
        // The unreadable fact is a shield and comes before every term.
        let mut f = facts();
        f.changes = Failed;
        f.born = Got(at(NOW));
        assert_eq!(
            run(&seen(), &f, &protection(), &all_terms()),
            shield(Shield::Unknown(Doubt::Fact(Fact::Changes)))
        );
    }

    #[test]
    fn an_ignored_file_that_is_not_a_cache_keeps_a_worktree_that_meets_every_term() {
        let t = all_terms();
        let at_now = at(NOW);
        assert_eq!(
            plan(
                &seen(),
                &facts(),
                &ignored(&[".DS_Store", ".venv/"]),
                &protection(),
                &t,
                at_now
            ),
            WorktreePlan::Candidate
        );
        assert_eq!(
            plan(
                &seen(),
                &facts(),
                &ignored(&[".venv/", "config/.env"]),
                &protection(),
                &t,
                at_now
            ),
            shield(Shield::IgnoredNotCache {
                count: 1,
                first: "config/.env".to_owned(),
            })
        );
        assert_eq!(
            plan(&seen(), &facts(), &Failed, &protection(), &t, at_now),
            shield(Shield::Unknown(Doubt::Fact(Fact::Ignored)))
        );
    }

    #[test]
    fn the_ignored_files_come_after_the_other_shields_and_before_every_term() {
        let t = all_terms();
        let data = ignored(&["data/"]);
        let mut dirty = facts();
        dirty.unreferenced = Got(1);
        assert_eq!(
            plan(&seen(), &dirty, &data, &protection(), &t, at(NOW)),
            shield(Shield::Unreferenced { commits: 1 })
        );
        let mut fresh = facts();
        fresh.born = Got(at(NOW - 1));
        fresh.merged = Got(Merged::No);
        assert_eq!(
            plan(&seen(), &fresh, &data, &protection(), &t, at(NOW)),
            shield(Shield::IgnoredNotCache {
                count: 1,
                first: "data/".to_owned(),
            })
        );
        assert_eq!(
            plan(&seen(), &fresh, &Failed, &protection(), &t, at(NOW)),
            shield(Shield::Unknown(Doubt::Fact(Fact::Ignored)))
        );
    }

    #[test]
    fn a_protection_that_could_not_be_collected_keeps_the_worktree() {
        assert_eq!(
            WorktreePlan::unread(Doubt::Store),
            shield(Shield::Unknown(Doubt::Store))
        );
    }
}
