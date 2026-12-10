//! The reclaim of space on fakes of every port: what a need selects, what a
//! pressure reaches, what is never taken, and how a claim is held around its
//! removal.
//!
//! The walk is a fixed list of what it found; the clock stands still a hundred
//! days after the epoch, so an occupant written at the epoch is stale.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::collections::BTreeMap;
use std::future::{Future, ready};
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use lanectl_core::app::CleanCancel;
use lanectl_core::app::ports::Clock;
use lanectl_core::app::settings::SpaceSettings;
use lanectl_core::app::space::{
    ClaimSource, DiskFree, DiskFreeError, Found, GitFacts, KeepSource, MarksError, Remove, RunHold,
    SpaceIds, SpacePorts, SpaceReport, Walked, Walker,
};
use lanectl_core::domain::health::Bytes;
use lanectl_core::domain::ids::{OwnerName, WorkspaceKey};
use lanectl_core::domain::protected::Protection;
use lanectl_core::domain::space::{
    Band, Claim, ClaimId, Deletable, Fill, Irreplaceable, KeepMark, Kind, Location, Need, Pattern,
    Pressure, RemovalId, RemovalOutcome, Resource, ResourceName, Rule, Scope, SelectionId, Skip,
    SpaceEvent, Staleness,
};
use lanectl_core::domain::time::{Span, Timestamp};
use lanectl_core::domain::worktree::Read;
use uuid::Uuid;

const DAY_MICROS: i64 = 86_400_000_000;

/// The time the clock stands at.
fn now() -> Timestamp {
    Timestamp::from_micros(100 * DAY_MICROS)
}

/// A time long enough ago to be stale.
fn long_ago() -> Timestamp {
    Timestamp::from_micros(0)
}

/// `hours` before [`now`].
fn hours_ago(hours: u64) -> Timestamp {
    now().saturating_sub(Span::from_secs(hours * 3600))
}

fn at(path: &str) -> Location {
    Location::new(path).unwrap()
}

fn found(path: &str, kind: Kind, size: u64, touched: Timestamp) -> Found {
    Found {
        location: at(path),
        kind,
        size: Bytes::new(size),
        touched,
        holds_denied: false,
        holds_work_tree: false,
    }
}

/// A scope of `/r` with all of it allowed.
fn settings(resources: Vec<Resource>) -> SpaceSettings {
    let scope = Scope::new(
        at("/r"),
        vec![Rule::allow(Pattern::parse("/r").unwrap())],
        Protection::NoPlaces,
    );
    SpaceSettings::new(
        scope,
        resources,
        Staleness::default(),
        Some(Bytes::new(1000)),
    )
}

/// A need of `amount` at `pressure`.
fn need(amount: u64, pressure: Pressure) -> Need {
    Need::of(Bytes::new(amount), Bytes::new(0), pressure)
}

/// What the fakes did, in order: `remove <path>`, `hold <path>`,
/// `release <path>`.
type Journal = Arc<Mutex<Vec<String>>>;

struct FakeWalker {
    walked: Walked,
    walks: AtomicUsize,
}

impl Walker for FakeWalker {
    fn walk(&self, _scope: &Scope) -> impl Future<Output = Walked> + Send {
        self.walks.fetch_add(1, Ordering::SeqCst);
        ready(self.walked.clone())
    }
}

/// How many files git tracks in a place: the first answer at the survey, the
/// second at every ask after it (the re-check right before a removal); a place
/// not written has none.
type Tracked = BTreeMap<Location, (Read<u32>, Read<u32>)>;

struct FakeGit {
    tracked: Tracked,
    asked: Mutex<BTreeMap<Location, usize>>,
}

impl GitFacts for FakeGit {
    fn tracked(&self, at: &Location) -> impl Future<Output = Read<u32>> + Send {
        let mut asked = self.asked.lock().unwrap();
        let times = asked.entry(at.clone()).or_default();
        *times += 1;
        let answer = match self.tracked.get(at) {
            None => Read::Got(0),
            Some((first, _)) if *times == 1 => *first,
            Some((_, later)) => *later,
        };
        ready(answer)
    }
}

struct FakeRemove {
    journal: Journal,
}

