//! What a watched thing is called, and which of its two levels an alert is
//! about (rules R-L1, R-L2 and R-L7).
//!
//! ```text
//!   GaugeId::Disk(DiskSlot::Main)            "disk"          the disk of `[health.disk]`
//!   GaugeId::Disk(DiskSlot::Named(data))     "disk:data"     a disk added as `[health.disks.data]`
//!   GaugeId::Memory                          "memory"
//!   GaugeId::Swap                            "swap"
//!   GaugeId::Processes(java)                 "processes:java"   a group of processes, `[health.processes.java]`
//!   GaugeId::Pressure                        "pressure"      the memory pressure of the system, `[health.pressure]`
//!
//!   Level::Warning < Level::Critical         "warning" "critical"
//!   Alarm { gauge, level }                   "disk"   "disk critical"   "disk:data critical"
//!                                            (the first level is not spelt)
//! ```
//!
//! # Invariants
//!
//! - A thing watched has one name, and the name tells which kind of resource it
//!   is: [`GaugeId::name`] writes it and [`GaugeId::from_name`] reads it, the
//!   one pair of functions that does. The three names that existed before
//!   disks could be added (`disk`, `memory`, `swap`) are spelt as they were.
//! - [`GaugeId::kind`] is the one function that says which resource a name is
//!   about. Nothing else matches on the variants to find it out.
//! - The name of an added disk and the name of a group of processes are one or
//!   more of ASCII letters, digits, `-` and `_`, checked by one function
//!   (`check_name`) whose fault names no kind: [`DiskName::new`] and
//!   [`GroupName::new`] each put their own words to it. So no disk can be named
//!   like another kind, nor an added disk like the main one, and a group's name
//!   is never `processes` alone; a space cannot make `disk a critical` read as
//!   two things (`Alarm::name` joins the gauge and the level with a space); and
//!   a `.` cannot make a settings key such as `health.disks.a.b.path`
//!   ambiguous.
//! - The levels are ordered, and the names of the levels are in one table,
//!   [`Level::ALL`]; [`Level::name`] and [`Level::from_name`] read it. The
//!   first level is left out when a name is made of a gauge and a level
//!   ([`Alarm::name`], [`Alarm::to_fields`], the key of a reaction), so what
//!   was stored before levels existed reads the same.
//! - Nothing here reads a file, a clock or the environment.
//!
//! # Errors
//!
//! [`InvalidDiskName`] and [`InvalidGroupName`] for a name that is empty or
//! holds a character it must not; [`InvalidGaugeName`] for a text that names
//! no gauge;
//! [`InvalidAlarmFields`] for stored fields that name no alarm.

use thiserror::Error;

use super::kind::GaugeKind;
use crate::domain::names::named;

/// What is wrong with a name that is made of ASCII letters, digits, `-` and
/// `_`. It names no kind: the type that asked says what the name is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::domain) enum NameFault {
    /// The text was empty.
    Empty,
    /// The first character that is not allowed.
    BadChar(char),
}

/// The one check of the name of a disk, a group or a worktree project: not
/// empty, and ASCII letters, digits, `-` and `_` only.
pub(in crate::domain) fn check_name(raw: &str) -> Result<(), NameFault> {
    if raw.is_empty() {
        return Err(NameFault::Empty);
    }
    match raw
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
    {
        Some(found) => Err(NameFault::BadChar(found)),
        None => Ok(()),
    }
}

/// Why a text is not the name of an added disk.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidDiskName {
    /// The text was empty.
    #[error("a disk name must not be empty; it is made of ASCII letters, digits, `-` and `_`")]
    Empty,
    /// The text held a character that is not an ASCII letter, a digit, `-` or
    /// `_`.
    #[error(
        "a disk name must not contain {found:?}; it is made of ASCII letters, digits, `-` and `_`"
    )]
    BadChar {
        /// The first character that is not allowed.
        found: char,
    },
}

