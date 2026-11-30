//! The settings of telling the owners who worked in a place that something
//! happened there: how far back their use counts, and the commands the daemon
//! pushes events to.
//!
//! ```text
//!   [notify]
//!   lookback = 604800                    seconds; an owner whose last use of a removed place is no longer ago is told (7 days)
//!   every    = 5                         seconds the push loop of the daemon sleeps between two rounds
//!   [[notify.push]]
//!   name    = "tell-agents"              the rule's name, used once
//!   kinds   = ["worktree_removed"]       the kinds of event of the daemon it runs for; one or more
//!   argv    = ["/abs/path/to/notify"]    the program (an absolute path) and its arguments
//!   timeout = 30                         seconds the command may run, longer than zero (30 unless written)
//! ```
//!
//! # Invariants
//!
//! - `lookback` and `every` are longer than zero. They are listed by `config
//!   show` whether or not a layer wrote them; `notify.push` is listed only when
//!   some layer wrote it, so a file without it reads as it did.
//! - These keys are read from the settings file only (no environment variable,
//!   no command-line layer), and a list written by a layer replaces the list of
//!   the layers below it, as `[[health.schedule]]` does.
//! - Each entry of `notify.push` is checked, and a refusal names the key of the
//!   field: a name that an earlier entry has (`name`), no kind, a kind of an
//!   event of a job and a kind that cannot be pushed (`kinds`), a program that
//!   is not an absolute path (`argv`), and a `timeout` of zero. A kind that is
//!   not a kind of any event is refused by the file reader, naming `kinds`.
//!   What a kind may be is [`PushedKind::new`], which asks
//!   [`WatchKind::push_standing`](crate::domain::watch::WatchKind::push_standing).
//!
//! # Errors
//!
//! [`SettingsError::Invalid`] naming the key that is wrong.

use std::path::Path;

use super::key::{NOTIFY_EVERY, NOTIFY_LOOKBACK, NOTIFY_PUSH, PushField, notify_push_field};
use super::layered::{Stack, add, invalid};
use super::{ConfigValue, SettingEntry, SettingsError};
use crate::domain::history::LogKind;
use crate::domain::ids::PushName;
use crate::domain::inbox::{InvalidPushRule, PushRule, PushRules, PushedKind};
use crate::domain::job::CommandLine;
use crate::domain::time::Span;

/// How far back an owner's use of a place counts, when no layer says.
const DEFAULT_LOOKBACK_SECS: u64 = 7 * 24 * 60 * 60;

/// How long the push loop sleeps between two rounds, when no layer says.
const DEFAULT_EVERY_SECS: u64 = 5;

/// How long a push command may run, when no layer says.
const DEFAULT_PUSH_TIMEOUT_SECS: u64 = 30;

/// What telling owners runs with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifySettings {
    lookback: Span,
    every: Span,
    push: PushRules,
}

impl NotifySettings {
    /// How far back the last use of a place by an owner may be for the owner to
    /// be told that the place was removed.
    pub const fn lookback(&self) -> Span {
        self.lookback
    }

    /// How long the push loop sleeps between two rounds.
    pub const fn every(&self) -> Span {
        self.every
    }

    /// The commands events are pushed to, in the order written.
    pub fn push(&self) -> &PushRules {
        &self.push
    }
}

/// One entry of `[[notify.push]]` as one layer wrote it. A missing `name`,
/// `kinds` or `argv` is refused when the layer is read; the rest of the checks
/// are [`Settings::layered`](super::Settings::layered)'s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialPush {
    /// The rule's name, unique among the entries.
    pub name: PushName,
    /// The kinds of event it runs for, as written.
    pub kinds: Vec<LogKind>,
    /// The program and its arguments, as written.
    pub argv: Vec<String>,
    /// How long the command may run; 30 seconds when not written.
    pub timeout: Option<Span>,
}

/// What one layer wrote about telling owners.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialNotify {
    /// How far back a use counts.
    pub lookback: Option<Span>,
    /// How long the push loop sleeps between two rounds.
    pub every: Option<Span>,
    /// The push rules, as written. Replaced as a whole like the other lists,
    /// and written in a settings file only.
    pub push: Option<Vec<PartialPush>>,
}

fn longer_than_zero(key: &str, span: Span) -> Result<(), SettingsError> {
    if span == Span::from_micros(0) {
        return Err(invalid(key.to_owned(), "must be longer than zero"));
    }
    Ok(())
}

/// Puts the `notify` keys of the layers together.
pub(super) fn merge_notify(
    stack: &Stack<'_>,
    entries: &mut Vec<SettingEntry>,
) -> Result<NotifySettings, SettingsError> {
    let lookback = stack.pick(Span::from_secs(DEFAULT_LOOKBACK_SECS), |p| {
        p.notify.lookback
    });
    longer_than_zero(NOTIFY_LOOKBACK, lookback.value)?;
    let every = stack.pick(Span::from_secs(DEFAULT_EVERY_SECS), |p| p.notify.every);
    longer_than_zero(NOTIFY_EVERY, every.value)?;
    let written = stack.pick(Vec::new(), |p| p.notify.push.clone());
    let mut rules: Vec<PushRule> = Vec::new();
    for (index, entry) in written.value.iter().enumerate() {
        let at = |field| notify_push_field(index, field);
        if rules.iter().any(|known| *known.name() == entry.name) {
            return Err(invalid(
                at(PushField::Name),
                format!("{}: is named by an earlier entry", entry.name),
            ));
        }
        let kinds = entry
            .kinds
            .iter()
            .map(|kind| PushedKind::new(*kind))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| invalid(at(PushField::Kinds), error.to_string()))?;
        let Some((program, args)) = entry.argv.split_first() else {
            return Err(invalid(
                at(PushField::Argv),
                "needs a program and its arguments",
            ));
        };
        if !Path::new(program).is_absolute() {
            return Err(invalid(
                at(PushField::Argv),
                format!("{program} is not an absolute path"),
            ));
        }
        let timeout = entry
            .timeout
            .unwrap_or(Span::from_secs(DEFAULT_PUSH_TIMEOUT_SECS));
        longer_than_zero(&at(PushField::Timeout), timeout)?;
        let rule = PushRule::new(
            entry.name.clone(),
            kinds,
            CommandLine::new(program.clone(), args.to_vec()),
            timeout,
        )
        .map_err(|error| {
            let field = match error {
                InvalidPushRule::NoKinds => PushField::Kinds,
                InvalidPushRule::NoTimeout => PushField::Timeout,
            };
            invalid(at(field), error.to_string())
        })?;
        rules.push(rule);
    }
    add(
        entries,
        NOTIFY_LOOKBACK.into(),
        ConfigValue::Span(lookback.value),
        lookback.layer,
    );
    add(
        entries,
        NOTIFY_EVERY.into(),
        ConfigValue::Span(every.value),
        every.layer,
    );
    // Like a schedule list, the key is there only when a layer wrote it.
    if stack.partials().any(|p| p.notify.push.is_some()) {
        add(
            entries,
            NOTIFY_PUSH.into(),
            ConfigValue::Pushes(rules.clone()),
            written.layer,
        );
    }
    Ok(NotifySettings {
        lookback: lookback.value,
        every: every.value,
        push: PushRules::new(rules),
    })
}
