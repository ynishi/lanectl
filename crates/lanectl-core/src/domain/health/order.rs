//! What a shortage asks for: the reactions a rule carries and the order one
//! alert turns them into.
//!
//! ```text
//!   GaugeRule::Disk   { reactions: Vec<Conditioned<DiskReaction>> }  ─┐
//!   GaugeRule::Memory { commands:  Vec<Conditioned<CommandLine>>  }  ─┼─ GaugeState::assess ──> ReactionOrder
//!   GaugeRule::Swap   { commands:  Vec<Conditioned<CommandLine>>  }  ─┘     (one per alert, first or repeated)
//!
//!   ReactionOrder::Disk  { volume, since, reactions }   the volume comes from the reading that alerted
//!   ReactionOrder::Other { kind, since, commands }      `since` is when the shortage began
//!
//!   ReactionOrder::reactions() ──> Conditioned<Reaction::Command(line) | Reaction::Clean(CleanScope over the volume)>
//! ```
//!
//! # Invariants
//!
//! - What may be done about a shortage depends on the resource, and the types
//!   say so: the disk rule carries [`DiskReaction`]s, the other rules carry
//!   command lines. A reaction that makes no sense for a resource cannot be
//!   written for it, so nothing has to refuse it at run time.
//! - An order is made by [`GaugeState::assess`](super::GaugeState::assess)
//!   and by nothing else. Whoever runs it does not build one.
//! - An order lists what to do, in order; the one who runs it takes each in
//!   turn and does not reorder or merge them. Each step carries the terms it
//!   runs under ([`Conditioned`]); whether it runs now is decided by
//!   [`Conditioned::admit`] and by nothing else.
//! - An order knows when the shortage it answers began, which only the state
//!   machine knows, so the saying of a skipped step can start again with a new
//!   shortage ([`Episode`](super::Episode)). Whoever runs the order does not
//!   put a time into it.
//! - Cleaning on a shortage is limited to the volume that ran short, and only
//!   a disk order can say so: [`ReactionOrder::reactions`] builds the
//!   [`CleanScope`] of a [`Reaction::Clean`] from the order's own volume, and
//!   nothing else makes a scope over a volume.

use super::kind::GaugeKind;
use super::quiet::BusyWhy;
use super::reading::VolumeName;
use super::terms::{Conditioned, SkipKind};
use crate::domain::cleanup::CleanScope;
use crate::domain::job::CommandLine;
use crate::domain::time::Timestamp;

/// One thing to do when the disk runs short.
///
/// It is a type of its own, not a [`CommandLine`], because the disk is the
/// only resource that has more to do about a shortage than to run a command:
/// removing build output makes sense for a disk and for nothing else. Keeping
/// the disk's reactions apart is what lets only the disk rule ever carry it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskReaction {
    /// Run this command, as the user lanectl runs as.
    Command(CommandLine),
    /// Clean the workspaces on the volume that ran short, as `lanectl clean`
    /// does, in the mode the settings give (`cleanup.mode`).
    Clean,
}

/// One step of an order, ready to be run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reaction<'a> {
    /// Run this command.
    Command(&'a CommandLine),
    /// Clean the workspaces within this scope.
    Clean(CleanScope),
}

/// What one alert asks to be done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReactionOrder {
    /// The disk of a volume is short.
    Disk {
        /// The volume the reading that alerted was about.
        volume: VolumeName,
        /// When the shortage began.
        since: Timestamp,
        /// What the disk rule says to do, in order, under which terms.
        reactions: Vec<Conditioned<DiskReaction>>,
    },
    /// Memory or swap is short.
    Other {
        /// Which resource it is.
        kind: GaugeKind,
        /// When the shortage began.
        since: Timestamp,
        /// The commands the rule says to run, in order, under which terms.
        commands: Vec<Conditioned<CommandLine>>,
    },
}

impl ReactionOrder {
    /// The resource whose shortage this order answers.
    pub fn kind(&self) -> GaugeKind {
        match self {
            Self::Disk { .. } => GaugeKind::DiskFree,
            Self::Other { kind, .. } => *kind,
        }
    }

    /// When the shortage this order answers began.
    pub fn since(&self) -> Timestamp {
        match self {
            Self::Disk { since, .. } | Self::Other { since, .. } => *since,
        }
    }

