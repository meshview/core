// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The nodes: every public key heard of, with what its adverts say.

use super::error::{ApiError, ErrorBody};
use super::params::Params;
use crate::db::{NodeListRow, NodeQuery, NodeSort};
use crate::meshcore::{self, to_hex};
use crate::state::AppState;
use axum::Json;
use axum::extract::{Path, State};
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 5000;
/// The most keys in one request: 65 bytes each in the address, a hundred
/// fit in the 8 KiB a request line may take behind nginx as it comes; more
/// and a proxy in front closes the connection.
const MAX_KEYS: usize = 100;
const MICROS_PER_DAY: i64 = 86_400 * 1_000_000;

/// A node type's code, from its name.
fn node_type_code(name: &str) -> Option<i64> {
    (0..=0x0F)
        .find(|&code| meshcore::node_type_name(code).eq_ignore_ascii_case(name.trim()))
        .map(i64::from)
}

/// A node in a list.
// Only for the reference: the answer is built field by field.
#[derive(ToSchema)]
#[schema(as = Node)]
#[allow(dead_code)]
pub struct NodeDoc {
    /// Its public key, in hexadecimal: what it is known by.
    #[schema(example = "c14f3cad0a6c0356d5b83f9704496bdc0a6c0356d5b83f9704496bdc12345678")]
    public_key: String,
    /// Its name, as its last advert taken says, or, an observer whose advert
    /// has not been heard, as it says itself; null until one of them does.
    #[schema(example = "Pastoriza")]
    name: Option<String>,
    /// What it is, as its advert says: `chat`, `repeater`, `room`, `sensor` or `none`.
    #[schema(example = "repeater")]
    r#type: Option<String>,
    /// Its position, in degrees, as its advert says, or, failing that, an
    /// observer's as it says itself.
    #[schema(example = 43.29913)]
    lat: Option<f64>,
    #[schema(example = -7.340096)]
    lon: Option<f64>,
    /// Whether it publishes what it hears.
    is_observer: bool,
    /// When it was first heard of, in microseconds.
    first_seen_us: i64,
    /// When it was last heard of: its last advert taken or, an observer, what
    /// it last published.
    last_seen_us: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Nodes {
    /// The nodes of this page.
    #[schema(value_type = Vec<NodeDoc>)]
    pub nodes: Vec<Value>,
    /// How many match, in all pages.
    pub total: i64,
}

fn listed(row: &NodeListRow) -> Value {
    json!({
        "public_key": to_hex(&row.public_key),
        "name": row.name,
        "type": row.node_type.map(|code| meshcore::node_type_name(code as u8)),
        "lat": row.lat,
        "lon": row.lon,
        "is_observer": row.is_observer != 0,
        "first_seen_us": row.first_seen_us,
        "last_seen_us": row.last_seen_us,
    })
}

/// Nodes
///
/// The nodes, a page at a time, and how many match in all. A node is a
/// public key heard of: in an advert whose signature holds, or as an observer.
///
/// `search` looks for a piece of the name, in any case, or the start of the
/// public key, in hexadecimal.
#[utoipa::path(
    get,
    path = "/nodes",
    tag = "nodes",
    params(
        ("days_active" = Option<i64>, Query, description = "Only nodes heard of in the last this many days."),
        ("type" = Option<String>, Query, description = "Only nodes of this type: `chat`, `repeater`, `room`, `sensor` or `none`."),
        ("search" = Option<String>, Query, description = "Only nodes whose name has this in it, in any case, or whose public key starts with it, in hexadecimal."),
        ("keys" = Option<String>, Query, description = "Only these nodes, by public key in hexadecimal, separated by commas; up to 100."),
        ("sort" = Option<String>, Query, description = "The order: `name`, `type`, `lat`, `lon`, `is_observer`, `last_seen_us` or `public_key`, with a `-` before it for the other way. Default `name`."),
        ("limit" = Option<i64>, Query, description = "Up to this many, 1 to 5000. Default 50."),
        ("offset" = Option<i64>, Query, description = "After skipping this many."),
    ),
    responses(
        (status = 200, description = "The nodes", body = Nodes),
        (status = 400, description = "A parameter that is not valid", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn nodes(State(state): State<AppState>, params: Params) -> Result<Json<Nodes>, ApiError> {
    let days = params.int("days_active", None, Some(1), Some(3650))?;
    let node_type = match params.text("type") {
        None => None,
        Some(name) => Some(
            node_type_code(name)
                .ok_or_else(|| ApiError::bad_request(format!("Unknown node type: {name}")))?,
        ),
    };
    let keys = match params.text("keys") {
        None => None,
        Some(text) => {
            let keys: Option<Vec<Vec<u8>>> = text
                .split(',')
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .map(meshcore::from_hex)
                .collect();
            let keys = keys.ok_or_else(|| ApiError::bad_request("keys must be in hexadecimal"))?;
            if keys.len() > MAX_KEYS {
                return Err(ApiError::bad_request("Up to 100 keys at a time"));
            }
            Some(keys)
        }
    };
    let (sort, descending) = match params.text("sort") {
        None => (NodeSort::Name, false),
        Some(text) => {
            let (descending, name) = match text.strip_prefix('-') {
                Some(name) => (true, name),
                None => (false, text),
            };
            let sort = NodeSort::from_name(name)
                .ok_or_else(|| ApiError::bad_request(format!("Unknown order: {name}")))?;
            (sort, descending)
        }
    };
    let limit = params
        .int("limit", Some(DEFAULT_LIMIT), Some(1), Some(MAX_LIMIT))?
        .unwrap_or(DEFAULT_LIMIT);
    let offset = params.int("offset", Some(0), Some(0), None)?.unwrap_or(0);

    let since_us = days.map(|days| super::now_us() - days * MICROS_PER_DAY);
    let db = state.db()?;
    let (total, rows) = db
        .node_list(&NodeQuery {
            since_us,
            node_type,
            search: params
                .text("search")
                .map(|text| text.chars().take(100).collect()),
            keys,
            sort,
            descending,
            limit,
            offset,
        })
        .await
        .map_err(|e| ApiError::internal("Failed to fetch nodes", &e))?;
    Ok(Json(Nodes {
        nodes: rows.iter().map(listed).collect(),
        total,
    }))
}

/// Node facets
///
/// How many nodes there are of each type, among those heard of in the last
/// `days_active` days, or of all: what the node list's filter offers.
#[utoipa::path(
    get,
    path = "/nodes/facets",
    tag = "nodes",
    params(
        ("days_active" = Option<i64>, Query, description = "Only nodes heard of in the last this many days."),
    ),
    responses(
        (status = 200, description = "The counts, by type", body = Object, example = json!({
            "facets": {"type": [{"value": "repeater", "count": 17}, {"value": "chat", "count": 3}]},
        })),
        (status = 400, description = "A parameter that is not valid", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn facets(
    State(state): State<AppState>,
    params: Params,
) -> Result<Json<Value>, ApiError> {
    let days = params.int("days_active", None, Some(1), Some(3650))?;
    let since_us = days.map(|days| super::now_us() - days * MICROS_PER_DAY);
    let counts = state
        .db()?
        .node_types(since_us)
        .await
        .map_err(|e| ApiError::internal("Failed to count nodes", &e))?;
    let types: Vec<Value> = counts
        .into_iter()
        .filter_map(|(code, count)| {
            code.map(|code| json!({"value": meshcore::node_type_name(code as u8), "count": count}))
        })
        .collect();
    Ok(Json(json!({"facets": {"type": types}})))
}

/// Node
///
/// One node, by its public key in hexadecimal: what its adverts say, and, an
/// observer, what it says of itself, and how much it sent and heard in the
/// latest 24 hours.
#[utoipa::path(
    get,
    path = "/nodes/{key}",
    tag = "nodes",
    params(("key" = String, Path, description = "The node's public key, in hexadecimal.")),
    responses(
        (status = 200, description = "The node", body = Object),
        (status = 404, description = "No such node", body = ErrorBody),
        (status = 500, description = "It could not be read", body = ErrorBody),
    )
)]
pub async fn node(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let key = path_key(&key)?;
    let db = state.db()?;
    let failed = |e| ApiError::internal("Failed to fetch the node", &e);
    let node = db
        .node(&key)
        .await
        .map_err(failed)?
        .ok_or_else(|| ApiError::not_found("No such node"))?;
    let (sent_24h, heard_24h) = db
        .node_counts(&key, super::now_us() - MICROS_PER_DAY)
        .await
        .map_err(failed)?;
    let observer = (node.is_observer != 0).then(|| {
        json!({
            "name": node.observer_name,
            "region": node.region,
            "lat": node.observer_lat,
            "lon": node.observer_lon,
            "model": node.model,
            "firmware_version": node.firmware_version,
            "client_version": node.client_version,
            "radio": node.freq_mhz.map(|freq| json!({
                "freq_mhz": freq,
                "bw_khz": node.bw_khz,
                "sf": node.sf,
                "cr": node.cr,
            })),
            "repeat": node.repeat,
            "last_status_us": node.last_status_us,
            "last_packet_us": node.last_packet_us,
            "offline_us": node.offline_us,
            "heard_24h": heard_24h,
        })
    });
    let last_seen_us = [
        node.last_advert_us,
        node.last_status_us,
        node.last_packet_us,
    ]
    .into_iter()
    .flatten()
    .max();
    Ok(Json(json!({
        "public_key": to_hex(&node.public_key),
        "name": node.name,
        "type": node.node_type.map(|code| meshcore::node_type_name(code as u8)),
        "lat": node.lat,
        "lon": node.lon,
        "first_seen_us": node.first_seen_us,
        "last_advert_us": node.last_advert_us,
        "last_seen_us": last_seen_us,
        "adverts_24h": sent_24h,
        "observer": observer,
    })))
}

/// The public key in a path, or a 404.
pub(super) fn path_key(key: &str) -> Result<Vec<u8>, ApiError> {
    meshcore::from_hex(key)
        .filter(|key| key.len() == meshcore::PUBLIC_KEY_SIZE)
        .ok_or_else(|| ApiError::not_found("No such node"))
}

/// `since`, in microseconds, no earlier than 30 days ago, which is also the
/// default: the charts show no further back.
fn chart_since(params: &Params) -> Result<i64, ApiError> {
    let earliest = super::now_us() - 30 * MICROS_PER_DAY;
    Ok(params
        .int("since", None, Some(0), None)?
        .map_or(earliest, |since| since.max(earliest)))
}

/// Observer statistics
///
/// What an observer said of itself over time, oldest first, a sample every
/// so often: its battery, its noise floor, and its counters since it started,
/// which go back to nothing when it restarts. None for a node that is not an
/// observer.
#[utoipa::path(
    get,
    path = "/nodes/{key}/stats",
    tag = "nodes",
    params(
        ("key" = String, Path, description = "The node's public key, in hexadecimal."),
        ("since" = Option<i64>, Query, description = "Only samples from this time, in microseconds since the epoch; no earlier than 30 days ago, which is also the default."),
    ),
    responses(
        (status = 200, description = "The samples, maybe none", body = Object, example = json!({
            "stats": [{"time_us": 1796135660349678_i64, "uptime_secs": 3075547, "battery_mv": 4174,
                       "noise_floor": -115, "tx_air_secs": 0, "rx_air_secs": 55824, "recv_errors": 19767}],
        })),
        (status = 400, description = "`since` is not an integer", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn stats(
    State(state): State<AppState>,
    Path(key): Path<String>,
    params: Params,
) -> Result<Json<Value>, ApiError> {
    let key = path_key(&key)?;
    let since = chart_since(&params)?;
    let rows = state
        .db()?
        .observer_stats(&key, since)
        .await
        .map_err(|e| ApiError::internal("Failed to fetch the statistics", &e))?;
    let stats: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "time_us": row.time_us,
                "uptime_secs": row.uptime_secs,
                "battery_mv": row.battery_mv,
                "noise_floor": row.noise_floor,
                "tx_air_secs": row.tx_air_secs,
                "rx_air_secs": row.rx_air_secs,
                "recv_errors": row.recv_errors,
            })
        })
        .collect();
    Ok(Json(json!({"stats": stats})))
}

/// Node packet counts
///
/// How many packets of each type a node sent, or with `heard`, as an
/// observer heard, in each hour, oldest first; hours with none are left out.
/// What a node is proven to have sent are its adverts.
#[utoipa::path(
    get,
    path = "/nodes/{key}/packet_counts",
    tag = "nodes",
    params(
        ("key" = String, Path, description = "The node's public key, in hexadecimal."),
        ("since" = Option<i64>, Query, description = "Only packets from this time, in microseconds since the epoch; no earlier than 30 days ago, which is also the default."),
        ("heard" = Option<bool>, Query, description = "The packets it heard, as an observer, rather than those it sent."),
    ),
    responses(
        (status = 200, description = "The counts, maybe none", body = Object, example = json!({
            "counts": [{"hour_us": 1796133600000000_i64, "type": "ADVERT", "packets": 2}],
        })),
        (status = 400, description = "A parameter that is not valid", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn packet_counts(
    State(state): State<AppState>,
    Path(key): Path<String>,
    params: Params,
) -> Result<Json<Value>, ApiError> {
    let key = path_key(&key)?;
    let since = chart_since(&params)?;
    let heard = params.bool("heard")?.unwrap_or(false);
    let rows = state
        .db()?
        .node_packet_counts(&key, since, heard)
        .await
        .map_err(|e| ApiError::internal("Failed to count the packets", &e))?;
    let counts: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "hour_us": row.hour_us,
                "type": meshcore::payload_type_name(row.payload_type as u8),
                "packets": row.packets,
            })
        })
        .collect();
    Ok(Json(json!({"counts": counts})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_are_known_by_name() {
        assert_eq!(node_type_code("Repeater"), Some(2));
        assert_eq!(node_type_code("chat"), Some(1));
        assert_eq!(node_type_code("router"), None);
    }
}
