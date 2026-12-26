// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The read queries, in SQLite's dialect.

use crate::db::{
    DailySnapshot, FEW_HEARD, HourCount, JobRun, LinkRow, MessageCount, MessageQuery, MessageRow,
    NodeDetail, NodeHourRow, NodeListRow, NodeQuery, NodeRow, ObserverKind, PacketQuery, PacketRow,
    PathCount, PeriodCount, Sighting, StatsRow, Summary,
};
use crate::meshcore::{self, Route};
use anyhow::{Context, Result};
use sqlx::{QueryBuilder, Sqlite, SqlitePool};

pub async fn last_import_us(pool: &SqlitePool) -> Result<Option<i64>> {
    sqlx::query_scalar("SELECT max(first_seen_us) FROM packet")
        .fetch_one(pool)
        .await
        .context("finding the latest packet")
}

pub async fn latest_job_run(pool: &SqlitePool, job: &str) -> Result<Option<JobRun>> {
    sqlx::query_as(
        "SELECT job, status, started_us, finished_us, details, error FROM job_run \
         WHERE job = ? ORDER BY started_us DESC, id DESC LIMIT 1",
    )
    .bind(job)
    .fetch_optional(pool)
    .await
    .context("reading the latest job run")
}

const PACKET_COLUMNS: &str = "SELECT packet.id, CAST(packet.payload_type AS BIGINT) AS payload_type, \
     CAST(packet.route_type AS BIGINT) AS route_type, packet.raw, packet.first_seen_us, \
     CASE WHEN channel.hidden THEN NULL ELSE channel.name END AS channel, \
     CASE WHEN channel.hidden THEN NULL ELSE text_message.sender_name END AS sender_name, \
     CASE WHEN channel.hidden THEN NULL ELSE text_message.text END AS text \
     FROM packet \
     LEFT JOIN text_message ON text_message.packet_id = packet.id \
     LEFT JOIN channel ON channel.id = text_message.channel_id";

/// A node as the pages name it: an observer whose advert has not been heard
/// goes by what it says of itself.
const NODE_COLUMNS: &str = "SELECT node.public_key, CAST(node.node_type AS BIGINT) AS node_type, \
     COALESCE(node.name, observer.name) AS name, \
     CASE WHEN node.lat IS NOT NULL THEN node.lat ELSE observer.lat END AS lat, \
     CASE WHEN node.lat IS NOT NULL THEN node.lon ELSE observer.lon END AS lon, \
     node.last_advert_us FROM node LEFT JOIN observer ON observer.node_id = node.id";

/// The packets an observer heard, when they are few; none when they are many.
/// The latest of many are soon found going back in time, but to fill a page
/// with the few of another, every packet there is would be read.
async fn few_heard_by(pool: &SqlitePool, observer: &[u8]) -> Result<Option<Vec<i64>>> {
    let heard: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT 1 FROM packet_seen \
         WHERE observer_id = (SELECT id FROM node WHERE public_key = ?1) LIMIT ?2) AS heard",
    )
    .bind(observer.to_vec())
    .bind(FEW_HEARD + 1)
    .fetch_one(pool)
    .await
    .context("counting what an observer heard")?;
    if heard > FEW_HEARD {
        return Ok(None);
    }
    sqlx::query_scalar(
        "SELECT DISTINCT packet_id FROM packet_seen \
         WHERE observer_id = (SELECT id FROM node WHERE public_key = ?1)",
    )
    .bind(observer.to_vec())
    .fetch_all(pool)
    .await
    .map(Some)
    .context("reading what an observer heard")
}

