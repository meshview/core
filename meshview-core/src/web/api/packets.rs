// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The packets, latest first, and each one with every time it was heard.
//!
//! What a packet is and says is read from its bytes here, as the firmware
//! reads them, every time it is asked for: the database keeps the packet as it
//! was on the air, and a better reading of it needs no migration.

use super::error::{ApiError, ErrorBody};
use super::params::Params;
use crate::db::{NodeRow, PacketQuery, PacketRow, Reader, Sighting};
use crate::meshcore::{self, Clear, Packet, node_type, payload_type, to_hex};
use crate::state::AppState;
use axum::Json;
use axum::extract::{Path, State};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use utoipa::ToSchema;

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 1000;

/// A packet's id as it is shown: its hash, in hexadecimal, as observers write
/// it. Not a number, which JavaScript cannot hold whole.
pub fn packet_id(id: i64) -> String {
    format!("{:016X}", id as u64)
}

/// A packet id back, from its hexadecimal.
pub(crate) fn parse_packet_id(text: &str) -> Option<i64> {
    let text = text.trim();
    (text.len() == 16)
        .then(|| u64::from_str_radix(text, 16).ok())
        .flatten()
        .map(|id| id as i64)
}

/// A packet in a list.
// Only for the reference: the answer is built field by field.
#[derive(ToSchema)]
#[schema(as = Packet)]
#[allow(dead_code)]
pub struct PacketDoc {
    /// Its id: the firmware's hash of it, in hexadecimal. The same for every
    /// copy of it, whatever path it came by.
    #[schema(example = "D66E5D1128028185")]
    id: String,
    /// When it was first heard, in microseconds.
    #[schema(example = 1796117254000000_i64)]
    first_seen_us: i64,
    /// Its payload type, as the firmware names it: `ADVERT`, `GRP_TXT`,
    /// `TXT_MSG`, `REQ`, `RESPONSE`, `ACK`, `PATH`, `TRACE`, `ANON_REQ`...
    #[schema(example = "GRP_TXT")]
    r#type: String,
    /// How it travels: `FLOOD`, `DIRECT`, `TRANSPORT_FLOOD` or
    /// `TRANSPORT_DIRECT`.
    #[schema(example = "FLOOD")]
    route: String,
    /// Its size on the air, in bytes.
    #[schema(example = 72)]
    size: i64,
    /// How many times it was heard, in all.
    #[schema(example = 3)]
    heard: i64,
    /// By how many observers.
    #[schema(example = 2)]
    observers: i64,
    /// Of a flood, the fewest hops it was heard after. Of a direct packet,
    /// whose path is the way still to go, the hops it had left when first
    /// heard, which is the most of its route that was heard.
    #[schema(example = 4)]
    hops: Option<i64>,
    /// The best signal it was heard with, in dB, when an observer said.
    #[schema(example = 11.2)]
    best_snr: Option<f64>,
    /// What can be read of it without keys, and with the channels read; see
    /// the packet's own answer.
    #[schema(value_type = Object)]
    decoded: Value,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Packets {
    /// The packets, latest first.
    #[schema(value_type = Vec<PacketDoc>)]
    pub packets: Vec<Value>,
    /// The time of the latest of them, when there are any: `since` for the
    /// next poll.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_time_us: Option<i64>,
    /// When the page is full, the time of the oldest: `before` for the next
    /// page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_before: Option<i64>,
}

/// Packets
///
/// The latest packets, latest first, each with how often and how well it was
/// heard and what can be read of it.
///
/// Pages of up to `limit`; older ones by passing `next_before` as `before`.
/// To follow new packets, poll with `since` set to the `latest_time_us` of the
/// previous answer.
#[utoipa::path(
    get,
    path = "/packets",
    tag = "packets",
    params(
        ("limit" = Option<i64>, Query, description = "Up to this many, 1 to 1000. Default 50."),
        ("before" = Option<i64>, Query, description = "Only packets first heard before this time, in microseconds: the page cursor."),
        ("since" = Option<i64>, Query, description = "Only packets first heard after this time, in microseconds."),
        ("type" = Option<String>, Query, description = "Only packets of this payload type, by its name, such as `ADVERT`, or its number."),
        ("observer" = Option<String>, Query, description = "Only packets this observer heard, by its public key in hexadecimal."),
        ("from" = Option<String>, Query, description = "Only packets this node is proven to have sent, by its public key in hexadecimal: its adverts."),
    ),
    responses(
        (status = 200, description = "The packets", body = Packets),
        (status = 400, description = "A parameter that is not valid", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn packets(
    State(state): State<AppState>,
    params: Params,
) -> Result<Json<Packets>, ApiError> {
    let limit = params
        .int("limit", Some(DEFAULT_LIMIT), Some(1), Some(MAX_LIMIT))?
        .unwrap_or(DEFAULT_LIMIT);
    let before_us = params.int("before", None, Some(0), None)?;
    let after_us = params.int("since", None, Some(0), None)?;
    let payload_type = match params.text("type") {
        None => None,
        Some(text) => Some(i64::from(meshcore::payload_type_code(text).ok_or_else(
            || ApiError::bad_request(format!("Unknown packet type: {text}")),
        )?)),
    };
    let key = |name: &str| match params.text(name) {
        None => Ok(None),
        Some(text) => meshcore::from_hex(text)
            .filter(|key| key.len() == meshcore::PUBLIC_KEY_SIZE)
            .map(Some)
            .ok_or_else(|| ApiError::bad_request(format!("{name} must be a public key in hex"))),
    };
    let observer_key = key("observer")?;
    let from_key = key("from")?;

    let db = state.db()?;
    let failed = |e| ApiError::internal("Failed to fetch packets", &e);
    let rows = db
        .packets(&PacketQuery {
            limit,
            before_us,
            after_us,
            payload_type,
            observer_key,
            from_key,
        })
        .await
        .map_err(failed)?;
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let sightings = db.sightings_of(&ids).await.map_err(failed)?;
    let mut by_packet: HashMap<i64, Vec<Sighting>> = HashMap::new();
    for sighting in sightings {
        by_packet
            .entry(sighting.packet_id)
            .or_default()
            .push(sighting);
    }

    let next_before = (rows.len() as i64 == limit)
        .then(|| rows.last().map(|row| row.first_seen_us))
        .flatten();
    let latest_time_us = rows.first().map(|row| row.first_seen_us);
    let mut packets: Vec<Value> = rows
        .iter()
        .map(|row| listed(row, by_packet.get(&row.id).map_or(&[][..], Vec::as_slice)))
        .collect();
    name_discovered(db, &mut packets).await.map_err(failed)?;
    Ok(Json(Packets {
        packets,
        latest_time_us,
        next_before,
    }))
}

/// The names of the nodes that answered a discovery with their whole key, of
/// those known, all in one query. The answer is not signed, so it makes no
/// node and proves nothing sent: it only names the node it says.
async fn name_discovered(db: &Reader, packets: &mut [Value]) -> anyhow::Result<()> {
    let key_of = |packet: &Value| {
        let decoded = &packet["decoded"];
        (decoded["discover"] == "response")
            .then(|| decoded["node"]["public_key"].as_str())
            .flatten()
            .and_then(meshcore::from_hex)
            .filter(|key| key.len() == meshcore::PUBLIC_KEY_SIZE)
    };
    let keys: Vec<Vec<u8>> = packets.iter().filter_map(key_of).collect();
    if keys.is_empty() {
        return Ok(());
    }
    let names: HashMap<Vec<u8>, String> = db
        .nodes_by_key(&keys)
        .await?
        .into_iter()
        .filter_map(|node| Some((node.public_key, node.name?)))
        .collect();
    for packet in packets.iter_mut() {
        if let Some(name) = key_of(packet).and_then(|key| names.get(&key)) {
            packet["decoded"]["node"]["name"] = json!(name);
        }
    }
    Ok(())
}

/// A packet in a list.
fn listed(row: &PacketRow, sightings: &[Sighting]) -> Value {
    let packet = Packet::parse(&row.raw).ok();
    let mut observers: Vec<&[u8]> = sightings.iter().map(|s| &s.observer_key[..]).collect();
    observers.sort();
    observers.dedup();
    let hops_of = |s: &Sighting| s.path.len() as i64 / s.path_hash_size.max(1);
    let direct = packet.as_ref().is_some_and(|p| !p.route().is_flood());
    // Sightings come earliest first.
    let hops = if direct {
        sightings.first().map(hops_of)
    } else {
        sightings.iter().map(hops_of).min()
    };
    let best_snr = sightings
        .iter()
        .filter_map(|s| s.snr)
        .fold(None, |best: Option<f64>, snr| {
            Some(best.map_or(snr, |b| b.max(snr)))
        });
    json!({
        "id": packet_id(row.id),
        "first_seen_us": row.first_seen_us,
        "type": meshcore::payload_type_name(row.payload_type as u8),
        "route": packet.as_ref().map_or("UNKNOWN", |p| p.route().name()),
        "size": row.raw.len(),
        "heard": sightings.len(),
        "observers": observers.len(),
        "hops": if packet.as_ref().is_some_and(|p| p.payload_type() == payload_type::TRACE) {
            None
        } else {
            hops
        },
        "best_snr": best_snr,
        "decoded": packet.as_ref().map_or(Value::Null, |p| decoded(p, row)),
    })
}

/// What can be read of a packet: what travels in the clear, an advert whole,
/// and a channel's message when it was read.
fn decoded(packet: &Packet, row: &PacketRow) -> Value {
    let code = packet.payload_type();
    if code == payload_type::ADVERT {
        return match meshcore::advert(packet.payload) {
            Ok(advert) => json!({
                "node": {
                    "public_key": to_hex(&advert.public_key),
                    "name": advert.name,
                    "type": meshcore::node_type_name(advert.node_type),
                    "lat": advert.position.map(|(lat, _)| lat),
                    "lon": advert.position.map(|(_, lon)| lon),
                },
                "timestamp": advert.timestamp,
                "verified": true,
            }),
            Err(e) => json!({"verified": false, "error": e.to_string()}),
        };
    }
    match meshcore::clear(code, packet.payload) {
        Clear::Direct { dest, src } => json!({
            "dest_hash": format!("{dest:02x}"),
            "src_hash": format!("{src:02x}"),
        }),
        Clear::Anonymous { dest, sender } => json!({
            "dest_hash": format!("{dest:02x}"),
            "sender": to_hex(&sender),
        }),
        Clear::Ack { crc } => json!({"crc": format!("{crc:08x}")}),
        Clear::Group { channel } => match &row.text {
            Some(text) => json!({
                "channel_hash": format!("{channel:02x}"),
                "channel": row.channel,
                "sender": row.sender_name,
                "text": text,
            }),
            None => json!({"channel_hash": format!("{channel:02x}")}),
        },
        Clear::Trace { tag, flags, hashes } => json!({
            "tag": format!("{tag:08x}"),
            "flags": flags,
            "route": hashes.iter().map(|hash| to_hex(hash)).collect::<Vec<_>>(),
            // Each hop so far puts its signal where a flood puts its hash.
            "snr": packet.path.iter().map(|&b| f64::from(b as i8) / 4.0).collect::<Vec<_>>(),
        }),
        Clear::DiscoverRequest {
            types,
            prefix_only,
            tag,
            since,
        } => json!({
            "discover": "request",
            "tag": format!("{tag:08x}"),
            "types": asked_types(types),
            "prefix_only": prefix_only,
            "since": (since > 0).then_some(since),
        }),
        Clear::DiscoverResponse {
            node_type,
            snr,
            tag,
            key,
        } => json!({
            "discover": "response",
            "tag": format!("{tag:08x}"),
            "node": {
                "public_key": to_hex(&key),
                "type": meshcore::node_type_name(node_type),
            },
            "snr": f64::from(snr) / 4.0,
        }),
        Clear::Control { kind } => json!({"kind": format!("{kind:02x}")}),
        Clear::Opaque => json!({}),
    }
}

/// The node types a discovery asks for, by name, from its bit for each.
fn asked_types(bits: u8) -> Vec<&'static str> {
    let codes = [
        node_type::CHAT,
        node_type::REPEATER,
        node_type::ROOM,
        node_type::SENSOR,
    ];
    codes
        .into_iter()
        .filter(|code| bits & (1 << code) != 0)
        .map(meshcore::node_type_name)
        .collect()
}

/// A node, as an answer names it.
pub(crate) fn node(node: &NodeRow) -> Value {
    json!({
        "public_key": to_hex(&node.public_key),
        "name": node.name,
        "type": node.node_type.map(|code| meshcore::node_type_name(code as u8)),
        "lat": node.lat,
        "lon": node.lon,
        "last_advert_us": node.last_advert_us,
    })
}

/// Packet
///
/// One packet, with every time it was heard: by which observer, when, along
/// which path and with what signal. Each hop of a path is the prefix of a
/// repeater's public key, as the packet carries it, with the nodes it may
/// stand for: one when it is known for sure, several when a prefix is shared,
/// none when no node with it has been heard of.
///
/// A trace's path is not hops but the signal of each hop so far, as the
/// firmware puts it there.
#[utoipa::path(
    get,
    path = "/packets/{id}",
    tag = "packets",
    params(("id" = String, Path, description = "The packet's id, in hexadecimal.")),
    responses(
        (status = 200, description = "The packet", body = Object),
        (status = 404, description = "No such packet", body = ErrorBody),
        (status = 500, description = "It could not be read", body = ErrorBody),
    )
)]
pub async fn packet(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = parse_packet_id(&id).ok_or_else(|| ApiError::not_found("No such packet"))?;
    let db = state.db()?;
    let failed = |e| ApiError::internal("Failed to fetch the packet", &e);
    let row = db
        .packet(id)
        .await
        .map_err(failed)?
        .ok_or_else(|| ApiError::not_found("No such packet"))?;
    let sightings = db.sightings_of(&[id]).await.map_err(failed)?;
    let parsed = Packet::parse(&row.raw).ok();
    let trace = parsed
        .as_ref()
        .is_some_and(|p| p.payload_type() == payload_type::TRACE);

    // Each prefix once, whatever the sightings it is in.
    let mut prefixes: BTreeMap<Vec<u8>, Vec<Value>> = BTreeMap::new();
    if !trace {
        for sighting in &sightings {
            let size = sighting.path_hash_size.max(1) as usize;
            for hop in sighting.path.chunks(size) {
                prefixes.entry(hop.to_vec()).or_default();
            }
        }
    }
    for (prefix, nodes) in &mut prefixes {
        *nodes = db
            .nodes_with_prefix(prefix)
            .await
            .map_err(failed)?
            .iter()
            .map(node)
            .collect();
    }

    let mut answer = listed(&row, &sightings);
    name_discovered(db, std::slice::from_mut(&mut answer))
        .await
        .map_err(failed)?;
    answer["raw"] = json!(to_hex(&row.raw));
    if let Some(packet) = &parsed {
        answer["version"] = json!(packet.payload_version());
        answer["transport_codes"] = json!(packet.transport_codes);
    }
    answer["sightings"] = sightings
        .iter()
        .map(|sighting| {
            let size = sighting.path_hash_size.max(1) as usize;
            let path: Vec<Value> = if trace {
                Vec::new()
            } else {
                sighting
                    .path
                    .chunks(size)
                    .map(|hop| json!({"hash": to_hex(hop), "nodes": prefixes[hop]}))
                    .collect()
            };
            json!({
                "observer": {
                    "public_key": to_hex(&sighting.observer_key),
                    "name": sighting.observer_name,
                    "lat": sighting.observer_lat,
                    "lon": sighting.observer_lon,
                },
                "rx_time_us": sighting.rx_time_us,
                "hash_size": size,
                "hops": sighting.path.len() / size,
                "path": path,
                "snr": sighting.snr,
                "rssi": sighting.rssi,
                "score": sighting.score,
            })
        })
        .collect();
    Ok(Json(answer))
}

