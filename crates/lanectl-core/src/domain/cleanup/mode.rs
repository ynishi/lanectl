//! How far a cleaning goes, and over which workspaces.
//!
//! ```text
//!   settings cleanup.mode ──┐
//!                           ├─ CleanMode::effective ──> CleanMode { Off | DryRun | On }
//!   clean --dry-run flag ───┘     the flag only narrows On to DryRun
//!
//!   CleanScope { All | Volume(of a disk alert) }
//! ```
//!
//! # Invariants
//!
//! - The mode in the settings is the upper limit. The command line can only
//!   take a cleaning down from `On` to `DryRun`; it cannot turn `Off` or
//!   `DryRun` into anything else. [`CleanMode::effective`] is the one place
//!   that decides this, so a flag cannot remove what the settings did not allow.
//! - A scope over a volume exists only for a disk shortage: it is made from a
//!   [`ReactionOrder::Disk`](crate::domain::health::ReactionOrder::Disk) by the
//!   order itself, and nothing else can name one. A cleaning that a person asks
//!   for covers [`CleanScope::All`].

use crate::domain::health::VolumeName;

/// How far a cleaning goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CleanMode {
    /// Nothing is looked at or removed.
    Off,
    /// What would be removed is worked out and shown; nothing is held or
    /// removed.
    DryRun,
    /// What is selected is removed.
    On,
}

impl CleanMode {
    /// Every mode, from the one that does least.
    pub const ALL: [Self; 3] = [Self::Off, Self::DryRun, Self::On];

    /// The mode's name as written in the settings.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::DryRun => "dry_run",
            Self::On => "on",
        }
    }

    /// The mode a name in the settings gives.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.name() == name)
    }

    /// Whether a cleaning in this mode looks at anything: the process table and
    /// the volume of a workspace. False only for `Off`, which keeps every
    /// workspace before any answer is read (the first reason of `plan`), so
    /// nothing is asked for it.
    pub const fn inspects(self) -> bool {
        match self {
            Self::Off => false,
            Self::DryRun | Self::On => true,
        }
    }

    /// Whether a cleaning in this mode changes anything: its hold is stored,
    /// the selected directories are removed, and what it records is not a dry
    /// run. True only for `On`; `DryRun` works out the same things in memory
    /// and removes nothing.
    pub const fn removes(self) -> bool {
        match self {
            Self::Off | Self::DryRun => false,
            Self::On => true,
        }
    }

    /// The mode a cleaning runs in: the one in the settings, narrowed to
    /// `DryRun` when the command line asked for a dry run.
    pub fn effective(configured: Self, dry_run_flag: bool) -> Self {
        match (configured, dry_run_flag) {
            (Self::On, true) => Self::DryRun,
            (mode, _) => mode,
        }
    }
}

/// The volume a disk shortage is about, as a scope. It cannot be made outside
/// the domain: see [`CleanScope`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskScope {
    volume: VolumeName,
}

impl DiskScope {
    /// The volume whose workspaces are cleaned.
    pub fn volume(&self) -> &VolumeName {
        &self.volume
    }
}

/// Which workspaces a cleaning may look at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanScope {
    /// Every workspace lanectl has run a job in, on any volume.
    All,
    /// The workspaces on the volume that ran short of disk.
    Volume(DiskScope),
}

impl CleanScope {
    /// The scope of a disk shortage on `volume`. Only an order of the health
    /// check makes one.
    pub(in crate::domain) fn of_disk(volume: VolumeName) -> Self {
        Self::Volume(DiskScope { volume })
    }

    /// The volume the scope is limited to; `None` for [`CleanScope::All`].
    pub fn volume(&self) -> Option<&VolumeName> {
        match self {
            Self::All => None,
            Self::Volume(disk) => Some(disk.volume()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_only_narrows_on_to_dry_run() {
        use CleanMode::{DryRun, Off, On};
        let cases = [
            (Off, false, Off),
            (Off, true, Off),
            (DryRun, false, DryRun),
            (DryRun, true, DryRun),
            (On, false, On),
            (On, true, DryRun),
        ];
        for (configured, flag, expected) in cases {
            assert_eq!(
                CleanMode::effective(configured, flag),
                expected,
                "{configured:?} {flag}"
            );
        }
    }

    #[test]
    fn only_off_does_not_inspect_and_only_on_removes() {
        let answers = [
            (CleanMode::Off, false, false),
            (CleanMode::DryRun, true, false),
            (CleanMode::On, true, true),
        ];
        assert_eq!(answers.len(), CleanMode::ALL.len());
        for (mode, inspects, removes) in answers {
            assert_eq!(mode.inspects(), inspects, "{mode:?}");
            assert_eq!(mode.removes(), removes, "{mode:?}");
        }
    }

    #[test]
    fn a_mode_is_named_as_the_settings_write_it_and_every_name_reads_back() {
        let names: Vec<_> = CleanMode::ALL.iter().map(|mode| mode.name()).collect();
        assert_eq!(names, ["off", "dry_run", "on"]);
        for mode in CleanMode::ALL {
            assert_eq!(CleanMode::from_name(mode.name()), Some(mode));
        }
        assert_eq!(CleanMode::from_name("enforce"), None);
        assert_eq!(CleanMode::from_name("On"), None);
    }

    #[test]
    fn a_scope_over_all_has_no_volume_and_one_from_a_disk_has_its_volume() {
        assert_eq!(CleanScope::All.volume(), None);
        let volume = VolumeName::new("/data").unwrap();
        let scope = CleanScope::of_disk(volume.clone());
        assert_eq!(scope.volume(), Some(&volume));
    }
}
