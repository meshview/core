// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The stats: what the mesh did, from the counts kept by the hour as packets
//! are heard and the figures recorded each day, never from every packet.
//! Each answer is given again for a minute.

use super::error::{ApiError, ErrorBody};
use super::params::Params;
use crate::meshcore::{self, Route};
use crate::state::AppState;
use axum::Json;
use axum::extract::State;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const HOUR_US: i64 = 3_600_000_000;
const DAY_US: i64 = 86_400_000_000;

/// The start of the hour `hours` ago: the periods counted are whole hours.
fn hours_ago(hours: i64) -> i64 {
    (super::now_us() - hours * HOUR_US) / HOUR_US * HOUR_US
}

fn internal(e: anyhow::Error) -> ApiError {
    ApiError::internal("Failed to read the stats", &e)
}

/// `bucket`: `hour`, the default, or `day`, in UTC.
fn bucket(params: &Params) -> Result<(&'static str, i64), ApiError> {
    match params.text("bucket").unwrap_or("hour") {
        "hour" => Ok(("hour", HOUR_US)),
        "day" => Ok(("day", DAY_US)),
        _ => Err(ApiError::bad_request("bucket must be hour or day")),
    }
}

/// Stats summary
///
/// The mesh's figures over the latest hours: the nodes known, those active
/// (that advertised, or observed), the observers active, the packets first
/// heard, the times they were heard, and the messages read.
#[utoipa::path(
    get,
    path = "/stats/summary",
    tag = "stats",
    params(
        ("hours" = Option<i64>, Query, description = "How many of the latest hours, 1 to 168. Default 24."),
    ),
    responses(
        (status = 200, description = "The figures", body = Object, example = json!({
            "hours": 24, "nodes": 412, "active_nodes": 198, "observers": 3,
            "packets": 4124, "sightings": 5310, "messages": 96,
        })),
        (status = 400, description = "`hours` is not an integer", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn summary(
    State(state): State<AppState>,
    params: Params,
) -> Result<Json<Value>, ApiError> {
    let hours = params
        .int("hours", Some(24), Some(1), Some(168))?
        .unwrap_or(24);
    let answer = super::cached(&state, format!("stats/summary?hours={hours}"), || async {
        let s = state
            .db()?
            .summary(hours_ago(hours))
            .await
            .map_err(internal)?;
        Ok(json!({
            "hours": hours,
            "nodes": s.nodes,
            "active_nodes": s.active_nodes,
            "observers": s.observers,
            "packets": s.packets,
            "sightings": s.sightings,
            "messages": s.messages,
        }))
    })
    .await?;
    Ok(Json(answer))
}

/// Packets over time
///
/// The packets first heard, and the times packets were heard, in each hour or
/// UTC day of the latest ones, oldest first, by type or by route; periods with
/// none are left out.
#[utoipa::path(
    get,
    path = "/stats/packets",
    tag = "stats",
    params(
        ("hours" = Option<i64>, Query, description = "How many of the latest hours, 1 to 720. Default 24."),
        ("bucket" = Option<String>, Query, description = "`hour` (the default) or `day`, in UTC."),
        ("by" = Option<String>, Query, description = "`type` (the default) or `route`."),
    ),
    responses(
        (status = 200, description = "The counts, oldest first", body = Object, example = json!({
            "hours": 24, "bucket": "hour", "by": "type",
            "series": [{"period_us": 1796140800000000_i64, "key": "GRP_TXT", "packets": 40, "sightings": 52}],
        })),
        (status = 400, description = "A parameter that is not valid", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn packets(
    State(state): State<AppState>,
    params: Params,
) -> Result<Json<Value>, ApiError> {
    let hours = params
        .int("hours", Some(24), Some(1), Some(720))?
        .unwrap_or(24);
    let (bucket, bucket_us) = bucket(&params)?;
    let by_route = match params.text("by").unwrap_or("type") {
        "type" => false,
        "route" => true,
        _ => return Err(ApiError::bad_request("by must be type or route")),
    };
    let by = if by_route { "route" } else { "type" };
    let key = format!("stats/packets?hours={hours}&bucket={bucket}&by={by}");
    let answer = super::cached(&state, key, || async {
        let rows = state
            .db()?
            .packet_series(hours_ago(hours), bucket_us, by_route)
            .await
            .map_err(internal)?;
        let series: Vec<Value> = rows
            .iter()
            .map(|row| {
                let name = if by_route {
                    Route::from_bits(row.key as u8).name()
                } else {
                    meshcore::payload_type_name(row.key as u8)
                };
                json!({"period_us": row.period_us, "key": name, "packets": row.packets, "sightings": row.sightings})
            })
            .collect();
        Ok(json!({"hours": hours, "bucket": bucket, "by": by, "series": series}))
    })
    .await?;
    Ok(Json(answer))
}

/// Messages over time
///
/// The messages read in each hour or UTC day of the latest ones, oldest first,
/// by channel, but those of the channels hidden; periods with none are left
/// out.
#[utoipa::path(
    get,
    path = "/stats/messages",
    tag = "stats",
    params(
        ("hours" = Option<i64>, Query, description = "How many of the latest hours, 1 to 720. Default 24."),
        ("bucket" = Option<String>, Query, description = "`hour` (the default) or `day`, in UTC."),
    ),
    responses(
        (status = 200, description = "The counts, oldest first", body = Object, example = json!({
            "hours": 24, "bucket": "hour",
            "series": [{"period_us": 1796140800000000_i64, "channel": "Public", "messages": 7}],
        })),
        (status = 400, description = "A parameter that is not valid", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn messages(
    State(state): State<AppState>,
    params: Params,
) -> Result<Json<Value>, ApiError> {
    let hours = params
        .int("hours", Some(24), Some(1), Some(720))?
        .unwrap_or(24);
    let (bucket, bucket_us) = bucket(&params)?;
    let key = format!("stats/messages?hours={hours}&bucket={bucket}");
    let answer = super::cached(&state, key, || async {
        let rows = state
            .db()?
            .message_series(hours_ago(hours), bucket_us)
            .await
            .map_err(internal)?;
        let series: Vec<Value> = rows
            .iter()
            .map(|row| json!({"period_us": row.period_us, "channel": row.channel, "messages": row.messages}))
            .collect();
        Ok(json!({"hours": hours, "bucket": bucket, "series": series}))
    })
    .await?;
    Ok(Json(answer))
}

/// A breakdown, the most first, then by name.
fn ranked(counts: BTreeMap<String, i64>) -> Vec<Value> {
    let mut list: Vec<(String, i64)> = counts.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    list.into_iter()
        .map(|(name, observers)| json!({"name": name, "observers": observers}))
        .collect()
}

/// Observers by kind
///
/// The observers heard from in the latest days, by the model, the firmware
/// and the region they say they have, the most first. What an observer does
/// not say is counted under an empty name.
#[utoipa::path(
    get,
    path = "/stats/observers",
    tag = "stats",
    params(
        ("days" = Option<i64>, Query, description = "How many of the latest days, 1 to 30. Default 7."),
    ),
    responses(
        (status = 200, description = "The breakdowns", body = Object, example = json!({
            "days": 7,
            "models": [{"name": "Heltec_V3", "observers": 2}],
            "firmware": [{"name": "v1.16.0", "observers": 3}],
            "regions": [{"name": "GAL", "observers": 3}],
        })),
        (status = 400, description = "`days` is not an integer", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn observers(
    State(state): State<AppState>,
    params: Params,
) -> Result<Json<Value>, ApiError> {
    let days = params.int("days", Some(7), Some(1), Some(30))?.unwrap_or(7);
    let answer = super::cached(&state, format!("stats/observers?days={days}"), || async {
        let rows = state
            .db()?
            .observer_kinds(super::now_us() - days * DAY_US)
            .await
            .map_err(internal)?;
        let (mut models, mut firmware, mut regions) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        for row in &rows {
            *models
                .entry(row.model.clone().unwrap_or_default())
                .or_insert(0) += row.observers;
            *firmware
                .entry(row.firmware.clone().unwrap_or_default())
                .or_insert(0) += row.observers;
            *regions.entry(row.region.clone()).or_insert(0) += row.observers;
        }
        Ok(json!({
            "days": days,
            "models": ranked(models),
            "firmware": ranked(firmware),
            "regions": ranked(regions),
        }))
    })
    .await?;
    Ok(Json(answer))
}

/// Paths by size
///
/// The times flooded packets were heard in the latest hours, by the size in
/// bytes of the hashes their paths carry, which tells how much of the mesh
/// names its hops by more than a byte, and by how many hops they came after.
#[utoipa::path(
    get,
    path = "/stats/paths",
    tag = "stats",
    params(
        ("hours" = Option<i64>, Query, description = "How many of the latest hours, 1 to 720. Default 24."),
    ),
    responses(
        (status = 200, description = "The breakdowns", body = Object, example = json!({
            "hours": 24,
            "hash_sizes": [{"bytes": 1, "sightings": 376}, {"bytes": 2, "sightings": 879}],
            "hops": [{"hops": 0, "sightings": 62}, {"hops": 1, "sightings": 6}],
        })),
        (status = 400, description = "`hours` is not an integer", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn paths(State(state): State<AppState>, params: Params) -> Result<Json<Value>, ApiError> {
    let hours = params
        .int("hours", Some(24), Some(1), Some(720))?
        .unwrap_or(24);
    let answer = super::cached(&state, format!("stats/paths?hours={hours}"), || async {
        let rows = state.db()?.path_counts(hours_ago(hours)).await.map_err(internal)?;
        let (mut sizes, mut hops) = (BTreeMap::new(), BTreeMap::new());
        for row in &rows {
            *sizes.entry(row.hash_size).or_insert(0) += row.sightings;
            *hops.entry(row.hops).or_insert(0) += row.sightings;
        }
        Ok(json!({
            "hours": hours,
            "hash_sizes": sizes.iter().map(|(bytes, n)| json!({"bytes": bytes, "sightings": n})).collect::<Vec<_>>(),
            "hops": hops.iter().map(|(hops, n)| json!({"hops": hops, "sightings": n})).collect::<Vec<_>>(),
        }))
    })
    .await?;
    Ok(Json(answer))
}

/// Daily snapshots
///
/// The figures recorded each UTC day, oldest first, which outlive the data
/// they were counted from: the nodes and observers active, the packets first
/// heard, the times they were heard and the messages read. A day the writer
/// was not running to record it has none.
#[utoipa::path(
    get,
    path = "/snapshots/daily",
    tag = "stats",
    params(
        ("days" = Option<i64>, Query, description = "How many of the latest snapshots, 1 to 3650. Default 90."),
    ),
    responses(
        (status = 200, description = "The snapshots, oldest first", body = Object, example = json!({
            "snapshots": [{"day_us": 1796083200000000_i64, "nodes": 198, "observers": 3,
                           "packets": 4124, "sightings": 5310, "messages": 96}],
        })),
        (status = 400, description = "`days` is not an integer", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn snapshots(
    State(state): State<AppState>,
    params: Params,
) -> Result<Json<Value>, ApiError> {
    let days = params
        .int("days", Some(90), Some(1), Some(3650))?
        .unwrap_or(90);
    let rows = state.db()?.daily_snapshots(days).await.map_err(internal)?;
    let snapshots: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "day_us": row.day_us,
                "nodes": row.node_count,
                "observers": row.observer_count,
                "packets": row.packet_count,
                "sightings": row.sighting_count,
                "messages": row.message_count,
            })
        })
        .collect();
    Ok(Json(json!({"snapshots": snapshots})))
}
