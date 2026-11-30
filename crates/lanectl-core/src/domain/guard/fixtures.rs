//! Builders for the unit tests of the guard: processes, recipes and queues
//! with the leases a rule is asked about.
//!
//! Everything is made through the domain's own constructors and transitions;
//! a test names the values it cares about and nothing else.

use std::collections::BTreeMap;

use super::pattern::ProcessPattern;
use super::seen::{Command, ProcessOwner, ProcessSeen, TableName};
use crate::domain::ids::WorkspaceKey;
use crate::domain::job::{JobSpec, Priority};
use crate::domain::lease::ActiveLease;
use crate::domain::owner::{Evidence, Owner, ProcessIdentity};
use crate::domain::queue::{GrantDecision, Queue};
use crate::domain::recipe::{Recipe, Recipes};
use crate::domain::testkit::{
    at, class, job_id, lease_id, manual_work, owner_with, queue_of, recipe_name, terms,
};
use crate::domain::time::Timestamp;

/// Unwraps a value a test knows to be valid. A match, not `unwrap`, so the
/// architecture check, which reads files by name, stays quiet.
fn must<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
    match result {
        Ok(value) => value,
        Err(err) => panic!("test fixture is invalid: {err:?}"),
    }
}

/// The identity the fixtures give a process id: they all started at one time.
pub(in crate::domain) fn id(pid: u32) -> ProcessIdentity {
    ProcessIdentity::new(pid, at(100))
}

/// A list of owned words.
pub(in crate::domain) fn names(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

/// A process whose command was read.
pub(in crate::domain) fn process(
    pid: u32,
    parent: Option<u32>,
    program: &str,
    args: &[&str],
    owner: ProcessOwner,
) -> ProcessSeen {
    ProcessSeen {
        identity: id(pid),
        parent,
        command: Command::Read {
            program: program.to_owned(),
            args: names(args),
        },
        owner,
    }
}

/// A process whose command could not be read.
pub(in crate::domain) fn unreadable(
    pid: u32,
    parent: Option<u32>,
    owner: ProcessOwner,
) -> ProcessSeen {
    ProcessSeen {
        identity: id(pid),
        parent,
        command: Command::Unreadable(TableName::of("")),
        owner,
    }
}

/// A process whose command could not be read and which the table names.
pub(in crate::domain) fn unreadable_named(
    pid: u32,
    parent: Option<u32>,
    owner: ProcessOwner,
    name: &str,
) -> ProcessSeen {
    ProcessSeen {
        command: Command::Unreadable(TableName::of(name)),
        ..unreadable(pid, parent, owner)
    }
}

fn pattern(program: &[&str], any_arg: &[&str]) -> Option<ProcessPattern> {
    if program.is_empty() {
        return None;
    }
    Some(must(ProcessPattern::new(
        names(program),
        names(any_arg),
        Vec::new(),
    )))
}

/// A recipe `name` whose heavy pattern and daemon pattern are the given
/// programs and arguments; an empty program list leaves that list empty.
pub(in crate::domain) fn recipes_with(
    name: &str,
    heavy_program: &[&str],
    heavy_any_arg: &[&str],
    daemon_program: &[&str],
    daemon_any_arg: &[&str],
) -> Recipes {
    let recipe = Recipe::new(
        recipe_name(name),
        Vec::new(),
        class("build"),
        BTreeMap::new(),
    )
    .with_patterns(
        pattern(heavy_program, heavy_any_arg).into_iter().collect(),
        pattern(daemon_program, daemon_any_arg)
            .into_iter()
            .collect(),
    );
    Recipes::new([recipe])
}

/// A recipe `name` whose heavy pattern is any of `programs`.
pub(in crate::domain) fn heavy_recipe(name: &str, programs: &[&str]) -> Recipe {
    Recipe::new(
        recipe_name(name),
        Vec::new(),
        class("build"),
        BTreeMap::new(),
    )
    .with_patterns(pattern(programs, &[]).into_iter().collect(), Vec::new())
}

/// An owner whose evidence is these processes.
pub(in crate::domain) fn holder_of(name: &str, pids: &[u32]) -> Owner {
    let identities = pids.iter().map(|pid| id(*pid)).collect();
    owner_with(name, must_evidence(identities))
}

fn must_evidence(identities: Vec<ProcessIdentity>) -> Evidence {
    match Evidence::processes(identities) {
        Some(evidence) => evidence,
        None => panic!("test fixture is invalid: no process"),
    }
}

/// A queue of one lane with room for many leases of the `build` and `test`
/// classes.
pub(in crate::domain) fn roomy_queue() -> Queue {
    queue_of(&[("local", &[("build", 16), ("test", 16)])])
}

/// Grants lease `n` of the `build` class to `holder` for work in `workspace`,
/// in `queue`.
pub(in crate::domain) fn grant_in(
    queue: &mut Queue,
    n: u8,
    holder: Owner,
    workspace: &str,
    now: Timestamp,
) -> ActiveLease {
    grant_class(queue, n, holder, workspace, "build", now)
}

/// Grants lease `n` of `class_name` to `holder` for work in `workspace`, in
/// `queue`.
pub(in crate::domain) fn grant_class(
    queue: &mut Queue,
    n: u8,
    holder: Owner,
    workspace: &str,
    class_name: &str,
    now: Timestamp,
) -> ActiveLease {
    let spec = JobSpec::new(
        holder.clone(),
        manual_work(),
        must(WorkspaceKey::new(workspace)),
        class(class_name),
        Priority::default(),
    );
    let queued = queue.enqueue(spec, job_id(n), now);
    match queued.waiter.try_grant(lease_id(n), now, holder, terms(60)) {
        GrantDecision::Granted { lease, .. } => lease,
        GrantDecision::Waiting { reason, .. } => panic!("no slot for lease {n}: {reason:?}"),
    }
}

/// The workspace key of a path.
pub(in crate::domain) fn key(path: &str) -> WorkspaceKey {
    must(WorkspaceKey::new(path))
}