    /// The commands of the order, in order. For the disk these are the
    /// [`DiskReaction::Command`]s; its cleanings are not commands.
    pub fn commands(&self) -> Vec<&CommandLine> {
        match self {
            Self::Disk { reactions, .. } => reactions
                .iter()
                .filter_map(|reaction| match &reaction.what {
                    DiskReaction::Command(line) => Some(line),
                    DiskReaction::Clean => None,
                })
                .collect(),
            Self::Other { commands, .. } => commands.iter().map(|step| &step.what).collect(),
        }
    }

    /// What the order asks to be done, in order, with the terms of each. A
    /// cleaning is limited to the volume of the reading that alerted.
    pub fn reactions(&self) -> Vec<Conditioned<Reaction<'_>>> {
        match self {
            Self::Disk {
                volume, reactions, ..
            } => reactions
                .iter()
                .map(|reaction| {
                    reaction.map(|what| match what {
                        DiskReaction::Command(line) => Reaction::Command(line),
                        DiskReaction::Clean => Reaction::Clean(CleanScope::of_disk(volume.clone())),
                    })
                })
                .collect(),
            Self::Other { commands, .. } => commands
                .iter()
                .map(|command| command.map(Reaction::Command))
                .collect(),
        }
    }
}

/// Why an order, or one step of it, was not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The previous order was still running, or the place that holds the next
    /// one was full.
    Busy,
    /// The daemon was stopping.
    ShuttingDown,
    /// The step is not run before `again_at`: its `min_interval` since the last
    /// time it was started is not over.
    TooSoon {
        /// When the interval is over.
        again_at: Timestamp,
    },
    /// The step asks for a quiet machine, and the machine is not.
    NotQuiet(BusyWhy),
    /// What its terms ask could not be checked (a read or a write of the
    /// store failed), so the step was not run.
    Unchecked,
}

/// Which sort of [`SkipReason`] it is, without what it carries. The one place
/// the names of the reasons are spelt: the record, the output and the log all
/// take them from here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipLabel {
    /// [`SkipReason::Busy`].
    Busy,
    /// [`SkipReason::ShuttingDown`].
    ShuttingDown,
    /// [`SkipReason::TooSoon`].
    TooSoon,
    /// [`SkipReason::NotQuiet`].
    NotQuiet,
    /// [`SkipReason::Unchecked`].
    Unchecked,
}

impl SkipLabel {
    /// Every label.
    pub const ALL: [Self; 5] = [
        Self::Busy,
        Self::ShuttingDown,
        Self::TooSoon,
        Self::NotQuiet,
        Self::Unchecked,
    ];

    /// The name, as it is stored and shown.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Busy => "busy",
            Self::ShuttingDown => "shutting_down",
            Self::TooSoon => "too_soon",
            Self::NotQuiet => "not_quiet",
            Self::Unchecked => "unchecked",
        }
    }

    /// The label a name says.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|label| label.name() == name)
    }
}

impl SkipReason {
    /// Which sort of reason this is.
    pub const fn label(&self) -> SkipLabel {
        match self {
            Self::Busy => SkipLabel::Busy,
            Self::ShuttingDown => SkipLabel::ShuttingDown,
            Self::TooSoon { .. } => SkipLabel::TooSoon,
            Self::NotQuiet(_) => SkipLabel::NotQuiet,
            Self::Unchecked => SkipLabel::Unchecked,
        }
    }

