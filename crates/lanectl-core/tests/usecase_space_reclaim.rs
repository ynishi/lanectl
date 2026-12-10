//! The reclaim of space on fakes of every port: what a pressure reaches, in
//! which order, when the reclaim stops, what is never taken, how a claim is
//! held around its removal, and how what a walk found is used again.
//!
//! The walk is a fixed list of what it found (less what is gone); the disk
//! has as much more free after a removal as the place removed took; the clock
//! stands still a hundred days after the epoch, so an occupant written at the
//! epoch is stale.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "a failing assertion is how a test reports"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::future::{Future, ready};
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use lanectl_core::app::CleanCancel;
use lanectl_core::app::ports::Clock;
use lanectl_core::app::settings::SpaceSettings;
use lanectl_core::app::space::{
    ClaimSource, Discovery, DiskFree, DiskFreeError, Found, FoundCache, GitFacts, MarksError,
    Remove, RunHold, SpaceIds, SpacePorts, SpaceReport, Walked, Walker,
};
use lanectl_core::domain::health::Bytes;
use lanectl_core::domain::ids::{OwnerName, WorkspaceKey};
use lanectl_core::domain::protected::Protection;
use lanectl_core::domain::space::{
    Band, Claim, ClaimId, Deletable, Irreplaceable, Kind, Location, Need, Pattern, Pressure, Read,
    RemovalId, RemovalOutcome, Resource, ResourceName, Rule, Scope, SelectionId, Skip, SpaceEvent,
    Staleness,
};
use lanectl_core::domain::time::{Span, Timestamp};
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

fn found(path: &str, kind: Kind, touched: Timestamp) -> Found {
    Found {
        location: at(path),
        kind,
        touched,
        holds_denied: false,
        holds_work_tree: false,
    }
}

/// A scope of `/r` with all of it allowed.
fn scope() -> Scope {
    Scope::new(
        at("/r"),
        vec![Rule::allow(Pattern::parse("/r").unwrap())],
        Protection::NoPlaces,
    )
}

fn settings(resources: Vec<Resource>) -> SpaceSettings {
    SpaceSettings::new(
        scope(),
        resources,
        Staleness::default(),
        Some(Bytes::new(1000)),
    )
}

/// A need to have `recover_above` free when the disk has what it has now, at
/// `pressure`.
fn need(ports: &Ports, recover_above: u64, pressure: Pressure) -> Need {
    let free = ports.disk.free.load(Ordering::SeqCst);
    Need::of(Bytes::new(recover_above), Bytes::new(free), pressure)
}

/// What the fakes did, in order: `remove <path>`, `hold <path>`,
/// `release <path>`.
type Journal = Arc<Mutex<Vec<String>>>;

/// The places no longer there: removed, or gone by another hand.
type Gone = Arc<Mutex<BTreeSet<Location>>>;

struct FakeWalker {
    found: Vec<Found>,
    gone: Gone,
    work_trees: BTreeMap<Location, Read<bool>>,
    walks: AtomicUsize,
    measured: AtomicUsize,
}

impl Walker for FakeWalker {
    fn walk(&self, _scope: &Scope) -> impl Future<Output = Walked> + Send {
        self.walks.fetch_add(1, Ordering::SeqCst);
        let gone = self.gone.lock().unwrap();
        let found = self
            .found
            .iter()
            .filter(|found| !gone.contains(&found.location))
            .cloned()
            .collect();
        ready(Walked {
            found,
            unreadable: Vec::new(),
        })
    }

    fn present(&self, places: Vec<Location>) -> impl Future<Output = Vec<bool>> + Send {
        let gone = self.gone.lock().unwrap();
        ready(places.iter().map(|place| !gone.contains(place)).collect())
    }

    fn work_tree_below(&self, at: &Location) -> impl Future<Output = Read<bool>> + Send {
        ready(self.work_trees.get(at).copied().unwrap_or(Read::Got(false)))
    }

    fn measure(
        &self,
        _scope: &Scope,
        places: Vec<Location>,
    ) -> impl Future<Output = Vec<Read<Bytes>>> + Send {
        self.measured.fetch_add(places.len(), Ordering::SeqCst);
        ready(places.iter().map(|_| Read::Got(Bytes::new(100))).collect())
    }
}

/// What the last walk found, kept in memory.
#[derive(Default)]
struct FakeCache {
    kept: Mutex<Option<Discovery>>,
}

impl FakeCache {
    fn kept(&self) -> Option<Discovery> {
        self.kept.lock().unwrap().clone()
    }
}

