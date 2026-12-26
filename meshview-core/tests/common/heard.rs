// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! What each observer heard, listed the same in either database.

use meshview_core::db::write::{self, Arg};
use meshview_core::db::{PacketQuery, Pool, Reader};

const PACKETS: i64 = 700;
const MANY: [u8; 32] = [1; 32];
const ONE: [u8; 32] = [2; 32];
const NOTHING: [u8; 32] = [3; 32];

/// Packets 1 to 700, one a second. An observer heard the first 600, twice each
/// of the first ten, and then fell silent; another heard only the fifth; and
/// another, nothing.
async fn fill(pool: &Pool) {
    let mut tx = write::begin(pool).await.unwrap();
    for (id, key) in [(1, MANY), (2, ONE), (3, NOTHING)] {
        tx.execute(
            "INSERT INTO node (id, public_key, first_seen_us) VALUES (?, ?, 1)",
            &[Arg::Int(id), Arg::Bytes(&key)],
        )
        .await
        .unwrap();
    }
    let mut heard: Vec<(i64, i64, i64)> = (1..=600).map(|id| (id, 1, id * 1_000_000)).collect();
    heard.extend((1..=10).map(|id| (id, 1, id * 1_000_000 + 500)));
    heard.push((5, 2, 5_000_100));
    for id in 1..=PACKETS {
        tx.execute(
            "INSERT INTO packet (id, payload_type, route_type, payload_version, raw, \
             first_seen_us) VALUES (?, ?, 1, 0, ?, ?)",
            &[
                Arg::Int(id),
                Arg::Int(4 + id % 2),
                Arg::Bytes(&[0x15, 0x00, 0xAA]),
                Arg::Int(id * 1_000_000),
            ],
        )
        .await
        .unwrap();
    }
    for (packet, observer, at) in heard {
        tx.execute(
            "INSERT INTO packet_seen (packet_id, observer_id, rx_time_us, path, path_hash_size) \
             VALUES (?, ?, ?, ?, 1)",
            &[
                Arg::Int(packet),
                Arg::Int(observer),
                Arg::Int(at),
                Arg::Bytes(&[]),
            ],
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
}

pub async fn observers_are_listed_by_what_they_heard(pool: Pool) {
    fill(&pool).await;
    let db = Reader::new(pool);
    let list = async |observer: [u8; 32], query: PacketQuery| -> Vec<i64> {
        db.packets(&PacketQuery {
            observer_key: Some(observer.to_vec()),
            ..query
        })
        .await
        .unwrap()
        .iter()
        .map(|packet| packet.id)
        .collect()
    };
    let up_to = |limit| PacketQuery {
        limit,
        ..PacketQuery::default()
    };

    // The latest first, each once, though another hundred came after them.
    assert_eq!(list(MANY, up_to(3)).await, [600, 599, 598]);
    assert_eq!(list(MANY, up_to(1000)).await.len(), 600);
    let before = PacketQuery {
        before_us: Some(4_000_000),
        ..up_to(50)
    };
    assert_eq!(list(MANY, before.clone()).await, [3, 2, 1]);
    let after = PacketQuery {
        after_us: Some(598_000_000),
        payload_type: Some(4),
        ..up_to(50)
    };
    assert_eq!(list(MANY, after.clone()).await, [600]);

    assert_eq!(list(ONE, up_to(50)).await, [5]);
    assert!(list(ONE, before).await.is_empty());
    assert!(list(ONE, after).await.is_empty());
    assert!(list(NOTHING, up_to(50)).await.is_empty());
    // One nobody knows.
    assert!(list([9; 32], up_to(50)).await.is_empty());
}