/// The name of a disk that was added to `[health.disk]`, such as `data` for
/// `[health.disks.data]`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct DiskName(String);

impl DiskName {
    /// Checks `raw` and wraps it.
    ///
    /// # Errors
    ///
    /// [`InvalidDiskName`] when `raw` is empty or holds a character that is
    /// not an ASCII letter, a digit, `-` or `_`.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidDiskName> {
        let raw = raw.into();
        match check_name(&raw) {
            Ok(()) => Ok(Self(raw)),
            Err(NameFault::Empty) => Err(InvalidDiskName::Empty),
            Err(NameFault::BadChar(found)) => Err(InvalidDiskName::BadChar { found }),
        }
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for DiskName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a text is not the name of a group of processes.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidGroupName {
    /// The text was empty.
    #[error(
        "a process group name must not be empty; it is made of ASCII letters, digits, `-` and `_`"
    )]
    Empty,
    /// The text held a character that is not an ASCII letter, a digit, `-` or
    /// `_`.
    #[error(
        "a process group name must not contain {found:?}; it is made of ASCII letters, digits, `-` and `_`"
    )]
    BadChar {
        /// The first character that is not allowed.
        found: char,
    },
}

/// The name of a group of processes, such as `java` for
/// `[health.processes.java]`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct GroupName(String);

impl GroupName {
    /// Checks `raw` and wraps it.
    ///
    /// # Errors
    ///
    /// [`InvalidGroupName`] when `raw` is empty or holds a character that is
    /// not an ASCII letter, a digit, `-` or `_`.
    pub fn new(raw: impl Into<String>) -> Result<Self, InvalidGroupName> {
        let raw = raw.into();
        match check_name(&raw) {
            Ok(()) => Ok(Self(raw)),
            Err(NameFault::Empty) => Err(InvalidGroupName::Empty),
            Err(NameFault::BadChar(found)) => Err(InvalidGroupName::BadChar { found }),
        }
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for GroupName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Which disk of the settings: the one of `[health.disk]`, or one that was
/// added under a name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum DiskSlot {
    /// The disk of `[health.disk]`.
    Main,
    /// A disk of `[health.disks.<name>]`.
    Named(DiskName),
}

/// Why a text names no gauge.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidGaugeName {
    /// The text is none of the names a gauge has.
    #[error("{0:?} names no resource that is watched")]
    Unknown(String),
    /// The text is `disk:` and a name that no disk can have.
    #[error("not a disk name")]
    BadDiskName(#[source] InvalidDiskName),
    /// The text is `processes:` and a name that no group can have.
    #[error("not a process group name")]
    BadGroupName(#[source] InvalidGroupName),
}

/// What a health check watches, by name: the one thing a record, an event, a
/// reaction and a line of `status` are about.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub enum GaugeId {
    /// The free space of one volume.
    Disk(DiskSlot),
    /// The memory available to programs.
    Memory,
    /// The swap in use.
    Swap,
    /// The resident memory of one group of processes.
    Processes(GroupName),
    /// How hard the system says the memory is pressed.
    Pressure,
}

impl GaugeId {
    /// The resource this is about. The one function that answers it.
    pub const fn kind(&self) -> GaugeKind {
        match self {
            Self::Disk(_) => GaugeKind::DiskFree,
            Self::Memory => GaugeKind::MemoryAvailable,
            Self::Swap => GaugeKind::SwapUsed,
            Self::Processes(_) => GaugeKind::ProcessMemory,
            Self::Pressure => GaugeKind::MemoryPressure,
        }
    }

    /// The name, as the settings, the store and the output spell it: the
    /// resource's name, and for an added disk or a group `:` and its name.
    pub fn name(&self) -> String {
        match self {
            Self::Disk(DiskSlot::Named(name)) => {
                format!("{}:{name}", self.kind().name())
            }
            Self::Processes(name) => format!("{}:{name}", self.kind().name()),
            Self::Disk(DiskSlot::Main) | Self::Memory | Self::Swap | Self::Pressure => {
                self.kind().name().to_owned()
            }
        }
    }