impl FoundCache for FakeCache {
    fn load(&self) -> impl Future<Output = Option<Discovery>> + Send {
        ready(self.kept())
    }

    fn save(&self, discovery: &Discovery) -> impl Future<Output = ()> + Send {
        *self.kept.lock().unwrap() = Some(discovery.clone());
        ready(())
    }
}

/// How many files git tracks in a place; a place not written has none.
type Tracked = BTreeMap<Location, Read<u32>>;

struct FakeGit {
    tracked: Tracked,
    asked: Mutex<Vec<Location>>,
}

impl FakeGit {
    fn asked(&self) -> Vec<String> {
        self.asked
            .lock()
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect()
    }
}

impl GitFacts for FakeGit {
    fn tracked(&self, at: &Location) -> impl Future<Output = Read<u32>> + Send {
        self.asked.lock().unwrap().push(at.clone());
        ready(self.tracked.get(at).copied().unwrap_or(Read::Got(0)))
    }
}

/// Removes a place: it is gone, and the disk has 100 bytes more free.
struct FakeRemove {
    journal: Journal,
    gone: Gone,
    free: Arc<AtomicU64>,
}

impl Remove for FakeRemove {
    fn remove(&self, target: &Deletable) -> impl Future<Output = RemovalOutcome> + Send {
        self.journal
            .lock()
            .unwrap()
            .push(format!("remove {}", target.location()));
        self.gone.lock().unwrap().insert(target.location().clone());
        self.free.fetch_add(100, Ordering::SeqCst);
        ready(RemovalOutcome::Removed)
    }
}

struct FakeDisk {
    free: Arc<AtomicU64>,
    reads: AtomicUsize,
}

impl DiskFree for FakeDisk {
    fn free(&self, _at: &Location) -> impl Future<Output = Result<Bytes, DiskFreeError>> + Send {
        self.reads.fetch_add(1, Ordering::SeqCst);
        ready(Ok(Bytes::new(self.free.load(Ordering::SeqCst))))
    }
}

struct FakeClaims(Vec<Claim>);