pub async fn packets(pool: &SqlitePool, query: &PacketQuery) -> Result<Vec<PacketRow>> {
    let mut sql = QueryBuilder::<Sqlite>::new(PACKET_COLUMNS);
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
        if let Some(ids) = few_heard_by(pool, observer).await? {
            if ids.is_empty() {
                return Ok(Vec::new());
            }
            sql.push(" AND packet.id IN (");
            let mut list = sql.separated(", ");
            for id in ids {
                list.push_bind(id);
            }
            sql.push(")");
        } else {
            sql.push(
                " AND EXISTS (SELECT 1 FROM packet_seen \
                 JOIN node ON node.id = packet_seen.observer_id \
                 WHERE packet_seen.packet_id = packet.id AND node.public_key = ",
            )
            .push_bind(observer.clone())
            .push(")");
            // Nobody hears a packet before it is first seen, so there is none
            // after the last the observer heard: for one silent for days, what
            // came since is not read.
            sql.push(
                " AND packet.first_seen_us <= (SELECT max(rx_time_us) FROM packet_seen \
                 WHERE observer_id = (SELECT id FROM node WHERE public_key = ",
            )
            .push_bind(observer.clone())
            .push("))");
        }
    }
    if let Some(from) = &query.from_key {
        sql.push(" AND packet.from_node_id = (SELECT id FROM node WHERE public_key = ")
            .push_bind(from.clone())
            .push(")");
    }
    sql.push(" ORDER BY packet.first_seen_us DESC, packet.id DESC LIMIT ")
        .push_bind(query.limit);
    sql.build_query_as()
        .fetch_all(pool)
        .await
        .context("listing packets")
}

pub async fn packet(pool: &SqlitePool, id: i64) -> Result<Option<PacketRow>> {
    let mut sql = QueryBuilder::<Sqlite>::new(PACKET_COLUMNS);
    sql.push(" WHERE packet.id = ").push_bind(id);
    sql.build_query_as()
        .fetch_optional(pool)
        .await
        .context("reading a packet")
}

