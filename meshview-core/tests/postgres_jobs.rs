// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The daily cleanup on PostgreSQL does what it does on SQLite, to the same
//! rows. Needs a server: see `common::postgres`.

#![cfg(feature = "postgres")]

mod common;

use common::cleanup::{fill, left};
use common::postgres::database;
use meshview_core::config::DatabaseUrl;
use meshview_core::db::{self, Pool, Reader};
use meshview_core::jobs;
use tempfile::TempDir;

async fn run_cleanup(pool: &Pool) -> (serde_json::Value, Vec<i64>) {
    fill(pool).await;
    let mut details = jobs::cleanup(pool, 14, true).await.unwrap();
    // The cutoff is whenever each ran.
    let object = details.as_object_mut().unwrap();
    object.remove("cutoff_us");
    object.remove("cutoff_at");
    (details, left(pool).await)
}

#[tokio::test]
async fn the_cleanup_does_the_same_on_either_database() {
    let Some(postgres) = database(None).await else {
        return;
    };
    let dir = TempDir::new().unwrap();
    let sqlite = db::open_for_writing(&DatabaseUrl::Sqlite(dir.path().join("core.db")))
        .await
        .unwrap();
    let pg = db::open_for_writing(&DatabaseUrl::Postgres(postgres.url.clone()))
        .await
        .unwrap();

    let on_sqlite = run_cleanup(&sqlite).await;
    let on_postgres = run_cleanup(&pg).await;

    assert_eq!(on_sqlite, on_postgres);
    assert_eq!(on_postgres.1, [2, 3, 2, 1, 1, 2, 1]);

    // The runs are recorded where the health check reads them.
    let run = Reader::new(pg.clone())
        .latest_job_run(jobs::CLEANUP)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.status, "ok");
    assert!(run.finished_us.is_some());

    db::close_writer(pg).await;
    db::close_writer(sqlite).await;
    postgres.drop().await;
}