    /// The gauge a name stands for.
    ///
    /// # Errors
    ///
    /// [`InvalidGaugeName`] when `text` is no name [`GaugeId::name`] makes.
    pub fn from_name(text: &str) -> Result<Self, InvalidGaugeName> {
        let disk = GaugeKind::DiskFree.name();
        if let Some(name) = text
            .strip_prefix(disk)
            .and_then(|rest| rest.strip_prefix(':'))
        {
            return DiskName::new(name)
                .map(|name| Self::Disk(DiskSlot::Named(name)))
                .map_err(InvalidGaugeName::BadDiskName);
        }
        let processes = GaugeKind::ProcessMemory.name();
        if let Some(name) = text
            .strip_prefix(processes)
            .and_then(|rest| rest.strip_prefix(':'))
        {
            return GroupName::new(name)
                .map(Self::Processes)
                .map_err(InvalidGaugeName::BadGroupName);
        }
        match GaugeKind::from_name(text) {
            Some(GaugeKind::DiskFree) => Ok(Self::Disk(DiskSlot::Main)),
            Some(GaugeKind::MemoryAvailable) => Ok(Self::Memory),
            Some(GaugeKind::SwapUsed) => Ok(Self::Swap),
            Some(GaugeKind::MemoryPressure) => Ok(Self::Pressure),
            // A group is always named: the kind's name alone names no gauge.
            Some(GaugeKind::ProcessMemory) | None => {
                Err(InvalidGaugeName::Unknown(text.to_owned()))
            }
        }
    }
}

named! {
    /// How short a resource is: the levels of a rule, in order. The name is how
    /// the settings, the store and the output spell a level.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub enum Level {
        /// The first level: the resource is getting short.
        Warning => "warning",
        /// The second level, past the first: it is very short.
        Critical => "critical",
    }
}

impl Level {
    /// The first level, the one that is not spelt in a name.
    pub const FIRST: Self = Self::Warning;

    /// Whether this is the first level, the one that is not spelt when a name
    /// is made of a gauge and a level.
    pub fn is_first(self) -> bool {
        self == Self::FIRST
    }
}

/// Why two stored fields name no alarm.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidAlarmFields {
    /// The resource is no gauge's name.
    #[error("the resource is not a gauge")]
    Gauge(#[source] InvalidGaugeName),
    /// The level is no level's name.
    #[error("{0:?} is not a level")]
    Level(String),
}

/// The fields a store keeps an alarm in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlarmFields {
    /// The gauge's name.
    pub resource: String,
    /// The level's name, set only when the level is not the first.
    pub level: Option<String>,
}

/// One level of one gauge: what an alert, a recovery and a reaction answer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "infra", derive(serde::Serialize, serde::Deserialize))]
pub struct Alarm {
    /// The thing that is watched.
    pub gauge: GaugeId,
    /// The level of its rule.
    pub level: Level,
}

impl Alarm {
    /// The name as the output spells it: the gauge's name, and the level's
    /// after a space unless it is the first.
    pub fn name(&self) -> String {
        if self.level.is_first() {
            self.gauge.name()
        } else {
            format!("{} {}", self.gauge.name(), self.level.name())
        }
    }

    /// The two fields a store keeps an alarm in.
    pub fn to_fields(&self) -> AlarmFields {
        AlarmFields {
            resource: self.gauge.name(),
            level: (!self.level.is_first()).then(|| self.level.name().to_owned()),
        }
    }

