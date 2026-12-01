// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The read queries, in PostgreSQL's dialect.

use crate::db::{JobRun, NodeRow, PacketQuery, PacketRow, Sighting};
use anyhow::{Context, Result};
use sqlx::{PgPool, Postgres, QueryBuilder};

pub async fn last_import_us(pool: &PgPool) -> Result<Option<i64>> {
    sqlx::query_scalar("SELECT max(first_seen_us) FROM packet")
        .fetch_one(pool)
        .await
        .context("finding the latest packet")
}

pub async fn latest_job_run(pool: &PgPool, job: &str) -> Result<Option<JobRun>> {
    sqlx::query_as(
        "SELECT job, status, started_us, finished_us, details, error FROM job_run \
         WHERE job = $1 ORDER BY started_us DESC, id DESC LIMIT 1",
    )
    .bind(job)
    .fetch_optional(pool)
    .await
    .context("reading the latest job run")
}

/// What the database takes on disk.
pub async fn size(pool: &PgPool) -> Result<Option<u64>> {
    let bytes: i64 = sqlx::query_scalar("SELECT pg_database_size(current_database())")
        .fetch_one(pool)
        .await
        .context("reading the database's size")?;
    Ok(u64::try_from(bytes).ok())
}

const PACKET_COLUMNS: &str = "SELECT packet.id, CAST(packet.payload_type AS BIGINT) AS payload_type, \
     CAST(packet.route_type AS BIGINT) AS route_type, packet.raw, packet.first_seen_us, \
     CASE WHEN channel.hidden THEN NULL ELSE channel.name END AS channel, \
     CASE WHEN channel.hidden THEN NULL ELSE text_message.sender_name END AS sender_name, \
     CASE WHEN channel.hidden THEN NULL ELSE text_message.text END AS text \
     FROM packet \
     LEFT JOIN text_message ON text_message.packet_id = packet.id \
     LEFT JOIN channel ON channel.id = text_message.channel_id";

const NODE_COLUMNS: &str = "SELECT public_key, CAST(node_type AS BIGINT) AS node_type, name, lat, \
     lon, last_advert_us FROM node";

pub async fn packets(pool: &PgPool, query: &PacketQuery) -> Result<Vec<PacketRow>> {
    let mut sql = QueryBuilder::<Postgres>::new(PACKET_COLUMNS);
    sql.push(" WHERE 1 = 1");
    if let Some(before) = query.before_us {
        sql.push(" AND packet.first_seen_us < ").push_bind(before);
    }
    if let Some(after) = query.after_us {
        sql.push(" AND packet.first_seen_us > ").push_bind(after);
    }
    if let Some(payload_type) = query.payload_type {
        sql.push(" AND packet.payload_type = ")
            .push_bind(payload_type);
    }
    if let Some(observer) = &query.observer_key {
        sql.push(
            " AND EXISTS (SELECT 1 FROM packet_seen \
             JOIN node ON node.id = packet_seen.observer_id \
             WHERE packet_seen.packet_id = packet.id AND node.public_key = ",
        )
        .push_bind(observer.clone())
        .push(")");
    }
    sql.push(" ORDER BY packet.first_seen_us DESC, packet.id DESC LIMIT ")
        .push_bind(query.limit);
    sql.build_query_as()
        .fetch_all(pool)
        .await
        .context("listing packets")
}

pub async fn packet(pool: &PgPool, id: i64) -> Result<Option<PacketRow>> {
    let mut sql = QueryBuilder::<Postgres>::new(PACKET_COLUMNS);
    sql.push(" WHERE packet.id = ").push_bind(id);
    sql.build_query_as()
        .fetch_optional(pool)
        .await
        .context("reading a packet")
}

pub async fn sightings_of(pool: &PgPool, packet_ids: &[i64]) -> Result<Vec<Sighting>> {
    if packet_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut sql = QueryBuilder::<Postgres>::new(
        "SELECT packet_seen.packet_id, node.public_key AS observer_key, \
         COALESCE(observer.name, node.name) AS observer_name, \
         CASE WHEN observer.lat IS NOT NULL THEN observer.lat ELSE node.lat END AS observer_lat, \
         CASE WHEN observer.lat IS NOT NULL THEN observer.lon ELSE node.lon END AS observer_lon, \
         packet_seen.rx_time_us, \
         packet_seen.path, CAST(packet_seen.path_hash_size AS BIGINT) AS path_hash_size, \
         CAST(packet_seen.snr AS DOUBLE PRECISION) AS snr, \
         CAST(packet_seen.rssi AS BIGINT) AS rssi, CAST(packet_seen.score AS BIGINT) AS score \
         FROM packet_seen JOIN node ON node.id = packet_seen.observer_id \
         LEFT JOIN observer ON observer.node_id = packet_seen.observer_id \
         WHERE packet_seen.packet_id IN (",
    );
    let mut ids = sql.separated(", ");
    for id in packet_ids {
        ids.push_bind(*id);
    }
    sql.push(") ORDER BY packet_seen.rx_time_us, node.public_key");
    sql.build_query_as()
        .fetch_all(pool)
        .await
        .context("reading sightings")
}

pub async fn nodes_in_range(pool: &PgPool, from: &[u8], to: Option<&[u8]>) -> Result<Vec<NodeRow>> {
    let mut sql = QueryBuilder::<Postgres>::new(NODE_COLUMNS);
    sql.push(" WHERE public_key >= ").push_bind(from.to_vec());
    if let Some(to) = to {
        sql.push(" AND public_key < ").push_bind(to.to_vec());
    }
    // A prefix of one byte can stand for many; more than this helps nobody.
    sql.push(" ORDER BY public_key LIMIT 32");
    sql.build_query_as()
        .fetch_all(pool)
        .await
        .context("finding nodes by prefix")
}

pub async fn nodes_by_key(pool: &PgPool, keys: &[Vec<u8>]) -> Result<Vec<NodeRow>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let mut sql = QueryBuilder::<Postgres>::new(NODE_COLUMNS);
    sql.push(" WHERE public_key IN (");
    let mut list = sql.separated(", ");
    for key in keys {
        list.push_bind(key.clone());
    }
    sql.push(")");
    sql.build_query_as()
        .fetch_all(pool)
        .await
        .context("reading nodes")
}
