//! What a shortage asks for: the reactions a rule carries and the order one
//! alert turns them into.
//!
//! ```text
//!   GaugeRule::Disk   { reactions: Vec<DiskReaction>  }  ─┐
//!   GaugeRule::Memory { commands:  Vec<CommandLine>   }  ─┼─ GaugeState::assess ──> ReactionOrder
//!   GaugeRule::Swap   { commands:  Vec<CommandLine>   }  ─┘     (one per alert, first or repeated)
//!
//!   ReactionOrder::Disk  { volume, reactions }   the volume comes from the reading that alerted
//!   ReactionOrder::Other { kind, commands }
//!
//!   ReactionOrder::reactions() ──> Reaction::Command(line) | Reaction::Clean(CleanScope over the volume)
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
//!   turn and does not reorder or merge them.
//! - Cleaning on a shortage is limited to the volume that ran short, and only
//!   a disk order can say so: [`ReactionOrder::reactions`] builds the
//!   [`CleanScope`] of a [`Reaction::Clean`] from the order's own volume, and
//!   nothing else makes a scope over a volume.

use super::kind::GaugeKind;
use super::reading::VolumeName;
use crate::domain::cleanup::CleanScope;
use crate::domain::job::CommandLine;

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
        /// What the disk rule says to do, in order.
        reactions: Vec<DiskReaction>,
    },
    /// Memory or swap is short.
    Other {
        /// Which resource it is.
        kind: GaugeKind,
        /// The commands the rule says to run, in order.
        commands: Vec<CommandLine>,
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

    /// The commands of the order, in order. For the disk these are the
    /// [`DiskReaction::Command`]s; its cleanings are not commands.
    pub fn commands(&self) -> Vec<&CommandLine> {
        self.reactions()
            .into_iter()
            .filter_map(|reaction| match reaction {
                Reaction::Command(line) => Some(line),
                Reaction::Clean(_) => None,
            })
            .collect()
    }

    /// What the order asks to be done, in order. A cleaning is limited to the
    /// volume of the reading that alerted.
    pub fn reactions(&self) -> Vec<Reaction<'_>> {
        match self {
            Self::Disk { volume, reactions } => reactions
                .iter()
                .map(|reaction| match reaction {
                    DiskReaction::Command(line) => Reaction::Command(line),
                    DiskReaction::Clean => Reaction::Clean(CleanScope::of_disk(volume.clone())),
                })
                .collect(),
            Self::Other { commands, .. } => commands.iter().map(Reaction::Command).collect(),
        }
    }
}

/// Why an order was not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The previous order was still running, or the place that holds the next
    /// one was full.
    Busy,
    /// The daemon was stopping.
    ShuttingDown,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(program: &str) -> CommandLine {
        CommandLine::new(program, vec!["--now".into()])
    }

    #[test]
    fn an_order_knows_the_resource_it_answers_and_lists_its_commands_in_order() {
        let disk = ReactionOrder::Disk {
            volume: VolumeName::new("/").unwrap(),
            reactions: vec![
                DiskReaction::Command(line("first")),
                DiskReaction::Command(line("second")),
            ],
        };
        assert_eq!(disk.kind(), GaugeKind::DiskFree);
        assert_eq!(disk.commands(), [&line("first"), &line("second")]);
        let swap = ReactionOrder::Other {
            kind: GaugeKind::SwapUsed,
            commands: vec![line("third")],
        };
        assert_eq!(swap.kind(), GaugeKind::SwapUsed);
        assert_eq!(swap.commands(), [&line("third")]);
    }

    #[test]
    fn a_cleaning_of_a_disk_order_is_limited_to_the_volume_of_that_order_and_is_not_a_command() {
        let volume = VolumeName::new("/data").unwrap();
        let order = ReactionOrder::Disk {
            volume: volume.clone(),
            reactions: vec![
                DiskReaction::Command(line("first")),
                DiskReaction::Clean,
                DiskReaction::Command(line("second")),
            ],
        };
        assert_eq!(order.commands(), [&line("first"), &line("second")]);
        let line_first = line("first");
        let line_second = line("second");
        let reactions = order.reactions();
        assert_eq!(reactions.len(), 3);
        assert_eq!(reactions.first(), Some(&Reaction::Command(&line_first)));
        assert_eq!(reactions.get(2), Some(&Reaction::Command(&line_second)));
        let Some(Reaction::Clean(scope)) = reactions.get(1) else {
            panic!("the second step is a cleaning: {reactions:?}");
        };
        assert_eq!(scope.volume(), Some(&volume));
    }
}
