// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! Building a database's schema, and refusing the databases that are not to be
//! touched.

mod common;

use common::{connect, database_from, shape};
use meshview_core::db::Schema;
use meshview_core::db::sqlite::{self, known_versions};
use sqlx::{Connection, Executor};
use tempfile::TempDir;

#[tokio::test]
async fn an_empty_file_gets_the_whole_schema() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("new.db");

    let pool = sqlite::open_for_writing(&path).await.unwrap();

    assert_eq!(
        sqlite::inspect(&pool).await.unwrap(),
        Schema::Migrated {
            applied: known_versions()
        }
    );
}

#[tokio::test]
async fn opening_again_changes_nothing() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("core.db");

    sqlite::open_for_writing(&path).await.unwrap().close().await;
    let once = shape(&path).await;
    sqlite::open_for_writing(&path).await.unwrap().close().await;

    assert_eq!(once, shape(&path).await);
    assert!(
        once.iter()
            .any(|line| line.starts_with("packet_seen.path BLOB"))
    );
}

#[tokio::test]
async fn a_database_that_is_not_ours_is_refused() {
    let dir = TempDir::new().unwrap();
    let path = database_from(&dir, "other.db", "CREATE TABLE something (id INTEGER);").await;

    assert!(sqlite::open_for_writing(&path).await.is_err());
}

#[tokio::test]
async fn a_database_from_a_newer_build_is_refused() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("newer.db");
    sqlite::open_for_writing(&path).await.unwrap().close().await;

    let mut conn = connect(&path, false).await;
    conn.execute(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
         VALUES (9999, 'from the future', 1, x'00', 0)",
    )
    .await
    .unwrap();
    conn.close().await.unwrap();

    let error = sqlite::open_for_writing(&path).await.unwrap_err();
    assert!(format!("{error:#}").contains("newer Meshview Core"));
}

#[tokio::test]
async fn reading_never_creates_the_file() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("absent.db");

    assert!(sqlite::open_for_reading(&path).await.unwrap().is_none());
    assert!(!path.exists());
}
