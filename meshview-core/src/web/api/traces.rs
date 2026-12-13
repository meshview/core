// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! A trace, whole: every hop of it that was heard, as one route.

use super::AppState;
use super::error::{ApiError, ErrorBody};
use super::packets::{node, packet_id, parse_packet_id};
use crate::db::{PacketQuery, PacketRow};
use crate::meshcore::{self, Clear, Packet, payload_type, to_hex};
use axum::Json;
use axum::extract::{Path, State};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// How far from a trace's packet the others of the same trace are looked for.
/// A hop takes seconds; a trace sent again is sent with another tag.
const NEAR_US: i64 = 5 * 60 * 1_000_000;

/// The most packets of other traces read around one: each hop of a trace is
/// one, and a route is no longer than a path.
const NEAR_LIMIT: i64 = 1000;

/// What a packet says when it is a trace: its tag, its route, and the
/// signal of each hop so far, which it carries where others carry a path.
fn trace_of(row: &PacketRow) -> Option<(u32, Vec<Vec<u8>>, Vec<u8>)> {
    let packet = Packet::parse(&row.raw).ok()?;
    if packet.payload_type() != payload_type::TRACE {
        return None;
    }
    match meshcore::clear(packet.payload_type(), packet.payload) {
        Clear::Trace { tag, hashes, .. } => Some((tag, hashes, packet.path.to_vec())),
        _ => None,
    }
}

/// Trace
///
/// A trace, as far as it was heard. Each hop of a trace goes out as a packet
/// of its own, all with the same tag and the route to follow; each adds to
/// the path the signal it heard the trace with. Given any of its packets:
/// all of them that were heard, its route with the nodes each hop may stand
/// for, and the signal each hop heard it with, as far as it is known.
///
/// Who sent the trace is not known: no trace says it.
#[utoipa::path(
    get,
    path = "/traces/{id}",
    tag = "packets",
    params(("id" = String, Path, description = "The id of any packet of the trace, in hexadecimal.")),
    responses(
        (status = 200, description = "The trace", body = Object),
        (status = 404, description = "No such trace", body = ErrorBody),
        (status = 500, description = "It could not be read", body = ErrorBody),
    )
)]
pub async fn trace(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let not_found = || ApiError::not_found("No such trace");
    let id = parse_packet_id(&id).ok_or_else(not_found)?;
    let db = state.db()?;
    let failed = |e| ApiError::internal("Failed to fetch the trace", &e);
    let row = db.packet(id).await.map_err(failed)?.ok_or_else(not_found)?;
    // A route longer than a path can grow is no route a repeater follows.
    let (tag, route, _) = trace_of(&row)
        .filter(|(_, route, _)| route.len() <= meshcore::MAX_PATH)
        .ok_or_else(not_found)?;

    // The others of the same trace: the same tag and the same route, heard
    // about the same time.
    let near = db
        .packets(&PacketQuery {
            limit: NEAR_LIMIT,
            before_us: Some(row.first_seen_us + NEAR_US),
            after_us: Some(row.first_seen_us - NEAR_US),
            payload_type: Some(i64::from(payload_type::TRACE)),
            observer_key: None,
            from_key: None,
        })
        .await
        .map_err(failed)?;
    let mut packets: Vec<(usize, &PacketRow, Vec<u8>)> = near
        .iter()
        .chain(std::iter::once(&row))
        .filter_map(|other| {
            let (other_tag, other_route, path) = trace_of(other)?;
            (other_tag == tag && other_route == route).then_some((path.len(), other, path))
        })
        .collect();
    packets.sort_by_key(|(hops, other, _)| (*hops, other.first_seen_us));
    packets.dedup_by_key(|(_, other, _)| other.id);

    // Each hop's signal, from the packet that came furthest: the others carry
    // the same, as far as they came.
    let snr: Vec<f64> = packets
        .last()
        .map(|(_, _, path)| path.iter().map(|&b| f64::from(b as i8) / 4.0).collect())
        .unwrap_or_default();

    let mut nodes: BTreeMap<&[u8], Vec<Value>> = BTreeMap::new();
    for hop in &route {
        if !nodes.contains_key(&hop[..]) {
            let found = db.nodes_with_prefix(hop).await.map_err(failed)?;
            nodes.insert(hop, found.iter().map(node).collect());
        }
    }

    Ok(Json(json!({
        "id": packet_id(row.id),
        "tag": format!("{tag:08x}"),
        "route": route
            .iter()
            .map(|hop| json!({"hash": to_hex(hop), "nodes": nodes[&hop[..]]}))
            .collect::<Vec<_>>(),
        "snr": snr,
        "packets": packets
            .iter()
            .map(|(hops, other, _)| json!({
                "id": packet_id(other.id),
                "first_seen_us": other.first_seen_us,
                "hops": hops,
            }))
            .collect::<Vec<_>>(),
    })))
}