pub async fn sightings_of(pool: &SqlitePool, packet_ids: &[i64]) -> Result<Vec<Sighting>> {
    if packet_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut sql = QueryBuilder::<Sqlite>::new(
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

pub async fn nodes_in_range(
    pool: &SqlitePool,
    from: &[u8],
    to: Option<&[u8]>,
) -> Result<Vec<NodeRow>> {
    let mut sql = QueryBuilder::<Sqlite>::new(NODE_COLUMNS);
    sql.push(" WHERE node.public_key >= ")
        .push_bind(from.to_vec());
    if let Some(to) = to {
        sql.push(" AND node.public_key < ").push_bind(to.to_vec());
    }
    // A prefix of one byte can stand for many; more than this helps nobody.
    sql.push(" ORDER BY node.public_key LIMIT 32");
    sql.build_query_as()
        .fetch_all(pool)
        .await
        .context("finding nodes by prefix")
}

pub async fn nodes_by_key(pool: &SqlitePool, keys: &[Vec<u8>]) -> Result<Vec<NodeRow>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let mut sql = QueryBuilder::<Sqlite>::new(NODE_COLUMNS);
    sql.push(" WHERE node.public_key IN (");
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

/// The nodes as listed: each with whether it is an observer and when it was
/// last heard of, by its adverts or, an observer, by what it publishes. An
/// observer whose advert has not been heard goes by what it says of itself.
const NODE_LIST: &str = "SELECT * FROM (SELECT node.public_key, \
     CAST(node.node_type AS BIGINT) AS node_type, \
     COALESCE(node.name, observer.name) AS name, \
     CASE WHEN node.lat IS NOT NULL THEN node.lat ELSE observer.lat END AS lat, \
     CASE WHEN node.lat IS NOT NULL THEN node.lon ELSE observer.lon END AS lon, \
     CAST(CASE WHEN observer.node_id IS NULL THEN 0 ELSE 1 END AS BIGINT) AS is_observer, \
     node.first_seen_us, \
     max(COALESCE(node.last_advert_us, 0), COALESCE(observer.last_status_us, 0), \
              COALESCE(observer.last_packet_us, 0)) AS last_seen_us \
     FROM node LEFT JOIN observer ON observer.node_id = node.id) AS n WHERE 1 = 1";

fn push_node_filter(sql: &mut QueryBuilder<Sqlite>, query: &NodeQuery) {
    if let Some(since) = query.since_us {
        sql.push(" AND n.last_seen_us >= ").push_bind(since);
    }
    if let Some(node_type) = query.node_type {
        sql.push(" AND n.node_type = ").push_bind(node_type);
    }
    if let Some(keys) = &query.keys {
        if keys.is_empty() {
            // None at all matches nothing.
            sql.push(" AND 1 = 0");
        } else {
            sql.push(" AND n.public_key IN (");
            let mut list = sql.separated(", ");
            for key in keys {
                list.push_bind(key.clone());
            }
            sql.push(")");
        }
    }
    if let Some(search) = &query.search {
        sql.push(" AND (");
        // SQLite's lower() and LIKE know the case of ASCII letters only; a
        // regular expression knows it of every alphabet.
        sql.push("n.name REGEXP ")
            .push_bind(format!("(?i){}", regex::escape(search.trim())));
        // The start of a public key, written in hex.
        let hex = search.trim();
        if let Some(prefix) = crate::meshcore::from_hex(hex).filter(|bytes| !bytes.is_empty()) {
            let (from, to) = crate::db::key_range(&prefix);
            sql.push(" OR (n.public_key >= ").push_bind(from);
            if let Some(to) = to {
                sql.push(" AND n.public_key < ").push_bind(to);
            }
            sql.push(")");
        }
        sql.push(")");
    }
}

pub async fn node_list(pool: &SqlitePool, query: &NodeQuery) -> Result<(i64, Vec<NodeListRow>)> {
    let mut count = QueryBuilder::<Sqlite>::new("SELECT count(*) FROM (");
    count.push(NODE_LIST);
    push_node_filter(&mut count, query);
    count.push(") AS matching");
    let total = count
        .build_query_scalar()
        .fetch_one(pool)
        .await
        .context("counting nodes")?;

    let mut sql = QueryBuilder::<Sqlite>::new(NODE_LIST);
    push_node_filter(&mut sql, query);
    let column = query.sort.column();
    let direction = if query.descending { "DESC" } else { "ASC" };
    // Those without the value last, whichever the direction, then by key, so
    // that pages never overlap.
    sql.push(format!(
        " ORDER BY ({column} IS NULL), {column} {direction}, n.public_key LIMIT "
    ))
    .push_bind(query.limit)
    .push(" OFFSET ")
    .push_bind(query.offset);
    let nodes = sql
        .build_query_as()
        .fetch_all(pool)
        .await
        .context("listing nodes")?;
    Ok((total, nodes))
}

pub async fn node_types(
    pool: &SqlitePool,
    since_us: Option<i64>,
) -> Result<Vec<(Option<i64>, i64)>> {
    let mut sql = QueryBuilder::<Sqlite>::new("SELECT n.node_type, count(*) FROM (");
    sql.push(NODE_LIST);
    if let Some(since) = since_us {
        sql.push(" AND n.last_seen_us >= ").push_bind(since);
    }
    sql.push(") AS n GROUP BY n.node_type ORDER BY n.node_type");
    sql.build_query_as()
        .fetch_all(pool)
        .await
        .context("counting the nodes by type")
}

pub async fn node(pool: &SqlitePool, public_key: &[u8]) -> Result<Option<NodeDetail>> {
    sqlx::query_as(
        "SELECT node.public_key, CAST(node.node_type AS BIGINT) AS node_type, node.name, \
         observer.name AS observer_name, node.lat, node.lon, observer.lat AS observer_lat, \
         observer.lon AS observer_lon, node.first_seen_us, node.last_advert_us, \
         CAST(CASE WHEN observer.node_id IS NULL THEN 0 ELSE 1 END AS BIGINT) AS is_observer, \
         observer.region, observer.model, observer.firmware_version, observer.client_version, \
         observer.freq_mhz, observer.bw_khz, CAST(observer.sf AS BIGINT) AS sf, \
         CAST(observer.cr AS BIGINT) AS cr, observer.repeat, observer.last_status_us, \
         observer.last_packet_us, observer.offline_us \
         FROM node LEFT JOIN observer ON observer.node_id = node.id \
         WHERE node.public_key = ?1",
    )
    .bind(public_key.to_vec())
    .fetch_optional(pool)
    .await
    .context("reading a node")
}

pub async fn node_counts(
    pool: &SqlitePool,
    public_key: &[u8],
    since_us: i64,
) -> Result<(i64, i64)> {
    sqlx::query_as(
        "SELECT \
         (SELECT count(*) FROM packet WHERE packet.from_node_id = node.id \
          AND packet.first_seen_us >= ?2), \
         (SELECT count(*) FROM packet_seen WHERE packet_seen.observer_id = node.id \
          AND packet_seen.rx_time_us >= ?2) \
         FROM node WHERE node.public_key = ?1",
    )
    .bind(public_key.to_vec())
    .bind(since_us)
    .fetch_optional(pool)
    .await
    .map(|counts| counts.unwrap_or((0, 0)))
    .context("counting a node's packets")
}

pub async fn observer_stats(
    pool: &SqlitePool,
    public_key: &[u8],
    since_us: i64,
) -> Result<Vec<StatsRow>> {
    sqlx::query_as(
        "SELECT observer_stats.time_us, observer_stats.uptime_secs, \
         CAST(observer_stats.battery_mv AS BIGINT) AS battery_mv, \
         CAST(observer_stats.noise_floor AS BIGINT) AS noise_floor, \
         observer_stats.tx_air_secs, observer_stats.rx_air_secs, observer_stats.recv_errors \
         FROM observer_stats JOIN node ON node.id = observer_stats.node_id \
         WHERE node.public_key = ?1 AND observer_stats.time_us >= ?2 \
         ORDER BY observer_stats.time_us",
    )
    .bind(public_key.to_vec())
    .bind(since_us)
    .fetch_all(pool)
    .await
    .context("reading an observer's statistics")
}

pub async fn links_of(pool: &SqlitePool, hops: &[Vec<u8>], since_us: i64) -> Result<Vec<LinkRow>> {
    if hops.is_empty() {
        return Ok(Vec::new());
    }
    let mut sql = QueryBuilder::<Sqlite>::new(
        "SELECT from_hop, to_hop, CAST(sum(packets) AS BIGINT) AS packets, \
         CAST(sum(snr_sum) AS DOUBLE PRECISION) AS snr_sum, \
         CAST(sum(snr_count) AS BIGINT) AS snr_count, \
         CAST(max(snr_max) AS DOUBLE PRECISION) AS snr_max, max(last_us) AS last_us \
         FROM link_hour WHERE hour_us >= ",
    );
    sql.push_bind(since_us);
    for (i, column) in ["from_hop", "to_hop"].into_iter().enumerate() {
        sql.push(if i == 0 { " AND (" } else { " OR " });
        sql.push(column).push(" IN (");
        let mut list = sql.separated(", ");
        for hop in hops {
            list.push_bind(hop.clone());
        }
        sql.push(")");
    }
    sql.push(") GROUP BY from_hop, to_hop");
    sql.build_query_as()
        .fetch_all(pool)
        .await
        .context("reading a node's links")
}

pub async fn links_since(pool: &SqlitePool, since_us: i64) -> Result<Vec<LinkRow>> {
    sqlx::query_as(
        "SELECT from_hop, to_hop, CAST(sum(packets) AS BIGINT) AS packets, \
         CAST(sum(snr_sum) AS DOUBLE PRECISION) AS snr_sum, \
         CAST(sum(snr_count) AS BIGINT) AS snr_count, \
         CAST(max(snr_max) AS DOUBLE PRECISION) AS snr_max, max(last_us) AS last_us \
         FROM link_hour WHERE hour_us >= ? GROUP BY from_hop, to_hop",
    )
    .bind(since_us)
    .fetch_all(pool)
    .await
    .context("reading the mesh's links")
}

pub async fn node_hours_since(pool: &SqlitePool, since_us: i64) -> Result<Vec<NodeHourRow>> {
    sqlx::query_as(
        "SELECT node, CAST(sum(relayed) AS BIGINT) AS relayed, \
         CAST(sum(adverts) AS BIGINT) AS adverts, \
         CAST(sum(advert_observers) AS BIGINT) AS advert_observers \
         FROM node_hour WHERE hour_us >= ? GROUP BY node",
    )
    .bind(since_us)
    .fetch_all(pool)
    .await
    .context("reading what the nodes did")
}

pub async fn node_keys(pool: &SqlitePool) -> Result<Vec<Vec<u8>>> {
    sqlx::query_scalar("SELECT public_key FROM node")
        .fetch_all(pool)
        .await
        .context("reading the nodes' keys")
}

pub async fn packet_count(pool: &SqlitePool, since_us: i64) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM packet WHERE first_seen_us >= ?")
        .bind(since_us)
        .fetch_one(pool)
        .await
        .context("counting the packets")
}

/// Search terms this long or longer are found by the trigram index.
const TRIGRAM: usize = 3;

pub async fn messages(pool: &SqlitePool, query: &MessageQuery) -> Result<Vec<MessageRow>> {
    let mut sql = QueryBuilder::<Sqlite>::new(
        "SELECT text_message.packet_id, text_message.time_us, text_message.sent_ts, \
         text_message.sender_name, text_message.text, channel.name AS channel \
         FROM text_message JOIN channel ON channel.id = text_message.channel_id \
         WHERE NOT channel.hidden",
    );
    if let Some(channel) = &query.channel {
        sql.push(" AND channel.name = ").push_bind(channel.clone());
    }
    if let Some(after) = query.after_us {
        sql.push(" AND text_message.time_us > ").push_bind(after);
    }
    if let Some(before) = query.before_us {
        sql.push(" AND text_message.time_us < ").push_bind(before);
    }
    if let Some(search) = &query.search {
        if search.chars().count() >= TRIGRAM {
            // A phrase, quoted, which the trigram index finds anywhere in a
            // text or a name, ignoring case.
            let phrase = format!("\"{}\"", search.replace('"', "\"\""));
            sql.push(
                " AND text_message.packet_id IN \
                 (SELECT rowid FROM text_message_fts WHERE text_message_fts MATCH ",
            )
            .push_bind(phrase)
            .push(")");
        } else {
            // Too short for the index: literally, in any alphabet's case.
            let pattern = format!("(?i){}", regex::escape(search));
            sql.push(" AND (text_message.text REGEXP ")
                .push_bind(pattern.clone())
                .push(" OR text_message.sender_name REGEXP ")
                .push_bind(pattern)
                .push(")");
        }
    }
    sql.push(" ORDER BY text_message.time_us DESC, text_message.packet_id DESC LIMIT ")
        .push_bind(query.limit);
    sql.build_query_as()
        .fetch_all(pool)
        .await
        .context("listing messages")
}

pub async fn message_channels(pool: &SqlitePool) -> Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT name FROM channel WHERE NOT hidden AND EXISTS \
         (SELECT 1 FROM text_message WHERE text_message.channel_id = channel.id) ORDER BY name",
    )
    .fetch_all(pool)
    .await
    .context("listing the channels with messages")
}