impl ClaimSource for FakeClaims {
    fn claims(&self) -> impl Future<Output = Result<Vec<Claim>, MarksError>> + Send {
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
    FakeHold,
    FakeIds,
    StillClock,
    FakeCache,
>;

/// What a test sets up besides what the walk finds.
#[derive(Default)]
struct Setup {
    claims: Vec<Claim>,
    tracked: Tracked,
    work_trees: BTreeMap<Location, Read<bool>>,
    refuse_holds: bool,
}

/// The ports over what the walk finds and `setup`, on a disk with nothing
/// free, sharing one journal.
fn ports(found: Vec<Found>, setup: Setup) -> (Ports, Journal) {
    let journal: Journal = Arc::default();
    let gone: Gone = Arc::default();
    let free = Arc::new(AtomicU64::new(0));
    let ports = SpacePorts {
        walker: FakeWalker {
            found,
            gone: Arc::clone(&gone),
            work_trees: setup.work_trees,
            walks: AtomicUsize::new(0),
            measured: AtomicUsize::new(0),
        },
        git: FakeGit {
            tracked: setup.tracked,
            asked: Mutex::default(),
        },
        remove: FakeRemove {
            journal: Arc::clone(&journal),
            gone,
            free: Arc::clone(&free),
        },
        disk: FakeDisk {
            free,
            reads: AtomicUsize::new(0),
        },
        claims: FakeClaims(setup.claims),
        holds: FakeHold {
            journal: Arc::clone(&journal),
            grant: !setup.refuse_holds,
        },
        ids: FakeIds::default(),
        clock: StillClock,
        cache: FakeCache::default(),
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

/// Two stale free targets (`k` the place a keep of an earlier version named),
/// a stale claimed one and a vendored `node_modules` that git tracks three
/// files in.
fn marked_disk(refuse_holds: bool) -> (Ports, Journal) {
    let mut tracked = Tracked::new();
    tracked.insert(at("/r/v/node_modules"), Read::Got(3));
    ports(
        vec![
            found("/r/a/target", Kind::CargoTarget, long_ago()),
            found("/r/k/target", Kind::CargoTarget, long_ago()),
            found("/r/c/target", Kind::CargoTarget, long_ago()),
            found("/r/v/node_modules", Kind::NodeModules, long_ago()),
        ],
        Setup {
            claims: vec![claim_on("/r/c/target")],
            tracked,
            refuse_holds,
            ..Setup::default()
        },
    )
}

/// Three stale targets, `a`, `b` and `c`, and nothing else.
fn three_targets() -> (Ports, Journal) {
    ports(
        vec![
            found("/r/a/target", Kind::CargoTarget, long_ago()),
            found("/r/b/target", Kind::CargoTarget, long_ago()),
            found("/r/c/target", Kind::CargoTarget, long_ago()),
        ],
        Setup::default(),
    )
}

async fn reclaim(ports: &Ports, settings: &SpaceSettings, need: Need) -> SpaceReport {
    ports
        .reclaim(settings, need, &CleanCancel::never())
        .await
        .unwrap()
}

fn removed(report: &SpaceReport) -> Vec<String> {
    report
        .removals
        .iter()
        .map(|removal| removal.location().to_string())
        .collect()
}

fn journal(journal: &Journal) -> Vec<String> {
    journal.lock().unwrap().clone()
}

fn walks(ports: &Ports) -> usize {
    ports.walker.walks.load(Ordering::SeqCst)
}

#[tokio::test]
async fn a_need_of_nothing_walks_nothing_and_removes_nothing() {
    let (ports, journal_of) = marked_disk(false);
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(&ports, 0, Pressure::Critical),
    )
    .await;

    assert!(report.need.is_nothing());
    assert!(report.removals.is_empty());
    assert_eq!(walks(&ports), 0);
    assert!(journal(&journal_of).is_empty());
}

#[tokio::test]
async fn a_warning_leaves_the_claimed_and_says_the_need_is_unmet() {
    let (ports, journal_of) = marked_disk(false);
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(&ports, 1000, Pressure::Warning),
    )
    .await;

    assert_eq!(
        journal(&journal_of),
        ["remove /r/a/target", "remove /r/k/target"]
    );
    assert_eq!(report.short, Some(Bytes::new(800)));
    assert!(report.events.iter().any(|event| matches!(
        event,
        SpaceEvent::NeedUnmet { short, .. } if *short == Bytes::new(800)
    )));
    assert_eq!(report.removals[0].freed(), Some(Bytes::new(100)));
}

#[tokio::test]
async fn a_critical_pressure_takes_the_claimed_last_holding_the_claim() {
    let (ports, journal_of) = marked_disk(false);
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(&ports, 1000, Pressure::Critical),
    )
    .await;

    assert_eq!(
        removed(&report),
        ["/r/a/target", "/r/k/target", "/r/c/target"],
        "the stale, then the claimed"
    );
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
}

#[tokio::test]
async fn a_place_a_keep_once_named_is_ordered_by_its_age_alone() {
    // An earlier version let a place be kept; nothing reads such a keep now,
    // and a claim is the only hold: the place is recent or stale by its age.
    let (ports, journal_of) = ports(
        vec![
            found("/r/k/target", Kind::CargoTarget, hours_ago(1)),
            found("/r/a/target", Kind::CargoTarget, long_ago()),
        ],
        Setup::default(),
    );
    let survey = ports.survey(&settings(Vec::new()), false).await.unwrap();
    let bands: BTreeMap<String, Band> = survey
        .assessment
        .candidates()
        .iter()
        .map(|candidate| (candidate.location().to_string(), candidate.band()))
        .collect();
    assert_eq!(bands["/r/k/target"], Band::Recent);
    assert_eq!(bands["/r/a/target"], Band::Stale);
    assert_eq!(
        Band::ALL,
        [Band::Stale, Band::Idle, Band::Recent, Band::Claimed]
    );

    reclaim(
        &ports,
        &settings(Vec::new()),
        need(&ports, 1000, Pressure::Critical),
    )
    .await;
    assert_eq!(
        journal(&journal_of),
        ["remove /r/a/target", "remove /r/k/target"],
        "the oldest first"
    );
}

#[tokio::test]
async fn a_claim_that_cannot_be_held_is_skipped() {
    let (ports, journal_of) = marked_disk(true);
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(&ports, 1000, Pressure::Critical),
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
async fn the_reclaim_stops_as_soon_as_the_disk_says_enough_is_free() {
    let (ports, journal_of) = three_targets();
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(&ports, 150, Pressure::Warning),
    )
    .await;

    assert_eq!(
        journal(&journal_of),
        ["remove /r/a/target", "remove /r/b/target"],
        "after `b` the disk has 200 free, and `c` is not touched"
    );
    assert_eq!(report.short, None);
    assert_eq!(report.freed, Some(Bytes::new(200)));
    assert!(
        !report
            .events
            .iter()
            .any(|event| matches!(event, SpaceEvent::NeedUnmet { .. }))
    );
}

#[tokio::test]
async fn git_is_asked_only_of_the_places_about_to_be_removed() {
    let (ports, _journal) = three_targets();
    reclaim(
        &ports,
        &settings(Vec::new()),
        need(&ports, 100, Pressure::Warning),
    )
    .await;

    assert_eq!(ports.git.asked(), ["/r/a/target"]);
}

#[tokio::test]
async fn a_resource_git_tracks_files_in_is_skipped_right_before_its_removal() {
    let (ports, journal_of) = marked_disk(false);
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(&ports, 1_000_000, Pressure::Critical),
    )
    .await;

