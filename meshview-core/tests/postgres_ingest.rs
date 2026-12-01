// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The same messages come to the same rows on PostgreSQL as on SQLite. Needs a
//! server: see `common::postgres`.

#![cfg(feature = "postgres")]

mod common;

use common::postgres::database;
use meshview_core::config::DatabaseUrl;
use meshview_core::db;
use tempfile::TempDir;

#[tokio::test]
async fn messages_are_stored_as_on_sqlite() {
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

    let on_sqlite = common::mesh::scenario(sqlite.clone()).await;
    let on_postgres = common::mesh::scenario(postgres.clone()).await;

    assert_eq!(on_sqlite, on_postgres);
    db::close_writer(sqlite).await;
    db::close_writer(postgres).await;
    pg.drop().await;
}