pub async fn summary(pool: &SqlitePool, since_us: i64) -> Result<Summary> {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM node) AS nodes, \
         (SELECT count(*) FROM node LEFT JOIN observer ON observer.node_id = node.id \
           WHERE node.last_advert_us >= ?1 OR observer.last_packet_us >= ?1 \
           OR observer.last_status_us >= ?1) AS active_nodes, \
         (SELECT count(*) FROM observer WHERE last_packet_us >= ?1 OR last_status_us >= ?1) AS observers, \
         (SELECT CAST(coalesce(sum(packets), 0) AS BIGINT) FROM packet_hour WHERE hour_us >= ?1) AS packets, \
         (SELECT CAST(coalesce(sum(sightings), 0) AS BIGINT) FROM packet_hour WHERE hour_us >= ?1) AS sightings, \
         (SELECT count(*) FROM text_message WHERE time_us >= ?1) AS messages",
    )
    .bind(since_us)
    .fetch_one(pool)
    .await
    .context("reading the summary")
}

pub async fn packet_series(
    pool: &SqlitePool,
    since_us: i64,
    bucket_us: i64,
    by_route: bool,
) -> Result<Vec<PeriodCount>> {
    let sql = if by_route {
        "SELECT (hour_us / ?2) * ?2 AS period_us, CAST(route_type AS BIGINT) AS key, \
         CAST(sum(packets) AS BIGINT) AS packets, CAST(sum(sightings) AS BIGINT) AS sightings \
         FROM packet_hour WHERE hour_us >= ?1 GROUP BY 1, 2 ORDER BY 1, 2"
    } else {
        "SELECT (hour_us / ?2) * ?2 AS period_us, CAST(payload_type AS BIGINT) AS key, \
         CAST(sum(packets) AS BIGINT) AS packets, CAST(sum(sightings) AS BIGINT) AS sightings \
         FROM packet_hour WHERE hour_us >= ?1 GROUP BY 1, 2 ORDER BY 1, 2"
    };
    sqlx::query_as(sql)
        .bind(since_us)
        .bind(bucket_us)
        .fetch_all(pool)
        .await
        .context("reading the packets by period")
}