    /// The alarm two stored fields say; no level is the first level.
    ///
    /// # Errors
    ///
    /// [`InvalidAlarmFields`] when the resource names no gauge or the level
    /// names no level.
    pub fn from_fields(resource: &str, level: Option<&str>) -> Result<Self, InvalidAlarmFields> {
        let gauge = GaugeId::from_name(resource).map_err(InvalidAlarmFields::Gauge)?;
        let level = match level {
            None => Level::FIRST,
            Some(text) => {
                Level::from_name(text).ok_or_else(|| InvalidAlarmFields::Level(text.to_owned()))?
            }
        };
        Ok(Self { gauge, level })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(text: &str) -> GaugeId {
        GaugeId::Disk(DiskSlot::Named(DiskName::new(text).unwrap()))
    }

    fn group(text: &str) -> GaugeId {
        GaugeId::Processes(GroupName::new(text).unwrap())
    }

    #[test]
    fn a_group_name_follows_the_rule_of_a_disk_name_and_says_its_own_words() {
        for good in ["java", "Old-daemons", "x_y", "9"] {
            assert_eq!(GroupName::new(good).unwrap().as_str(), good);
            assert!(DiskName::new(good).is_ok(), "{good}");
        }
        assert_eq!(GroupName::new(""), Err(InvalidGroupName::Empty));
        for (bad, found) in [
            ("a:b", ':'),
            ("a/b", '/'),
            ("a b", ' '),
            ("x.y", '.'),
            ("日本", '日'),
        ] {
            assert_eq!(
                GroupName::new(bad),
                Err(InvalidGroupName::BadChar { found }),
                "{bad:?}"
            );
            assert_eq!(
                DiskName::new(bad),
                Err(InvalidDiskName::BadChar { found }),
                "the same check for a disk: {bad:?}"
            );
        }
        let message = GroupName::new("a b").unwrap_err().to_string();
        assert!(message.starts_with("a process group name"), "{message}");
        assert!(
            message.contains("letters, digits, `-` and `_`"),
            "{message}"
        );
        let disk = DiskName::new("a b").unwrap_err().to_string();
        assert!(disk.starts_with("a disk name"), "{disk}");
    }

    #[test]
    fn a_group_is_never_named_by_the_kind_alone_or_with_nothing_after_it() {
        assert_eq!(
            GaugeId::from_name("processes"),
            Err(InvalidGaugeName::Unknown("processes".into()))
        );
        assert_eq!(
            GaugeId::from_name("processes:"),
            Err(InvalidGaugeName::BadGroupName(InvalidGroupName::Empty))
        );
        assert_eq!(
            GaugeId::from_name("processes:a/b"),
            Err(InvalidGaugeName::BadGroupName(InvalidGroupName::BadChar {
                found: '/'
            }))
        );
        assert!(GaugeId::from_name("processes:a:b").is_err());
        assert!(GaugeId::from_name("processes ").is_err());
        assert_eq!(GaugeId::from_name("processes:java"), Ok(group("java")));
    }

    #[test]
    fn a_disk_name_is_ascii_letters_digits_dash_and_underscore_only() {
        for good in ["data", "Data-2", "x_y", "9"] {
            assert_eq!(DiskName::new(good).unwrap().as_str(), good);
        }
        assert_eq!(DiskName::new(""), Err(InvalidDiskName::Empty));
        for error in [
            DiskName::new("").unwrap_err(),
            DiskName::new("a b").unwrap_err(),
        ] {
            assert!(
                error.to_string().contains("letters, digits, `-` and `_`"),
                "{error}"
            );
        }
        for (bad, found) in [
            ("a:b", ':'),
            ("a/b", '/'),
            ("a\nb", '\n'),
            ("a b", ' '),
            ("a critical", ' '),
            ("x.y_z", '.'),
            ("日本語", '日'),
        ] {
            assert_eq!(
                DiskName::new(bad),
                Err(InvalidDiskName::BadChar { found }),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn every_gauge_has_one_name_that_reads_back_and_says_its_kind() {
        let cases = [
            (GaugeId::Disk(DiskSlot::Main), "disk", GaugeKind::DiskFree),
            (named("data"), "disk:data", GaugeKind::DiskFree),
            (GaugeId::Memory, "memory", GaugeKind::MemoryAvailable),
            (GaugeId::Swap, "swap", GaugeKind::SwapUsed),
            (group("java"), "processes:java", GaugeKind::ProcessMemory),
            (
                group("old-daemons"),
                "processes:old-daemons",
                GaugeKind::ProcessMemory,
            ),
            (GaugeId::Pressure, "pressure", GaugeKind::MemoryPressure),
        ];
        for (id, name, kind) in cases {
            assert_eq!(id.name(), name);
            assert_eq!(id.kind(), kind);
            assert_eq!(GaugeId::from_name(name), Ok(id));
        }
    }

    #[test]
    fn a_text_that_is_no_gauge_name_is_refused() {
        for text in [
            "",
            "cpu",
            "Disk",
            "disk ",
            "memory:x",
            "swap:a",
            "pressure:x",
            "Pressure",
            "disk:disk:x",
        ] {
            assert!(GaugeId::from_name(text).is_err(), "{text:?}");
        }
        assert_eq!(
            GaugeId::from_name("cpu"),
            Err(InvalidGaugeName::Unknown("cpu".into()))
        );
        assert_eq!(
            GaugeId::from_name("disk:"),
            Err(InvalidGaugeName::BadDiskName(InvalidDiskName::Empty))
        );
        assert_eq!(
            GaugeId::from_name("disk:a/b"),
            Err(InvalidGaugeName::BadDiskName(InvalidDiskName::BadChar {
                found: '/'
            }))
        );
    }

    #[test]
    fn the_gauges_are_ordered_by_kind_and_then_by_name() {
        let mut ids = [
            GaugeId::Swap,
            named("b"),
            GaugeId::Memory,
            group("b"),
            named("a"),
            group("a"),
            GaugeId::Pressure,
            GaugeId::Disk(DiskSlot::Main),
        ];
        ids.sort();
        let names: Vec<String> = ids.iter().map(GaugeId::name).collect();
        assert_eq!(
            names,
            [
                "disk",
                "disk:a",
                "disk:b",
                "memory",
                "swap",
                "processes:a",
                "processes:b",
                "pressure"
            ]
        );
    }

    #[test]
    fn the_levels_are_ordered_and_have_one_name_each() {
        assert!(Level::Warning < Level::Critical);
        let names: Vec<&str> = Level::ALL.iter().map(|level| level.name()).collect();
        assert_eq!(names, ["warning", "critical"]);
        for level in Level::ALL {
            assert_eq!(Level::from_name(level.name()), Some(level));
        }
        assert_eq!(Level::from_name("Critical"), None);
        assert!(Level::Warning.is_first());
        assert!(!Level::Critical.is_first());
    }

    #[test]
    fn an_alarm_leaves_the_first_level_out_of_its_name_and_its_fields() {
        let cases = [
            (GaugeId::Disk(DiskSlot::Main), Level::Warning, "disk", None),
            (
                GaugeId::Disk(DiskSlot::Main),
                Level::Critical,
                "disk critical",
                Some("critical"),
            ),
            (named("data"), Level::Warning, "disk:data", None),
            (
                named("data"),
                Level::Critical,
                "disk:data critical",
                Some("critical"),
            ),
            (GaugeId::Swap, Level::Warning, "swap", None),
        ];
        for (gauge, level, name, stored_level) in cases {
            let alarm = Alarm { gauge, level };
            assert_eq!(alarm.name(), name);
            let fields = alarm.to_fields();
            assert_eq!(fields.level.as_deref(), stored_level);
            assert_eq!(
                Alarm::from_fields(&fields.resource, fields.level.as_deref()),
                Ok(alarm)
            );
        }
    }

    #[test]
    fn fields_that_name_no_alarm_are_refused() {
        assert_eq!(
            Alarm::from_fields("disk", Some("severe")),
            Err(InvalidAlarmFields::Level("severe".into()))
        );
        assert!(matches!(
            Alarm::from_fields("cpu", None),
            Err(InvalidAlarmFields::Gauge(_))
        ));
    }
}
