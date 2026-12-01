// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The daily cleanup, and backing up.

mod common;

use common::cleanup::{fill, left, now_us};
use meshview_core::db::{Pool, sqlite};
use meshview_core::jobs::{self, Settings};
use sqlx::{Row, SqlitePool};
use std::path::Path;
use tempfile::TempDir;
use tokio::sync::watch;

async fn database(dir: &TempDir) -> SqlitePool {
    sqlite::open_for_writing(&dir.path().join("core.db"))
        .await
        .unwrap()
}

async fn count(pool: &SqlitePool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

#[tokio::test]
async fn cleanup_deletes_what_is_older_than_the_days_kept() {
    let dir = TempDir::new().unwrap();
    let pool = database(&dir).await;
    fill(&Pool::from(&pool)).await;

    let details = jobs::cleanup(&pool, 14, true).await.unwrap();

    assert_eq!(details["rows_deleted"]["text_message"], 1);
    // Both of packet 1, heard again lately but first heard long ago, and 4's.
    assert_eq!(details["rows_deleted"]["packet_seen"], 3);
    assert_eq!(details["rows_deleted"]["packet"], 2);
    assert_eq!(details["rows_deleted"]["observer_stats"], 1);
    assert_eq!(details["rows_deleted"]["link_hour"], 1);
    assert_eq!(details["vacuum_completed"], true);
    // 2, recent, and 3, the advert the node was taken from, which stays as
    // long as the node does; and the nodes, all of them.
    assert_eq!(left(&Pool::from(&pool)).await, [2, 3, 2, 1, 1, 2, 1]);
    // The search index goes with the messages.
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM text_message_fts WHERE text_message_fts MATCH 'hola'"
        )
        .await,
        1
    );

    let run = sqlx::query("SELECT job, status, finished_us, details FROM job_run")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(run.get::<String, _>("job"), jobs::CLEANUP);
    assert_eq!(run.get::<String, _>("status"), "ok");
    assert!(run.get::<Option<i64>, _>("finished_us").is_some());
    let recorded: serde_json::Value =
        serde_json::from_str(&run.get::<String, _>("details")).unwrap();
    assert_eq!(recorded, details);
}

#[tokio::test]
async fn only_the_latest_runs_are_kept() {
    let dir = TempDir::new().unwrap();
    let pool = database(&dir).await;

    for _ in 0..95 {
        jobs::cleanup(&pool, 14, false).await.unwrap();
    }

    assert_eq!(count(&pool, "SELECT count(*) FROM job_run").await, 90);
}

#[tokio::test]
async fn runs_a_previous_start_left_running_are_marked_interrupted() {
    let dir = TempDir::new().unwrap();
    let pool = database(&dir).await;
    sqlx::query("INSERT INTO job_run (job, status, started_us) VALUES ('cleanup', 'running', 1)")
        .execute(&pool)
        .await
        .unwrap();

    let (_stop, stopping) = watch::channel(true);
    let settings = Settings {
        cleanup: None,
        snapshot_at: jobs::TimeOfDay { hour: 1, minute: 0 },
    };
    jobs::run(settings, pool.clone(), stopping).await;

    let status: String = sqlx::query_scalar("SELECT status FROM job_run")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "interrupted");
}

fn side_files(database: &Path) -> Vec<String> {
    ["-wal", "-shm"]
        .iter()
        .map(|suffix| format!("{}{suffix}", database.display()))
        .filter(|file| Path::new(file).exists())
        .collect()
}

#[tokio::test]
async fn a_backup_is_whole_while_the_database_is_written() {
    let dir = TempDir::new().unwrap();
    let database = dir.path().join("core.db");
    let writer = sqlite::open_for_writing(&database).await.unwrap();
    fill(&Pool::from(&writer)).await;
    let output = dir.path().join("copy.db");

    // With the writer still open, and what it wrote still in the WAL.
    let size = sqlite::backup(&database, &output).await.unwrap();

    assert!(size > 0);
    assert!(!dir.path().join("copy.db.partial").exists());
    let copy = sqlite::open_for_writing(&output).await.unwrap();
    assert_eq!(count(&copy, "SELECT count(*) FROM packet").await, 4);
    sqlite::close_writer(copy).await;

    // Never over an existing file.
    assert!(sqlite::backup(&database, &output).await.is_err());

    sqlite::close_writer(writer).await;
}

#[tokio::test]
async fn backing_up_a_stopped_database_leaves_it_as_it_was() {
    let dir = TempDir::new().unwrap();
    let database = dir.path().join("core.db");
    sqlite::close_writer(sqlite::open_for_writing(&database).await.unwrap()).await;

    sqlite::backup(&database, &dir.path().join("copy.db"))
        .await
        .unwrap();

    assert_eq!(side_files(&database), Vec::<String>::new());
    assert!(
        sqlite::backup(&dir.path().join("absent.db"), &dir.path().join("x.db"))
            .await
            .is_err()
    );
    let _ = now_us();
}

#[tokio::test]
async fn the_snapshot_records_yesterday_once() {
    let dir = TempDir::new().unwrap();
    let pool = database(&dir).await;
    fill(&Pool::from(&pool)).await;

    let details = jobs::snapshot(&pool).await.unwrap();
    // Packet 2, first heard a day ago, which is always the day before; its
    // sighting, its observer, and that observer as the one node active.
    assert_eq!(details["packet_count"], 1);
    assert_eq!(details["sighting_count"], 1);
    assert_eq!(details["observer_count"], 1);
    assert_eq!(details["node_count"], 1);
    assert_eq!(details["message_count"], 1);
    // Taken again, it replaces the day's.
    jobs::snapshot(&pool).await.unwrap();
    assert_eq!(count(&pool, "SELECT count(*) FROM daily_snapshot").await, 1);
}