pub async fn message_series(
    pool: &SqlitePool,
    since_us: i64,
    bucket_us: i64,
) -> Result<Vec<MessageCount>> {
    sqlx::query_as(
        "SELECT (text_message.time_us / ?2) * ?2 AS period_us, channel.name AS channel, \
         count(*) AS messages FROM text_message JOIN channel ON channel.id = text_message.channel_id \
         WHERE text_message.time_us >= ?1 AND NOT channel.hidden GROUP BY 1, 2 ORDER BY 1, 2",
    )
    .bind(since_us)
    .bind(bucket_us)
    .fetch_all(pool)
    .await
    .context("reading the messages by period")
}

pub async fn observer_kinds(pool: &SqlitePool, since_us: i64) -> Result<Vec<ObserverKind>> {
    sqlx::query_as(
        "SELECT model, firmware_version AS firmware, region, count(*) AS observers FROM observer \
         WHERE last_packet_us >= ?1 OR last_status_us >= ?1 \
         GROUP BY model, firmware_version, region",
    )
    .bind(since_us)
    .fetch_all(pool)
    .await
    .context("reading the observers by kind")
}

pub async fn path_counts(pool: &SqlitePool, since_us: i64) -> Result<Vec<PathCount>> {
    sqlx::query_as(
        "SELECT CAST(hash_size AS BIGINT) AS hash_size, CAST(hops AS BIGINT) AS hops, \
         CAST(sum(sightings) AS BIGINT) AS sightings FROM path_hour WHERE hour_us >= ?1 \
         GROUP BY 1, 2 ORDER BY 1, 2",
    )
    .bind(since_us)
    .fetch_all(pool)
    .await
    .context("reading the paths by size and hops")
}

