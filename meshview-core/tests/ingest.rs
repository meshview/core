// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! What messages from observers come to in the database.

mod common;

use meshview_core::db::sqlite;
use tempfile::TempDir;

#[tokio::test]
async fn messages_are_stored_as_agreed() {
    let dir = TempDir::new().unwrap();
    let pool = sqlite::open_for_writing(&dir.path().join("core.db"))
        .await
        .unwrap();

    let left = common::mesh::scenario(pool.clone().into()).await;

    let expected: common::mesh::Left = vec![
        // The advert, the older one, the forged one and four messages.
        ("packets", vec![7]),
        // The advert three times, and one each for the rest.
        ("sightings", vec![9]),
        ("sightings with signal", vec![9]),
        // Two observers and the repeater.
        ("nodes", vec![3]),
        ("observers", vec![2]),
        // Taken from the first advert, and kept.
        ("repeater", vec![1000]),
        // The advert's path, C1 4F, once however many heard it; a byte names
        // nobody.
        ("relayed", vec![1]),
        // The advert, heard by both observers, and the older one, by one; not
        // the forged one.
        ("adverts", vec![203]),
        // Public, #bueu and #galicia; not the one with a key of its own.
        ("messages", vec![3]),
        ("channels", vec![1]),
        // Public, #galicia, #marin and #bueu.
        ("channel rows", vec![4]),
        ("configured", vec![2]),
        // The first, and the restart.
        ("stats", vec![2]),
        ("observer", vec![7006]),
        ("offline", vec![1]),
    ];
    assert_eq!(left, expected);
    sqlite::close_writer(pool).await;
}
