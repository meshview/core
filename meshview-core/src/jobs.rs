// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The daily job the writer runs: pruning old data.
//!
//! Done at a local time of day, as Meshview does it. What each run did is a row
//! in `job_run`, where any process reading the database can find it.
//!
//! It shares the writer's single connection with the ingester, so they never
//! write at the same time: while a cleanup deletes, the messages arriving wait
//! in the ingester's queue.

use crate::config::Config;
use crate::db::Pool;
use crate::db::write::{self, Arg};
use anyhow::{Context, Result, bail};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::watch;
use tracing::{error, info, warn};

/// The jobs, by the name their runs are recorded under.
pub const CLEANUP: &str = "cleanup";

/// How many runs of each job are kept: a quarter of a year of daily ones.
const HISTORY: i64 = 90;

const MICROS_PER_DAY: i64 = 86_400 * 1_000_000;

/// The packets the cleanup takes: first heard before the cutoff, and not the
/// advert a node's name and position were last taken from, which is kept as
/// long as the node is, as what those are shown on the word of.
macro_rules! old_packets {
    () => {
        "SELECT packet.id FROM packet WHERE packet.first_seen_us < ? \
         AND NOT EXISTS (SELECT 1 FROM node WHERE node.advert_packet_id = packet.id)"
    };
}

/// A time of day, in the local time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeOfDay {
    pub hour: i8,
    pub minute: i8,
}

impl TimeOfDay {
    fn new(section: &str, hour: u8, minute: u8) -> Result<Self> {
        if hour > 23 || minute > 59 {
            bail!("[{section}] hour and minute have to be a time of day: {hour}:{minute:02}");
        }
        Ok(Self {
            hour: hour as i8,
            minute: minute as i8,
        })
    }

    /// The next time this time of day comes round, after `now`.
    ///
    /// In `now`'s time zone, with its daylight saving time: on the day a clock
    /// skips the hour, a time inside the gap is taken as the one after it, and on
    /// the day it repeats one, as the first of the two.
    pub fn next_after(&self, now: &Zoned) -> Result<Zoned> {
        let at = |date: Date| -> Result<Zoned> {
            Ok(date
                .at(self.hour, self.minute, 0, 0)
                .to_zoned(now.time_zone().clone())?)
        };
        let today = at(now.date())?;
        if today > *now {
            Ok(today)
        } else {
            at(now.date().tomorrow()?)
        }
    }
}

/// What the jobs are told to do.
#[derive(Debug, Clone)]
pub struct Settings {
    /// When cleanup is on, how many days of data to keep, and at what time.
    pub cleanup: Option<Cleanup>,
}

#[derive(Debug, Clone)]
pub struct Cleanup {
    pub days_to_keep: u32,
    pub at: TimeOfDay,
    pub vacuum: bool,
}

impl Settings {
    pub fn from_config(config: &Config) -> Result<Self> {
        let cleanup = &config.cleanup;
        let at = TimeOfDay::new("cleanup", cleanup.hour, cleanup.minute)?;
        Ok(Self {
            cleanup: cleanup.enabled.then_some(Cleanup {
                days_to_keep: cleanup.days_to_keep,
                at,
                vacuum: cleanup.vacuum,
            }),
        })
    }
}

/// Runs the jobs at their times until told to stop.
///
/// A job interrupted by the stop is abandoned where it was, which rolls its
/// transaction back: its run stays recorded as running, and the next start marks
/// it interrupted.
pub async fn run(settings: Settings, pool: impl Into<Pool>, mut stopping: watch::Receiver<bool>) {
    let pool: Pool = pool.into();
    if let Err(e) = mark_interrupted(&pool).await {
        error!("could not tidy up the job runs of a previous start: {e:#}");
    }

    let Some(cleanup) = &settings.cleanup else {
        info!("Daily cleanup is disabled by configuration.");
        return;
    };

    // As in the container image, where there is neither TZ nor /etc/localtime:
    // the jobs then keep UTC, which is seldom what their hours meant.
    if TimeZone::system().is_unknown() {
        warn!(
            "The system's time zone is unknown, so the daily jobs run in UTC; \
             set TZ (e.g. TZ=Europe/Madrid) to run them in local time"
        );
    }
    info!(
        "Daily cleanup enabled: keeping {} days of data at {:02}:{:02}",
        cleanup.days_to_keep, cleanup.at.hour, cleanup.at.minute
    );

    let cleanups = async {
        loop {
            wait_until(CLEANUP, cleanup.at).await;
            match self::cleanup(&pool, cleanup.days_to_keep, cleanup.vacuum).await {
                Ok(details) => info!("Cleanup completed successfully: {details}"),
                Err(e) => error!("Error during cleanup: {e:#}"),
            }
        }
    };

    tokio::select! {
        () = cleanups => {}
        _ = stopping.wait_for(|stop| *stop) => {}
    }
}

