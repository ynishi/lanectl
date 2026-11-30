//! `history` and `log`: read the record back.
//!
//! ```text
//!   history ─ back ──(Clock)──> since
//!           ─ the workspace asked for, if any ──(WorkspaceInspector::resolve_dir)──> a key
//!           ─ one read:  live_jobs ─ JobFilter::admits ──────────┐ every one, whatever the limit
//!                        jobs_since(since, filter, limit) ───────┤ the newest `limit` that ended
//!                                                                ▼
//!           ─ by the time queued ─ JobCourse::of(job, now) for each ──> HistoryReport
//!
//!   log     ─ back ──(Clock)──> since
//!           ─ one read:  job_events_since / watch_events_since (the newest `limit` of each)
//!           ─ Log::merge ──> the newest `limit` of both, oldest first ──> LogReport
//! ```
//!
//! # Invariants
//!
//! - Nothing is written. The jobs that have not ended are read as `status` and
//!   `wait` read them (`reading_reaped`, then [`Reaped::settle`](crate::domain::queue::Reaped::settle)),
//!   so a job whose owner is gone is shown as the next command would find it,
//!   ended, though the record still says it waits or runs. Such a job counts
//!   as one that ended now: the window and the filter apply to it.
//! - A job that has not ended is always shown, and is not counted against the
//!   limit; the limit counts the jobs the store holds as ended.
//! - The length of time to look back is turned into a time here, by the app's
//!   own [`Clock`], and only here: the command passes the length.
//! - The jobs and the events come from one read, so they are of one moment.
//! - How the record is ordered and cut is [`Log::merge`]'s and, for jobs, the
//!   store's order of [`jobs_since`](super::ports::StoreTx::jobs_since); this
//!   module only puts the live jobs in line with the ones that ended.
//! - How long a job waited and ran, and how it stands, is
//!   [`JobCourse::of`]'s, not worked out again for the report.

use std::path::{Path, PathBuf};

use super::context::App;
use super::error::{HistoryError, LogError};
use super::ports::{Clock, ProcessTable, Store, WorkspaceInspector};
use crate::domain::history::{JobFilter, Log, LogFilter, LogLine, RecordLimit};
use crate::domain::ids::{OwnerQuery, WorkspaceKey};
use crate::domain::job::{Job, JobCourse};
use crate::domain::time::{Span, Timestamp};

/// What `history` is asked for.
#[derive(Debug, Clone)]
pub struct HistoryRequest {
    /// How far back to look, from now.
    pub back: Span,
    /// How many jobs that ended to show, the newest first.
    pub limit: RecordLimit,
    /// Only the jobs asked for under this name.
    pub owner: Option<OwnerQuery>,
    /// Only the jobs of this workspace. An absolute path; it is spelled as the
    /// keys of workspaces are.
    pub workspace: Option<PathBuf>,
}

/// One job of the history, with what it has done so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRow {
    /// The job.
    pub job: Job,
    /// Its wait, run and outcome as of the time of the report.
    pub course: JobCourse,
}

/// What `history` reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryReport {
    /// The jobs, the one queued first first.
    pub rows: Vec<HistoryRow>,
    /// How many jobs there are in `rows`.
    pub count: usize,
    /// When the one queued first was queued; `None` when there are no rows.
    pub oldest: Option<Timestamp>,
}

/// What `log` is asked for.
#[derive(Debug, Clone)]
pub struct LogRequest {
    /// How far back to look, from now.
    pub back: Span,
    /// How many events to show, the newest first.
    pub limit: RecordLimit,
    /// Which events.
    pub filter: LogFilter,
}

/// What `log` reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogReport {
    /// The events of jobs and of the daemon, oldest first.
    pub lines: Vec<LogLine>,
}

impl<S: Store, C: Clock, I, P: ProcessTable, R, G, W: WorkspaceInspector, H, L, K, T>
    App<S, C, I, P, R, G, W, H, L, K, T>
{
    /// The jobs that have not ended, and the newest `limit` that ended within
    /// `back` of now, each with how long it waited and ran. Writes nothing.
    ///
    /// # Errors
    ///
    /// [`HistoryError`] when the workspace asked for cannot be read or the
    /// store fails.
    pub async fn history(&self, request: HistoryRequest) -> Result<HistoryReport, HistoryError> {
        let workspace = match request.workspace.as_deref() {
            Some(path) => Some(self.workspace_key(path).await?),
            None => None,
        };
        let filter = JobFilter {
            owner: request.owner,
            workspace,
        };
        let (back, limit) = (request.back, request.limit);
        let for_read = filter.clone();
        let (live, ended, now) = self
            .reading_reaped(move |tx, now, reaped| {
                let live = reaped.settle(tx.live_jobs()?);
                let ended = tx.jobs_since(now.saturating_sub(back), &for_read, limit)?;
                Ok((live, ended, now))
            })
            .await?;
        let since = now.saturating_sub(back);
        // A job that the reaping ended counts as one that ended now: it is in
        // the window, and the filter applies to it as to the others.
        let mut jobs: Vec<Job> = live
            .into_iter()
            .filter(|job| filter.admits(job) && job.ended_at().is_none_or(|at| at >= since))
            .collect();
        jobs.extend(ended);
        jobs.sort_by_key(|job| (job.queued_at(), job.id()));
        let rows: Vec<HistoryRow> = jobs
            .into_iter()
            .map(|job| HistoryRow {
                course: JobCourse::of(&job, now),
                job,
            })
            .collect();
        Ok(HistoryReport {
            count: rows.len(),
            oldest: rows.first().map(|row| row.job.queued_at()),
            rows,
        })
    }

    /// The newest `limit` events, of jobs and of the daemon together, within
    /// `back` of now, oldest first. Writes nothing.
    ///
    /// # Errors
    ///
    /// [`LogError`] when the store fails.
    pub async fn log(&self, request: LogRequest) -> Result<LogReport, LogError> {
        let since = self.ports.clock.now().saturating_sub(request.back);
        let LogRequest { limit, filter, .. } = request;
        let (job_events, watch_events) = self
            .ports
            .store
            .read(move |tx| {
                Ok((
                    tx.job_events_since(since, &filter, limit)?,
                    tx.watch_events_since(since, &filter, limit)?,
                ))
            })
            .await?;
        Ok(LogReport {
            lines: Log::merge(job_events, watch_events, limit),
        })
    }

    /// The key a workspace is known by.
    async fn workspace_key(&self, path: &Path) -> Result<WorkspaceKey, HistoryError> {
        let spelled = self.ports.workspaces.resolve_dir(path).await?;
        let text = spelled.to_str().ok_or(HistoryError::NotUtf8)?;
        Ok(WorkspaceKey::new(text)?)
    }
}
