// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The read queries, in SQLite's dialect.

use crate::db::JobRun;
use anyhow::{Context, Result};
use sqlx::SqlitePool;

pub async fn last_import_us(pool: &SqlitePool) -> Result<Option<i64>> {
    sqlx::query_scalar("SELECT max(first_seen_us) FROM packet")
        .fetch_one(pool)
        .await
        .context("finding the latest packet")
}

pub async fn latest_job_run(pool: &SqlitePool, job: &str) -> Result<Option<JobRun>> {
    sqlx::query_as(
        "SELECT job, status, started_us, finished_us, details, error FROM job_run \
         WHERE job = ? ORDER BY started_us DESC, id DESC LIMIT 1",
    )
    .bind(job)
    .fetch_optional(pool)
    .await
    .context("reading the latest job run")
}