pub async fn daily_snapshots(pool: &SqlitePool, days: i64) -> Result<Vec<DailySnapshot>> {
    let mut rows: Vec<DailySnapshot> = sqlx::query_as(
        "SELECT day_us, CAST(node_count AS BIGINT) AS node_count, \
         CAST(observer_count AS BIGINT) AS observer_count, CAST(packet_count AS BIGINT) AS packet_count, \
         CAST(sighting_count AS BIGINT) AS sighting_count, CAST(message_count AS BIGINT) AS message_count \
         FROM daily_snapshot ORDER BY day_us DESC LIMIT ?1",
    )
    .bind(days)
    .fetch_all(pool)
    .await
    .context("reading the daily snapshots")?;
    rows.reverse();
    Ok(rows)
}

pub async fn latest_flood_adverts(
    pool: &SqlitePool,
    public_key: &[u8],
    limit: i64,
) -> Result<Vec<i64>> {
    let flooded = [Route::TransportFlood as i16, Route::Flood as i16];
    sqlx::query_scalar(
        "SELECT id FROM packet \
         WHERE from_node_id = (SELECT id FROM node WHERE public_key = ?1) AND payload_type = ?2 \
         AND route_type IN (?3, ?4) ORDER BY first_seen_us DESC LIMIT ?5",
    )
    .bind(public_key.to_vec())
    .bind(i16::from(meshcore::payload_type::ADVERT))
    .bind(flooded[0])
    .bind(flooded[1])
    .bind(limit)
    .fetch_all(pool)
    .await
    .context("reading a node's latest flooded adverts")
}