/// Sleeps until the next time `at` comes round, in the local time zone.
async fn wait_until(job: &str, at: TimeOfDay) {
    let now = Zoned::now();
    let next = match at.next_after(&now) {
        Ok(next) => next,
        Err(e) => {
            // Only a date beyond what jiff represents could do this.
            error!("could not schedule the {job}: {e}");
            return std::future::pending().await;
        }
    };
    info!("Next {job} scheduled at {next}");

    let delay = now
        .duration_until(&next)
        .try_into()
        .unwrap_or(Duration::ZERO);
    tokio::time::sleep(delay).await;
}

/// Deletes what is older than `days_to_keep`: the packets first heard before
/// the cutoff, with their sightings and their messages, the links of the
/// hours before it, and the observers' statistics. All in one transaction,
/// then optionally a VACUUM.
///
/// What is not deleted, whatever its age: the nodes, whose last advert's
/// timestamp is what refuses an old advert played again; the advert each node
/// was last taken from; the observers; and the channels.
pub async fn cleanup(pool: impl Into<Pool>, days_to_keep: u32, vacuum: bool) -> Result<Value> {
    let pool = &pool.into();
    let started = now_us();
    let cutoff_us = started - i64::from(days_to_keep) * MICROS_PER_DAY;
    let mut details = json!({
        "cutoff_us": cutoff_us,
        "cutoff_at": format_us(cutoff_us),
        "days_to_keep": days_to_keep,
        "vacuum_requested": vacuum,
        "vacuum_completed": false,
        "rows_deleted": {
            "text_message": null,
            "packet_seen": null,
            "packet": null,
            "link_hour": null,
            "observer_stats": null,
        },
    });
    let run = start(pool, CLEANUP, started, &details).await?;
    info!(
        "Running cleanup for records older than {}...",
        format_us(cutoff_us)
    );

    // Children before their parents, as the foreign keys want.
    const TEXT_MESSAGES: &str = concat!(
        "DELETE FROM text_message WHERE packet_id IN (",
        old_packets!(),
        ")"
    );
    const SIGHTINGS: &str = concat!(
        "DELETE FROM packet_seen WHERE packet_id IN (",
        old_packets!(),
        ")"
    );
    const PACKETS: &str = concat!("DELETE FROM packet WHERE id IN (", old_packets!(), ")");

    let result = async {
        let mut tx = write::begin(pool).await?;
        for (table, sql) in [
            ("text_message", TEXT_MESSAGES),
            ("packet_seen", SIGHTINGS),
            ("packet", PACKETS),
            ("link_hour", "DELETE FROM link_hour WHERE hour_us < ?"),
            (
                "observer_stats",
                "DELETE FROM observer_stats WHERE time_us < ?",
            ),
        ] {
            let deleted = tx
                .execute(sql, &[Arg::Int(cutoff_us)])
                .await
                .with_context(|| format!("deleting from {table}"))?;
            details["rows_deleted"][table] = json!(deleted);
            info!("Deleted {deleted} rows from {table}");
        }
        tx.commit().await?;

        // SQLite chooses among indexes better with statistics on them, and
        // nothing else gathers them: optimize does, and only where they are
        // missing or out of date, within a bounded effort. PostgreSQL's
        // autovacuum already does it there.
        if matches!(pool, Pool::Sqlite(_)) {
            write::run(pool, "PRAGMA optimize")
                .await
                .context("PRAGMA optimize")?;
        }

        if vacuum {
            info!("Running VACUUM...");
            write::run(pool, "VACUUM").await.context("VACUUM")?;
            details["vacuum_completed"] = json!(true);
            info!("VACUUM completed.");
        }
        anyhow::Ok(())
    }
    .await;

    finish(pool, run, &details, result.as_ref().err()).await?;
    result.map(|()| details)
}