    /// What sort of reason this is, for the reasons a step can wait for:
    /// `None` for the reasons of a whole order.
    pub const fn kind(&self) -> Option<SkipKind> {
        match self {
            Self::Busy | Self::ShuttingDown | Self::Unchecked => None,
            Self::TooSoon { .. } => Some(SkipKind::TooSoon),
            Self::NotQuiet(why) => Some(why.kind()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::quiet::BusyWhy;
    use super::super::terms::{ReactionTerms, When};
    use super::*;
    use crate::domain::testkit::{at, secs};

    fn line(program: &str) -> CommandLine {
        CommandLine::new(program, vec!["--now".into()])
    }

    #[test]
    fn an_order_knows_the_resource_it_answers_and_lists_its_commands_in_order() {
        let disk = ReactionOrder::Disk {
            volume: VolumeName::new("/").unwrap(),
            since: at(7),
            reactions: vec![
                Conditioned::always(DiskReaction::Command(line("first"))),
                Conditioned::always(DiskReaction::Command(line("second"))),
            ],
        };
        assert_eq!(disk.kind(), GaugeKind::DiskFree);
        assert_eq!(disk.since(), at(7));
        assert_eq!(disk.commands(), [&line("first"), &line("second")]);
        let swap = ReactionOrder::Other {
            kind: GaugeKind::SwapUsed,
            since: at(9),
            commands: vec![Conditioned::always(line("third"))],
        };
        assert_eq!(swap.kind(), GaugeKind::SwapUsed);
        assert_eq!(swap.since(), at(9));
        assert_eq!(swap.commands(), [&line("third")]);
    }

    #[test]
    fn a_cleaning_of_a_disk_order_is_limited_to_the_volume_of_that_order_and_is_not_a_command() {
        let volume = VolumeName::new("/data").unwrap();
        let order = ReactionOrder::Disk {
            volume: volume.clone(),
            since: at(0),
            reactions: vec![
                Conditioned::always(DiskReaction::Command(line("first"))),
                Conditioned::always(DiskReaction::Clean),
                Conditioned::always(DiskReaction::Command(line("second"))),
            ],
        };
        assert_eq!(order.commands(), [&line("first"), &line("second")]);
        let line_first = line("first");
        let line_second = line("second");
        let reactions = order.reactions();
        assert_eq!(reactions.len(), 3);
        assert_eq!(
            reactions.first().map(|step| &step.what),
            Some(&Reaction::Command(&line_first))
        );
        assert_eq!(
            reactions.get(2).map(|step| &step.what),
            Some(&Reaction::Command(&line_second))
        );
        let Some(Reaction::Clean(scope)) = reactions.get(1).map(|step| &step.what) else {
            panic!("the second step is a cleaning: {reactions:?}");
        };
        assert_eq!(scope.volume(), Some(&volume));
    }

    #[test]
    fn each_step_keeps_the_terms_it_was_written_with() {
        let quiet_hourly = ReactionTerms {
            when: When::Quiet,
            min_interval: Some(secs(3600)),
        };
        let order = ReactionOrder::Disk {
            volume: VolumeName::new("/").unwrap(),
            since: at(0),
            reactions: vec![
                Conditioned::always(DiskReaction::Command(line("notify"))),
                Conditioned::new(DiskReaction::Clean, quiet_hourly),
            ],
        };
        let terms: Vec<ReactionTerms> = order.reactions().iter().map(|step| step.terms).collect();
        assert_eq!(terms, [ReactionTerms::ALWAYS, quiet_hourly]);
        let other = ReactionOrder::Other {
            kind: GaugeKind::MemoryAvailable,
            since: at(0),
            commands: vec![Conditioned::new(line("free"), quiet_hourly)],
        };
        assert_eq!(
            other.reactions().first().map(|step| step.terms),
            Some(quiet_hourly)
        );
    }

    #[test]
    fn every_label_has_one_name_that_reads_back() {
        for label in SkipLabel::ALL {
            assert_eq!(SkipLabel::from_name(label.name()), Some(label));
        }
        assert_eq!(SkipLabel::from_name("soon"), None);
        let reasons = [
            (SkipReason::Busy, "busy"),
            (SkipReason::ShuttingDown, "shutting_down"),
            (SkipReason::TooSoon { again_at: at(1) }, "too_soon"),
            (SkipReason::NotQuiet(BusyWhy::BuildsUnknown), "not_quiet"),
            (SkipReason::Unchecked, "unchecked"),
        ];
        for (reason, name) in reasons {
            assert_eq!(reason.label().name(), name);
        }
    }

    #[test]
    fn a_reason_a_step_waits_for_has_a_kind_and_a_reason_of_a_whole_order_has_none() {
        assert_eq!(SkipReason::Unchecked.kind(), None);
        assert_eq!(SkipReason::Busy.kind(), None);
        assert_eq!(SkipReason::ShuttingDown.kind(), None);
        assert_eq!(
            SkipReason::TooSoon { again_at: at(5) }.kind(),
            Some(SkipKind::TooSoon)
        );
        assert_eq!(
            SkipReason::NotQuiet(BusyWhy::Leases(3)).kind(),
            Some(SkipKind::Leases)
        );
    }
}