pub async fn observer_frequencies(pool: &SqlitePool) -> Result<Vec<f64>> {
    sqlx::query_scalar("SELECT freq_mhz FROM observer WHERE freq_mhz IS NOT NULL")
        .fetch_all(pool)
        .await
        .context("reading the observers' frequencies")
}

pub async fn latest_advert(pool: &SqlitePool, public_key: &[u8]) -> Result<Option<(Vec<u8>, i64)>> {
    sqlx::query_as(
        "SELECT raw, first_seen_us FROM packet \
         WHERE from_node_id = (SELECT id FROM node WHERE public_key = ?1) AND payload_type = ?2 \
         ORDER BY first_seen_us DESC LIMIT 1",
    )
    .bind(public_key.to_vec())
    .bind(i16::from(meshcore::payload_type::ADVERT))
    .fetch_optional(pool)
    .await
    .context("reading a node's latest advert")
}

pub async fn flood_adverts(pool: &SqlitePool, public_key: &[u8], since_us: i64) -> Result<i64> {
    let flooded = [Route::TransportFlood as i16, Route::Flood as i16];
    sqlx::query_scalar(
        "SELECT count(*) FROM packet \
         WHERE from_node_id = (SELECT id FROM node WHERE public_key = ?1) AND payload_type = ?2 \
         AND first_seen_us >= ?3 AND route_type IN (?4, ?5)",
    )
    .bind(public_key.to_vec())
    .bind(i16::from(meshcore::payload_type::ADVERT))
    .bind(since_us)
    .bind(flooded[0])
    .bind(flooded[1])
    .fetch_one(pool)
    .await
    .context("counting a node's flooded adverts")
}

pub async fn node_packet_counts(
    pool: &SqlitePool,
    public_key: &[u8],
    since_us: i64,
    heard: bool,
) -> Result<Vec<HourCount>> {
    const HOUR: i64 = 3_600_000_000;
    let sql = if heard {
        "SELECT (packet_seen.rx_time_us / ?3) * ?3 AS hour_us, \
         CAST(packet.payload_type AS BIGINT) AS payload_type, count(*) AS packets \
         FROM packet_seen JOIN packet ON packet.id = packet_seen.packet_id \
         WHERE packet_seen.observer_id = (SELECT id FROM node WHERE public_key = ?1) \
         AND packet_seen.rx_time_us >= ?2 \
         GROUP BY 1, 2 ORDER BY 1, 2"
    } else {
        "SELECT (packet.first_seen_us / ?3) * ?3 AS hour_us, \
         CAST(packet.payload_type AS BIGINT) AS payload_type, count(*) AS packets \
         FROM packet \
         WHERE packet.from_node_id = (SELECT id FROM node WHERE public_key = ?1) \
         AND packet.first_seen_us >= ?2 \
         GROUP BY 1, 2 ORDER BY 1, 2"
    };
    sqlx::query_as(sql)
        .bind(public_key.to_vec())
        .bind(since_us)
        .bind(HOUR)
        .fetch_all(pool)
        .await
        .context("counting a node's packets by hour")
}