impl Remove for FakeRemove {
    fn remove(&self, target: &Deletable) -> impl Future<Output = RemovalOutcome> + Send {
        self.journal
            .lock()
            .unwrap()
            .push(format!("remove {}", target.location()));
        ready(RemovalOutcome::Removed)
    }
}

struct FakeDisk;

impl DiskFree for FakeDisk {
    fn free(&self, _at: &Location) -> impl Future<Output = Result<Bytes, DiskFreeError>> + Send {
        ready(Ok(Bytes::new(0)))
    }
}

struct FakeClaims(Vec<Claim>);

impl ClaimSource for FakeClaims {
    fn claims(&self) -> impl Future<Output = Result<Vec<Claim>, MarksError>> + Send {
        ready(Ok(self.0.clone()))
    }
}

struct FakeKeeps(Vec<KeepMark>);

impl KeepSource for FakeKeeps {
    fn keeps(
        &self,
        _now: Timestamp,
    ) -> impl Future<Output = Result<Vec<KeepMark>, MarksError>> + Send {
        ready(Ok(self.0.clone()))
    }
}

struct FakeHold {
    journal: Journal,
    grant: bool,
}

impl RunHold for FakeHold {
    type Held = String;

    fn hold(&self, claim: &Claim) -> impl Future<Output = Option<String>> {
        let place = claim
            .locations()
            .first()
            .map(ToString::to_string)
            .unwrap_or_default();
        if self.grant {
            self.journal.lock().unwrap().push(format!("hold {place}"));
        }
        ready(self.grant.then_some(place))
    }

    fn release(&self, held: String) -> impl Future<Output = ()> {
        self.journal.lock().unwrap().push(format!("release {held}"));
        ready(())
    }
}

#[derive(Default)]
struct FakeIds(AtomicU64);

impl FakeIds {
    fn next(&self) -> Uuid {
        Uuid::from_u128(u128::from(self.0.fetch_add(1, Ordering::SeqCst)) + 1)
    }
}

impl SpaceIds for FakeIds {
    fn selection_id(&self) -> SelectionId {
        SelectionId::new(self.next())
    }

    fn removal_id(&self) -> RemovalId {
        RemovalId::new(self.next())
    }

    fn claim_id(&self) -> ClaimId {
        ClaimId::new(self.next())
    }
}

struct StillClock;

impl Clock for StillClock {
    fn now(&self) -> Timestamp {
        now()
    }

    fn sleep(&self, _span: Span) -> impl Future<Output = ()> + Send {
        ready(())
    }
}

type Ports = SpacePorts<
    FakeWalker,
    FakeGit,
    FakeRemove,
    FakeDisk,
    FakeClaims,
    FakeKeeps,
    FakeHold,
    FakeIds,
    StillClock,
>;

/// The ports over what the walk found, the claims, the keeps and the files
/// git tracks, sharing one journal.
fn ports(
    found: Vec<Found>,
    claims: Vec<Claim>,
    keeps: Vec<KeepMark>,
    tracked: Tracked,
    grant: bool,
) -> (Ports, Journal) {
    let journal: Journal = Arc::default();
    let ports = SpacePorts {
        walker: FakeWalker {
            walked: Walked {
                found,
                unreadable: Vec::new(),
            },
            walks: AtomicUsize::new(0),
        },
        git: FakeGit {
            tracked,
            asked: Mutex::default(),
        },
        remove: FakeRemove {
            journal: Arc::clone(&journal),
        },
        disk: FakeDisk,
        claims: FakeClaims(claims),
        keeps: FakeKeeps(keeps),
        holds: FakeHold {
            journal: Arc::clone(&journal),
            grant,
        },
        ids: FakeIds::default(),
        clock: StillClock,
    };
    (ports, journal)
}

fn claim_on(path: &str) -> Claim {
    Claim::begin(
        ClaimId::new(Uuid::from_u128(9_000)),
        OwnerName::new("a-run").unwrap(),
        WorkspaceKey::new("/r/c").unwrap(),
        None,
        vec![at(path)],
        long_ago(),
    )
    .0
}