/// Records that a run of `job` started, and answers its id.
async fn start(pool: &Pool, job: &str, started_us: i64, details: &Value) -> Result<i64> {
    let details = details.to_string();
    let ids = write::integers(
        pool,
        "INSERT INTO job_run (job, status, started_us, details) VALUES (?, 'running', ?, ?) \
         RETURNING id",
        &[Arg::Text(job), Arg::Int(started_us), Arg::Text(&details)],
    )
    .await
    .context("recording the job's start")?;
    ids.first()
        .copied()
        .context("recording the job's start: no id came back")
}

/// Records how a run ended, and forgets the oldest runs of its job.
async fn finish(
    pool: &Pool,
    run: i64,
    details: &Value,
    failure: Option<&anyhow::Error>,
) -> Result<()> {
    let details = details.to_string();
    let error = failure.map(|e| format!("{e:#}"));
    let mut tx = write::begin(pool).await?;
    tx.execute(
        "UPDATE job_run SET status = ?, finished_us = ?, details = ?, error = ? WHERE id = ?",
        &[
            Arg::Text(if failure.is_some() { "error" } else { "ok" }),
            Arg::Int(now_us()),
            Arg::Text(&details),
            match &error {
                Some(error) => Arg::Text(error),
                None => Arg::OptText(None),
            },
            Arg::Int(run),
        ],
    )
    .await
    .context("recording the job's end")?;

    tx.execute(
        "DELETE FROM job_run WHERE job = (SELECT job FROM job_run WHERE id = ?) \
         AND id NOT IN (SELECT id FROM job_run WHERE job = (SELECT job FROM job_run WHERE id = ?) \
                        ORDER BY started_us DESC LIMIT ?)",
        &[Arg::Int(run), Arg::Int(run), Arg::Int(HISTORY)],
    )
    .await
    .context("forgetting old job runs")?;
    tx.commit().await
}

/// Runs left as running by a process that was stopped or died in the middle of
/// them. Only the writer runs jobs, and there is one, so any such run is over.
async fn mark_interrupted(pool: &Pool) -> Result<()> {
    write::execute(
        pool,
        "UPDATE job_run SET status = 'interrupted', finished_us = ? WHERE status = 'running'",
        &[Arg::Int(now_us())],
    )
    .await?;
    Ok(())
}

fn format_us(us: i64) -> String {
    Timestamp::from_microsecond(us)
        .map(|t| t.to_string())
        .unwrap_or_else(|_| us.to_string())
}

fn now_us() -> i64 {
    Timestamp::now().as_microsecond()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn madrid(text: &str) -> Zoned {
        format!("{text}[Europe/Madrid]").parse().unwrap()
    }

    #[test]
    fn the_next_run_is_today_until_its_time_has_passed() {
        let at = TimeOfDay { hour: 2, minute: 0 };

        let before = madrid("2026-11-11T01:30:00");
        assert_eq!(
            at.next_after(&before).unwrap(),
            madrid("2026-11-11T02:00:00")
        );

        let after = madrid("2026-11-11T02:00:00");
        assert_eq!(
            at.next_after(&after).unwrap(),
            madrid("2026-11-12T02:00:00")
        );
    }

    #[test]
    fn daylight_saving_time_moves_with_the_clock() {
        // Spain skips from 02:00 to 03:00 on the last Sunday of March: a job at
        // 02:30 runs at 03:30 that day, and at 02:30 again the next.
        let at = TimeOfDay {
            hour: 2,
            minute: 30,
        };
        let night_before = madrid("2026-03-29T00:00:00");
        let next = at.next_after(&night_before).unwrap();
        assert_eq!(next.date(), night_before.date());
        assert_eq!(next.hour(), 3);

        let after = at.next_after(&next).unwrap();
        assert_eq!(after, madrid("2026-03-30T02:30:00"));
    }

    #[test]
    fn times_of_day_are_checked() {
        assert!(TimeOfDay::new("cleanup", 24, 0).is_err());
        assert!(TimeOfDay::new("cleanup", 23, 60).is_err());
        assert!(TimeOfDay::new("cleanup", 23, 59).is_ok());
    }
}