    assert!(!journal(&journal_of).contains(&"remove /r/v/node_modules".to_owned()));
    assert!(report.skipped.iter().any(|(place, why)| {
        place == &at("/r/v/node_modules")
            && *why == Skip::NotRegenerable(Irreplaceable::Tracked { files: 3 })
    }));
}

#[tokio::test]
async fn a_resource_whose_tracked_files_cannot_be_read_is_skipped() {
    let mut tracked = Tracked::new();
    tracked.insert(at("/r/u/target"), Read::Failed);
    let (ports, journal_of) = ports(
        vec![found("/r/u/target", Kind::CargoTarget, long_ago())],
        Setup {
            tracked,
            ..Setup::default()
        },
    );
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(&ports, 1_000_000, Pressure::Critical),
    )
    .await;

    assert!(journal(&journal_of).is_empty());
    assert_eq!(
        report.skipped,
        [(
            at("/r/u/target"),
            Skip::NotRegenerable(Irreplaceable::TrackedUnread)
        )]
    );
}

#[tokio::test]
async fn build_output_holding_a_work_tree_is_never_taken_but_a_cache_is() {
    let mut inner = found("/r/p/.venv", Kind::PythonVenv, long_ago());
    inner.holds_work_tree = true;
    let mut cache = found("/r/.cargo/git", Kind::Cache, long_ago());
    cache.holds_work_tree = true;
    let (ports, journal_of) = ports(vec![inner, cache], Setup::default());
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(&ports, 1_000_000, Pressure::Critical),
    )
    .await;

    assert_eq!(journal(&journal_of), ["remove /r/.cargo/git"]);
    assert_eq!(report.guarded.len(), 1);
    assert_eq!(report.guarded[0].why(), Irreplaceable::HoldsWorkTree);
}

#[tokio::test]
async fn a_work_tree_deeper_in_dependencies_is_seen_right_before_the_removal() {
    let mut work_trees = BTreeMap::new();
    work_trees.insert(at("/r/p/node_modules"), Read::Got(true));
    work_trees.insert(at("/r/q/node_modules"), Read::Failed);
    let (ports, journal_of) = ports(
        vec![
            found("/r/p/node_modules", Kind::NodeModules, long_ago()),
            found("/r/q/node_modules", Kind::NodeModules, long_ago()),
        ],
        Setup {
            work_trees,
            ..Setup::default()
        },
    );
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(&ports, 1_000_000, Pressure::Critical),
    )
    .await;

    assert!(journal(&journal_of).is_empty());
    assert_eq!(
        report.skipped,
        [
            (
                at("/r/p/node_modules"),
                Skip::NotRegenerable(Irreplaceable::HoldsWorkTree)
            ),
            (
                at("/r/q/node_modules"),
                Skip::NotRegenerable(Irreplaceable::WorkTreeUnread)
            ),
        ]
    );
    assert!(
        ports.git.asked().is_empty(),
        "git is not asked after a work tree"
    );
}

#[tokio::test]
async fn the_next_reclaim_uses_what_the_walk_found_without_walking() {
    let (ports, journal_of) = three_targets();
    let settings = settings(Vec::new());

    let first = reclaim(&ports, &settings, need(&ports, 100, Pressure::Warning)).await;
    let second = reclaim(&ports, &settings, need(&ports, 200, Pressure::Warning)).await;

    assert!(first.walked);
    assert!(!second.walked);
    assert_eq!(walks(&ports), 1);
    assert_eq!(
        journal(&journal_of),
        ["remove /r/a/target", "remove /r/b/target"]
    );
    let kept: Vec<String> = ports
        .cache
        .kept()
        .unwrap()
        .found
        .iter()
        .map(|found| found.location.to_string())
        .collect();
    assert_eq!(kept, ["/r/c/target"], "what was removed is no longer kept");
}