/// A stale free target, a stale kept one, a stale claimed one and a vendored
/// `node_modules` that git tracks three files in, each of 100 bytes.
fn marked_disk(grant: bool) -> (Ports, Journal) {
    let mut tracked = Tracked::new();
    tracked.insert(at("/r/v/node_modules"), (Read::Got(3), Read::Got(3)));
    ports(
        vec![
            found("/r/a/target", Kind::CargoTarget, 100, long_ago()),
            found("/r/k/target", Kind::CargoTarget, 100, long_ago()),
            found("/r/c/target", Kind::CargoTarget, 100, long_ago()),
            found("/r/v/node_modules", Kind::NodeModules, 100, long_ago()),
        ],
        vec![claim_on("/r/c/target")],
        vec![KeepMark {
            location: at("/r/k/target"),
        }],
        tracked,
        grant,
    )
}

async fn reclaim(ports: &Ports, settings: &SpaceSettings, need: Need) -> SpaceReport {
    ports
        .reclaim(settings, need, &CleanCancel::never())
        .await
        .unwrap()
}

fn picked(report: &SpaceReport) -> Vec<String> {
    report
        .selection
        .picked()
        .iter()
        .map(|candidate| candidate.location().to_string())
        .collect()
}

fn journal(journal: &Journal) -> Vec<String> {
    journal.lock().unwrap().clone()
}

#[tokio::test]
async fn a_need_of_nothing_walks_nothing_and_selects_nothing() {
    let (ports, journal_of) = marked_disk(true);
    let report = reclaim(&ports, &settings(Vec::new()), need(0, Pressure::Critical)).await;

    assert!(report.need.is_nothing());
    assert!(report.selection.picked().is_empty());
    assert_eq!(report.selection.fill(), Fill::Nothing);
    assert!(report.removals.is_empty());
    assert_eq!(ports.walker.walks.load(Ordering::SeqCst), 0);
    assert!(journal(&journal_of).is_empty());
}

#[tokio::test]
async fn a_warning_leaves_the_kept_and_the_claimed_and_says_the_need_is_unmet() {
    let (ports, journal_of) = marked_disk(true);
    let report = reclaim(&ports, &settings(Vec::new()), need(1000, Pressure::Warning)).await;

    assert_eq!(picked(&report), ["/r/a/target"]);
    assert_eq!(journal(&journal_of), ["remove /r/a/target"]);
    assert_eq!(
        report.selection.fill(),
        Fill::Unmet {
            short: Bytes::new(900)
        }
    );
    assert!(report.events.iter().any(|event| matches!(
        event,
        SpaceEvent::NeedUnmet { short, .. } if *short == Bytes::new(900)
    )));
}

#[tokio::test]
async fn a_critical_pressure_takes_the_kept_and_the_claimed_holding_the_claim() {
    let (ports, journal_of) = marked_disk(true);
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(1000, Pressure::Critical),
    )
    .await;

    let picked = picked(&report);
    assert_eq!(picked.len(), 3);
    assert!(picked.contains(&"/r/k/target".to_owned()));
    assert!(picked.contains(&"/r/c/target".to_owned()));
    let done = journal(&journal_of);
    let claimed: Vec<&String> = done
        .iter()
        .filter(|line| line.ends_with("/r/c/target"))
        .collect();
    assert_eq!(
        claimed,
        [
            "hold /r/c/target",
            "remove /r/c/target",
            "release /r/c/target"
        ]
    );
    assert_eq!(report.removals.len(), 3);
}

#[tokio::test]
async fn a_claim_that_cannot_be_held_is_skipped() {
    let (ports, journal_of) = marked_disk(false);
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(1000, Pressure::Critical),
    )
    .await;

    assert!(!journal(&journal_of).contains(&"remove /r/c/target".to_owned()));
    assert!(
        report
            .skipped
            .iter()
            .any(|(place, why)| place == &at("/r/c/target")
                && matches!(why, Skip::ClaimNotHeld(_)))
    );
}

#[tokio::test]
async fn a_resource_git_tracks_files_in_is_never_selected_even_at_critical() {
    let (ports, journal_of) = marked_disk(true);
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(1_000_000, Pressure::Critical),
    )
    .await;

    assert!(!picked(&report).contains(&"/r/v/node_modules".to_owned()));
    assert!(!journal(&journal_of).contains(&"remove /r/v/node_modules".to_owned()));
    let guarded = report
        .guarded
        .iter()
        .find(|guarded| guarded.occupant().location() == &at("/r/v/node_modules"))
        .expect("the vendored node_modules is guarded");
    assert_eq!(guarded.why(), Irreplaceable::Tracked { files: 3 });
}

