// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The API answers the same over PostgreSQL as over SQLite. Needs a server: see
//! `common::postgres`.

#![cfg(feature = "postgres")]

mod common;

use common::postgres::database;
use meshview_core::config::DatabaseUrl;
use meshview_core::db;
use tempfile::TempDir;

#[tokio::test]
async fn the_answers_are_those_of_sqlite() {
    let Some(pg) = database(None).await else {
        return;
    };
    let dir = TempDir::new().unwrap();
    let sqlite = db::open_for_writing(&DatabaseUrl::Sqlite(dir.path().join("core.db")))
        .await
        .unwrap();
    let postgres = db::open_for_writing(&DatabaseUrl::Postgres(pg.url.clone()))
        .await
        .unwrap();
    common::mesh::scenario(sqlite.clone()).await;
    common::mesh::scenario(postgres.clone()).await;

    let on_sqlite = common::mesh::api_answers(sqlite.clone()).await;
    let on_postgres = common::mesh::api_answers(postgres.clone()).await;

    assert_eq!(on_sqlite, on_postgres);
    db::close_writer(sqlite).await;
    db::close_writer(postgres).await;
    pg.drop().await;
}

#[tokio::test]
async fn observers_are_listed_by_what_they_heard() {
    let Some(pg) = database(None).await else {
        return;
    };
    let postgres = db::open_for_writing(&DatabaseUrl::Postgres(pg.url.clone()))
        .await
        .unwrap();
    common::heard::observers_are_listed_by_what_they_heard(postgres.clone()).await;
    db::close_writer(postgres).await;
    pg.drop().await;
}