/// Packet count
///
/// How many packets were first heard since a time: a range of the index on
/// that time, however big the database.
#[utoipa::path(
    get,
    path = "/packets/count",
    tag = "packets",
    params(
        ("since" = Option<i64>, Query, description = "Only packets first heard from this time, in microseconds since the epoch. Default: a day ago."),
    ),
    responses(
        (status = 200, description = "The count", body = Object, example = json!({"packets": 4124})),
        (status = 400, description = "`since` is not an integer", body = ErrorBody),
        (status = 500, description = "They could not be counted", body = ErrorBody),
    )
)]
pub async fn count(State(state): State<AppState>, params: Params) -> Result<Json<Value>, ApiError> {
    let since = params
        .int("since", None, Some(0), None)?
        .unwrap_or_else(|| super::now_us() - 86_400_000_000);
    let packets = state
        .db()?
        .packet_count(since)
        .await
        .map_err(|e| ApiError::internal("Failed to count the packets", &e))?;
    Ok(Json(json!({"packets": packets})))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sighting(path: &[u8], rx_time_us: i64) -> Sighting {
        Sighting {
            packet_id: 1,
            observer_key: vec![1; 32],
            observer_name: None,
            observer_lat: None,
            observer_lon: None,
            rx_time_us,
            path: path.to_vec(),
            path_hash_size: 2,
            snr: None,
            rssi: None,
            score: None,
        }
    }

    fn row(raw: &[u8]) -> PacketRow {
        PacketRow {
            id: 1,
            payload_type: 0,
            route_type: i64::from(raw[0] & 3),
            raw: raw.to_vec(),
            first_seen_us: 0,
            channel: None,
            sender_name: None,
            text: None,
        }
    }

    /// Heard at Pastoriza on 2026-12-01: a direct request sent towards C14F,
    /// then forwarded by it with nothing left to go.
    #[test]
    fn a_direct_packet_counts_the_hops_it_had_left() {
        let raw = meshcore::from_hex("0241C14F3CADC63938AA2BF74CD3976B6DE3BC9D").unwrap();
        let heard = [sighting(&[0xC1, 0x4F], 1), sighting(&[], 2)];
        assert_eq!(listed(&row(&raw), &heard)["hops"], 1);

        // A flood counts the fewest it was heard after.
        let mut flood = raw.clone();
        flood[0] = 0x01;
        assert_eq!(listed(&row(&flood), &heard)["hops"], 0);
    }

    #[test]
    fn ids_are_hex_both_ways() {
        let id = i64::from_be_bytes([0xD6, 0x6E, 0x5D, 0x11, 0x28, 0x02, 0x81, 0x85]);
        assert_eq!(packet_id(id), "D66E5D1128028185");
        assert_eq!(parse_packet_id("d66e5d1128028185"), Some(id));
        assert_eq!(parse_packet_id("123"), None);
        assert_eq!(parse_packet_id("zz6e5d1128028185"), None);
    }
}
