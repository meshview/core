// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! Building a PostgreSQL database's schema, and refusing the databases that are
//! not to be touched, as in SQLite. Needs a server: see `common::postgres`.

#![cfg(feature = "postgres")]

mod common;

use common::postgres::{TestDatabase, database, shape};
use meshview_core::config::DatabaseUrl;
use meshview_core::db::{self, Schema};
use sqlx::{Connection, Executor};

fn url(database: &TestDatabase) -> DatabaseUrl {
    DatabaseUrl::Postgres(database.url.clone())
}

async fn open_and_close(database: &TestDatabase) {
    db::close_writer(db::open_for_writing(&url(database)).await.unwrap()).await;
}

#[tokio::test]
async fn an_empty_database_gets_the_whole_schema() {
    let Some(new) = database(None).await else {
        return;
    };

    let pool = db::open_for_writing(&url(&new)).await.unwrap();

    assert_eq!(
        db::inspect(&pool).await.unwrap(),
        Schema::Migrated {
            applied: db::known_versions(&url(&new))
        }
    );
    db::close_writer(pool).await;
    new.drop().await;
}

#[tokio::test]
async fn opening_again_changes_nothing() {
    let Some(new) = database(None).await else {
        return;
    };

    open_and_close(&new).await;
    let once = shape(&new).await;
    open_and_close(&new).await;

    assert_eq!(once, shape(&new).await);
    new.drop().await;
}

#[tokio::test]
async fn a_database_that_is_not_ours_is_refused() {
    let Some(other) = database(Some("CREATE TABLE something (id INTEGER);")).await else {
        return;
    };

    assert!(db::open_for_writing(&url(&other)).await.is_err());
    other.drop().await;
}

#[tokio::test]
async fn a_database_from_a_newer_build_is_refused() {
    let Some(newer) = database(None).await else {
        return;
    };
    open_and_close(&newer).await;

    let mut conn = newer.connect().await;
    conn.execute(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
         VALUES (9999, 'from the future', true, '\\x00', 0)",
    )
    .await
    .unwrap();
    conn.close().await.unwrap();

    let error = db::open_for_writing(&url(&newer)).await.unwrap_err();
    assert!(format!("{error:#}").contains("newer Meshview Core"));
    newer.drop().await;
}

#[tokio::test]
async fn both_databases_carry_the_same_steps() {
    assert_eq!(
        db::known_versions(&DatabaseUrl::Sqlite("x.db".into())),
        db::known_versions(&DatabaseUrl::Postgres(String::new()))
    );
}