#[tokio::test]
async fn a_kept_place_that_is_gone_is_dropped_and_the_scope_is_walked_again_when_more_is_wanted() {
    let (ports, journal_of) = three_targets();
    let settings = settings(Vec::new());
    reclaim(&ports, &settings, need(&ports, 100, Pressure::Warning)).await;
    // `b` is removed by another hand.
    ports.walker.gone.lock().unwrap().insert(at("/r/b/target"));

    let report = reclaim(&ports, &settings, need(&ports, 1000, Pressure::Warning)).await;

    assert_eq!(
        journal(&journal_of),
        ["remove /r/a/target", "remove /r/c/target"]
    );
    assert!(
        report.walked,
        "what was kept was used up, and more was wanted"
    );
    assert_eq!(walks(&ports), 2);
    assert_eq!(report.short, Some(Bytes::new(800)));
}

#[tokio::test]
async fn a_kept_walk_that_is_old_or_of_another_scope_is_not_used() {
    let (ports, _journal) = three_targets();
    let settings = settings(Vec::new());
    ports.survey(&settings, false).await.unwrap();
    let made_here = ports.cache.kept().unwrap();
    // What was kept names a place no walk finds now: if it were used, that
    // place would be the one removed.
    let elsewhere = vec![found("/r/old/target", Kind::CargoTarget, long_ago())];
    *ports.cache.kept.lock().unwrap() = Some(Discovery {
        made: hours_ago(7),
        scope: made_here.scope.clone(),
        found: elsewhere.clone(),
    });

    let report = reclaim(&ports, &settings, need(&ports, 100, Pressure::Warning)).await;
    assert!(report.walked, "seven hours old");
    assert_eq!(removed(&report), ["/r/a/target"]);

    *ports.cache.kept.lock().unwrap() = Some(Discovery {
        made: now(),
        scope: "/elsewhere".to_owned(),
        found: elsewhere,
    });
    let report = reclaim(&ports, &settings, need(&ports, 200, Pressure::Warning)).await;
    assert!(report.walked, "another scope");
    assert_eq!(removed(&report), ["/r/b/target"]);
    assert_eq!(walks(&ports), 3);
}

#[tokio::test]
async fn a_survey_measures_only_when_asked_and_copies_beyond_a_count_go_stale() {
    let (ports, journal_of) = ports(
        vec![
            found("/r/x/node_modules", Kind::NodeModules, hours_ago(1)),
            found("/r/y/node_modules", Kind::NodeModules, hours_ago(2)),
            found("/r/z/node_modules", Kind::NodeModules, hours_ago(3)),
        ],
        Setup::default(),
    );
    let deps = Resource::new(
        ResourceName::new("deps").unwrap(),
        Kind::NodeModules,
        vec![Pattern::parse("glob:/r/*/node_modules").unwrap()],
        NonZeroU16::new(1).unwrap(),
    );
    let settings = settings(vec![deps]);

    let survey = ports.survey(&settings, false).await.unwrap();
    assert!(survey.sizes.is_empty());
    assert_eq!(ports.walker.measured.load(Ordering::SeqCst), 0);
    let bands: BTreeMap<String, Band> = survey
        .assessment
        .candidates()
        .iter()
        .map(|candidate| (candidate.location().to_string(), candidate.band()))
        .collect();
    assert_eq!(bands["/r/x/node_modules"], Band::Recent);
    assert_eq!(bands["/r/y/node_modules"], Band::Stale);
    assert_eq!(bands["/r/z/node_modules"], Band::Stale);

    let sized = ports.survey(&settings, true).await.unwrap();
    assert_eq!(sized.sizes.len(), 3);
    assert_eq!(
        sized.sizes[&at("/r/x/node_modules")],
        Read::Got(Bytes::new(100))
    );

    reclaim(&ports, &settings, need(&ports, 1000, Pressure::Warning)).await;
    assert_eq!(
        journal(&journal_of),
        ["remove /r/z/node_modules", "remove /r/y/node_modules"],
        "the oldest first, and the recent one is not reached"
    );
    assert_eq!(
        walks(&ports),
        3,
        "the survey's walk is used first; more is wanted, so the scope is walked once more"
    );
}

#[tokio::test]
async fn the_disk_is_read_again_after_each_removal() {
    let (ports, _journal) = three_targets();
    let report = reclaim(
        &ports,
        &settings(Vec::new()),
        need(&ports, 1000, Pressure::Warning),
    )
    .await;

    assert_eq!(removed(&report).len(), 3);
    // Once before, once after each of three removals, once at the end.
    assert_eq!(ports.disk.reads.load(Ordering::SeqCst), 5);
    assert_eq!(report.short, Some(Bytes::new(700)));
}
