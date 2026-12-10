//! `schedule_round`: the part of a round of the health check that finds the
//! schedules that are due and makes their orders.
//!
//! ```text
//!   settings.health().schedules()    no schedule ──> nothing is read, nothing is written
//!   1. Store::read    schedules (first seen) + the reaction record of each schedule (last started)
//!   2. Store::write   put_schedule(name, now) for each schedule no daemon has seen  (only when there is one)
//!   3. per schedule   Schedule::due(record, now)
//!                       Now { since } ──> Schedule::order(since)
//!                       At(_)         ──> nothing
//!   the orders that came of it are the candidates RoundOrders::of ranks below every alert's;
//!   one that is not handed on is a candidate again at the next round
//! ```
//!
//! # Invariants
//!
//! - The settings are the list of schedules: a row of a schedule that is no
//!   longer written is not read, and a schedule whose name is written again
//!   later finds its old record, as a reaction does.
//! - The round writes one thing and writes it once: when a daemon first found
//!   a schedule (`put_schedule` keeps the first time written). It reads the
//!   record of a schedule's reactions and never writes it: the time a schedule
//!   was last started is written by the reaction loop, so no row has two
//!   writers.
//! - A schedule is not offered in the round that first saw it: a schedule that
//!   was never seen starts its interval then, not when the daemon was
//!   installed. If the row cannot be written, the round offers nothing and says
//!   so in a warning: a time that was not kept would start the interval again
//!   at every round.
//! - What is due is [`Schedule::due`]'s decision; this function takes its
//!   answer, and every schedule that is due is a candidate at every round
//!   until it is started. A schedule that is no longer due is forgotten by the
//!   round's memory of what was said ([`ScheduleRounds::keep_due`]).
//! - Time comes from the clock once for the round, so the due moment and the
//!   first sighting use the same `now`.
//!
//! # Errors
//!
//! [`HealthError::Store`]: the read or the write failed, so nothing is offered
//! this round. The daemon logs it and the next round reads again.

use super::context::App;
use super::error::HealthError;
use super::ports::{Clock, Store};
use crate::domain::health::{Due, ScheduleName, ScheduleRecord, ScheduleRounds, ScheduledOrder};

impl<S: Store, C: Clock, I, P, R, G, W, H, L, K, T> App<S, C, I, P, R, G, W, H, L, K, T> {
    /// Finds the schedules that are due, and returns their orders in the order
    /// the settings list them. `rounds` forgets what it said of a schedule that
    /// is no longer due.
    ///
    /// # Errors
    ///
    /// [`HealthError`] when the store fails.
    pub(super) async fn schedule_round(
        &self,
        rounds: &mut ScheduleRounds,
    ) -> Result<Vec<ScheduledOrder>, HealthError> {
        let schedules = self.settings.health().schedules();
        if schedules.is_empty() {
            return Ok(Vec::new());
        }
        let now = self.ports.clock.now();
        let keys: Vec<_> = schedules.iter().map(|schedule| schedule.key()).collect();
        let (seen, runs) = self
            .ports
            .store
            .read(move |tx| {
                let mut runs = Vec::with_capacity(keys.len());
                for key in &keys {
                    runs.push(tx.reaction_run(key)?);
                }
                Ok((tx.schedules()?, runs))
            })
            .await?;
        let first_seen = |name: &ScheduleName| {
            seen.iter()
                .find(|(known, _)| known == name)
                .map(|(_, at)| *at)
        };
        let unseen: Vec<ScheduleName> = schedules
            .iter()
            .map(|schedule| schedule.name())
            .filter(|name| first_seen(name).is_none())
            .cloned()
            .collect();
        if !unseen.is_empty() {
            self.ports
                .store
                .write(move |tx| {
                    for name in &unseen {
                        tx.put_schedule(name, now)?;
                    }
                    Ok(())
                })
                .await?;
        }
        let mut dues = Vec::new();
        let mut orders = Vec::new();
        for (schedule, run) in schedules.iter().zip(&runs) {
            let record = ScheduleRecord {
                first_seen_at: first_seen(schedule.name()).unwrap_or(now),
                last_started_at: run.and_then(|record| record.last_attempt_at),
            };
            let schedule_due = schedule.due(&record, now);
            if let Due::Now { since } = schedule_due {
                orders.push(schedule.order(since));
            }
            dues.push((schedule.name(), schedule_due));
        }
        rounds.keep_due(&dues);
        Ok(orders)
    }
}
