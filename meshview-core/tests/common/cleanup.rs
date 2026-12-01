// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! Rows for the cleanup to go through, the same in either database.

use meshview_core::db::Pool;
use meshview_core::db::write::{self, Arg};

pub const DAY_US: i64 = 86_400 * 1_000_000;

pub fn now_us() -> i64 {
    jiff::Timestamp::now().as_microsecond()
}

/// Old and recent packets, with their sightings, messages and an observer's
/// statistics, and a node whose name came from an old advert.
pub async fn fill(pool: &Pool) {
    let now = now_us();
    let old = now - 15 * DAY_US;
    let recent = now - DAY_US;
    let mut tx = write::begin(pool).await.unwrap();
    let mut run = async |sql: &'static str, args: &[Arg<'_>]| {
        tx.execute(sql, args).await.unwrap();
    };
    for (id, key) in [(1, [1u8; 32]), (2, [2u8; 32])] {
        run(
            "INSERT INTO node (id, public_key, first_seen_us, advert_packet_id) VALUES (?, ?, ?, ?)",
            &[
                Arg::Int(id),
                Arg::Bytes(&key),
                Arg::Int(old),
                Arg::OptInt((id == 2).then_some(3)),
            ],
        )
        .await;
    }
    run(
        "INSERT INTO observer (node_id, region, first_seen_us) VALUES (1, 'GAL', ?)",
        &[Arg::Int(old)],
    )
    .await;
    // 1 old, heard again lately; 2 recent; 3 old, the node's advert; 4 old.
    for (id, first) in [(1, old), (2, recent), (3, old), (4, old)] {
        run(
            "INSERT INTO packet (id, payload_type, route_type, payload_version, raw, \
             first_seen_us) VALUES (?, 5, 1, 0, ?, ?)",
            &[
                Arg::Int(id),
                Arg::Bytes(&[0x15, 0x00, 0xAA]),
                Arg::Int(first),
            ],
        )
        .await;
    }
    for (packet, at) in [(1, old), (1, recent), (2, recent), (3, old), (4, old)] {
        run(
            "INSERT INTO packet_seen (packet_id, observer_id, rx_time_us, path, path_hash_size) \
             VALUES (?, 1, ?, ?, 1)",
            &[Arg::Int(packet), Arg::Int(at), Arg::Bytes(&[])],
        )
        .await;
    }
    run(
        "INSERT INTO channel (id, name, key, hash, source, first_seen_us) \
         VALUES (1, 'Public', ?, 17, 'builtin', ?)",
        &[Arg::Bytes(&[0; 16]), Arg::Int(old)],
    )
    .await;
    for (packet, at, text) in [(4, old, "hola de antes"), (2, recent, "hola de hoy")] {
        run(
            "INSERT INTO text_message (packet_id, channel_id, time_us, text) VALUES (?, 1, ?, ?)",
            &[Arg::Int(packet), Arg::Int(at), Arg::Text(text)],
        )
        .await;
    }
    for at in [old, recent] {
        run(
            "INSERT INTO observer_stats (node_id, time_us, uptime_secs) VALUES (1, ?, 1)",
            &[Arg::Int(at)],
        )
        .await;
        run(
            "INSERT INTO link_hour (from_hop, to_hop, hour_us, packets, snr_sum, snr_count, \
             last_us) VALUES (?, ?, ?, 1, 0, 0, ?)",
            &[
                Arg::Bytes(&[0xc1, 0x4f]),
                Arg::Bytes(&[0xaa, 0xaa]),
                Arg::Int(at),
                Arg::Int(at),
            ],
        )
        .await;
    }
    tx.commit().await.unwrap();
}

/// What is left: the packets by id, then how many sightings, messages,
/// statistics, nodes and links.
pub async fn left(pool: &Pool) -> Vec<i64> {
    let mut out = write::integers(pool, "SELECT id FROM packet ORDER BY id", &[])
        .await
        .unwrap();
    for sql in [
        "SELECT count(*) FROM packet_seen",
        "SELECT count(*) FROM text_message",
        "SELECT count(*) FROM observer_stats",
        "SELECT count(*) FROM node",
        "SELECT count(*) FROM link_hour",
    ] {
        out.extend(write::integers(pool, sql, &[]).await.unwrap());
    }
    out
}