#[tokio::test]
async fn a_resource_whose_tracked_files_cannot_be_read_is_never_selected() {
    let mut tracked = Tracked::new();
    tracked.insert(at("/r/u/target"), (Read::Failed, Read::Failed));
    let (ports, journal_of) = ports(
        vec![found("/r/u/target", Kind::CargoTarget, 100, long_ago())],
        Vec::new(),
        Vec::new(),
        tracked,
        true,
    );
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(1_000_000, Pressure::Critical),
    )
    .await;

    assert!(report.selection.picked().is_empty());
    assert!(journal(&journal_of).is_empty());
    assert_eq!(report.guarded.len(), 1);
    assert_eq!(report.guarded[0].why(), Irreplaceable::TrackedUnread);
}

#[tokio::test]
async fn a_resource_git_began_to_track_files_in_after_the_survey_is_skipped_not_removed() {
    let mut tracked = Tracked::new();
    tracked.insert(at("/r/d/target"), (Read::Got(0), Read::Got(2)));
    let (ports, journal_of) = ports(
        vec![
            found("/r/d/target", Kind::CargoTarget, 100, long_ago()),
            found("/r/e/target", Kind::CargoTarget, 100, long_ago()),
        ],
        Vec::new(),
        Vec::new(),
        tracked,
        true,
    );
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(1_000_000, Pressure::Critical),
    )
    .await;

    assert_eq!(picked(&report).len(), 2);
    assert_eq!(journal(&journal_of), ["remove /r/e/target"]);
    assert!(report.skipped.iter().any(|(place, why)| {
        place == &at("/r/d/target") && *why == Skip::Tracked(Irreplaceable::Tracked { files: 2 })
    }));
}

#[tokio::test]
async fn build_output_holding_a_work_tree_is_never_selected_but_a_cache_is() {
    let mut inner = found("/r/p/.venv", Kind::PythonVenv, 100, long_ago());
    inner.holds_work_tree = true;
    let mut cache = found("/r/.cargo/git", Kind::Cache, 100, long_ago());
    cache.holds_work_tree = true;
    let (ports, journal_of) = ports(
        vec![inner, cache],
        Vec::new(),
        Vec::new(),
        Tracked::new(),
        true,
    );
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(1_000_000, Pressure::Critical),
    )
    .await;

    assert_eq!(picked(&report), ["/r/.cargo/git"]);
    assert_eq!(journal(&journal_of), ["remove /r/.cargo/git"]);
    assert_eq!(report.guarded.len(), 1);
    assert_eq!(report.guarded[0].why(), Irreplaceable::HoldsWorkTree);
}

#[tokio::test]
async fn copies_beyond_a_resources_count_go_stale() {
    let (ports, journal_of) = ports(
        vec![
            found("/r/x/node_modules", Kind::NodeModules, 100, hours_ago(1)),
            found("/r/y/node_modules", Kind::NodeModules, 100, hours_ago(2)),
            found("/r/z/node_modules", Kind::NodeModules, 100, hours_ago(3)),
        ],
        Vec::new(),
        Vec::new(),
        Tracked::new(),
        true,
    );
    let deps = Resource::new(
        ResourceName::new("deps").unwrap(),
        Kind::NodeModules,
        vec![Pattern::parse("glob:/r/*/node_modules").unwrap()],
        NonZeroU16::new(1).unwrap(),
    );
    let settings = settings(vec![deps]);

    let survey = ports.survey(&settings).await.unwrap();
    let bands: BTreeMap<String, Band> = survey
        .assessment
        .candidates()
        .iter()
        .map(|candidate| (candidate.location().to_string(), candidate.band()))
        .collect();
    assert_eq!(bands["/r/x/node_modules"], Band::Recent);
    assert_eq!(bands["/r/y/node_modules"], Band::Stale);
    assert_eq!(bands["/r/z/node_modules"], Band::Stale);

    let report = reclaim(&ports, &settings, need(1000, Pressure::Warning)).await;
    let mut removed = journal(&journal_of);
    removed.sort();
    assert_eq!(
        removed,
        ["remove /r/y/node_modules", "remove /r/z/node_modules"]
    );
    assert!(!picked(&report).contains(&"/r/x/node_modules".to_owned()));
}
