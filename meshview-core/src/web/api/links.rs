// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The mesh's links: every two nodes the paths show within radio reach.

use super::error::{ApiError, ErrorBody};
use super::params::Params;
use crate::db::LinkRow;
use crate::meshcore::{self, to_hex};
use crate::state::AppState;
use axum::Json;
use axum::extract::State;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

const HOUR_US: i64 = 3_600_000_000;

/// How long an answer is given again before it is worked out anew.
const FRESH_FOR: Duration = Duration::from_secs(60);

/// The prefix sizes, in bytes, a hop names a node by, when only one has it.
const SURE_SIZES: [usize; 2] = [2, 3];

/// The node each hop names, if one only: a whole key itself, or a prefix of
/// two or three bytes that no other node known shares.
struct Names {
    prefixes: HashMap<Vec<u8>, Option<Vec<u8>>>,
}

impl Names {
    fn new(keys: &[Vec<u8>]) -> Self {
        let mut prefixes: HashMap<Vec<u8>, Option<Vec<u8>>> = HashMap::new();
        for key in keys {
            for size in SURE_SIZES {
                let Some(prefix) = key.get(..size) else {
                    continue;
                };
                prefixes
                    .entry(prefix.to_vec())
                    .and_modify(|named| *named = None)
                    .or_insert_with(|| Some(key.clone()));
            }
        }
        Self { prefixes }
    }

    fn node(&self, hop: &[u8]) -> Option<Vec<u8>> {
        if hop.len() == meshcore::PUBLIC_KEY_SIZE {
            return Some(hop.to_vec());
        }
        self.prefixes.get(hop).cloned().flatten()
    }
}

/// The links between pairs of nodes, by the pair, the lower key first.
type Links = BTreeMap<(Vec<u8>, Vec<u8>), Link>;

/// A link between two nodes, both ways together.
#[derive(Debug, Default, Clone, PartialEq)]
struct Link {
    /// Packets the first sent and the second heard, and the other way.
    forth: i64,
    back: i64,
    snr_sum: f64,
    snr_count: i64,
    last_us: i64,
}

/// The links between nodes these rows show, each pair of nodes once, the
/// lower key first; and how many rows had an end that names no node for sure.
fn mesh_links(names: &Names, rows: &[LinkRow]) -> (Links, usize) {
    let mut links = Links::new();
    let mut unnamed = 0;
    for row in rows {
        let (Some(from), Some(to)) = (names.node(&row.from_hop), names.node(&row.to_hop)) else {
            unnamed += 1;
            continue;
        };
        if from == to {
            continue;
        }
        let forth = from < to;
        let pair = if forth { (from, to) } else { (to, from) };
        let link = links.entry(pair).or_default();
        if forth {
            link.forth += row.packets;
        } else {
            link.back += row.packets;
        }
        link.snr_sum += row.snr_sum;
        link.snr_count += row.snr_count;
        link.last_us = link.last_us.max(row.last_us);
    }
    (links, unnamed)
}

/// Mesh links
///
/// Every two nodes seen within radio reach in the flooded packets of the
/// latest hours: one right after the other in a path, an advert's signer
/// before its first hop, an observer after the last. Only links whose two
/// ends name a node for sure are listed: a whole key, or a prefix of two or
/// three bytes no other node known shares; `unnamed` says how many were left
/// out for an end that does not.
///
/// Each pair of nodes comes once, the lower key as `a`: `ab` is how many
/// packets `a` sent and `b` heard, `ba` the other way, and the SNR is the
/// mean an observer at one end measured. The same answer is given for a
/// minute.
#[utoipa::path(
    get,
    path = "/links",
    tag = "nodes",
    params(
        ("hours" = Option<i64>, Query, description = "How many of the latest hours, 1 to 168. Default 24."),
    ),
    responses(
        (status = 200, description = "The links, maybe none", body = Object, example = json!({
            "hours": 24,
            "links": [{"a": "5851088257110eb7…", "b": "c14fe2…", "ab": 0, "ba": 159,
                       "snr": 10.33, "last_us": 1796141051624096_i64}],
            "unnamed": 12,
        })),
        (status = 400, description = "`hours` is not an integer", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn links(State(state): State<AppState>, params: Params) -> Result<Json<Value>, ApiError> {
    let hours = params
        .int("hours", Some(24), Some(1), Some(168))?
        .unwrap_or(24);
    if let Some((at, answer)) = state
        .links
        .lock()
        .ok()
        .and_then(|cache| cache.get(&hours).cloned())
        && at.elapsed() < FRESH_FOR
    {
        return Ok(Json((*answer).clone()));
    }

    let db = state.db()?;
    let internal = |e| ApiError::internal("Failed to read the links", &e);
    let now = super::now_us();
    let since = (now - hours * HOUR_US) / HOUR_US * HOUR_US;
    let names = Names::new(&db.node_keys().await.map_err(internal)?);
    let rows = db.links_since(since).await.map_err(internal)?;
    let (links, unnamed) = mesh_links(&names, &rows);
    let answer = json!({
        "hours": hours,
        "links": links.iter().map(|((a, b), link)| json!({
            "a": to_hex(a),
            "b": to_hex(b),
            "ab": link.forth,
            "ba": link.back,
            "snr": (link.snr_count > 0)
                .then(|| (link.snr_sum / link.snr_count as f64 * 100.0).round() / 100.0),
            "last_us": link.last_us,
        })).collect::<Vec<_>>(),
        "unnamed": unnamed,
    });
    if let Ok(mut cache) = state.links.lock() {
        cache.insert(hours, (Instant::now(), Arc::new(answer.clone())));
    }
    Ok(Json(answer))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(first: u8, second: u8) -> Vec<u8> {
        let mut key = vec![0; meshcore::PUBLIC_KEY_SIZE];
        key[0] = first;
        key[1] = second;
        key
    }

    fn row(from: &[u8], to: &[u8], packets: i64) -> LinkRow {
        LinkRow {
            from_hop: from.to_vec(),
            to_hop: to.to_vec(),
            packets,
            snr_sum: 0.0,
            snr_count: 0,
            snr_max: None,
            last_us: packets,
        }
    }

    #[test]
    fn a_prefix_names_a_node_when_only_it_has_it() {
        let names = Names::new(&[key(0xc1, 0x4f), key(0xaa, 0x01), key(0xaa, 0x01)]);
        assert_eq!(names.node(&[0xc1, 0x4f]), Some(key(0xc1, 0x4f)));
        // Two share it, and a byte names nobody.
        assert_eq!(names.node(&[0xaa, 0x01]), None);
        assert_eq!(names.node(&[0xc1]), None);
        assert_eq!(names.node(&key(0x99, 0x99)), Some(key(0x99, 0x99)));
    }

    #[test]
    fn both_ways_of_a_link_come_together() {
        let names = Names::new(&[key(0xc1, 0x4f), key(0xbb, 0xbb)]);
        let (links, unnamed) = mesh_links(
            &names,
            &[
                row(&[0xc1, 0x4f], &[0xbb, 0xbb], 3),
                row(&[0xbb, 0xbb], &[0xc1, 0x4f], 2),
                row(&[0xbb, 0xbb], &[0x12, 0x34], 9),
            ],
        );
        let link = &links[&(key(0xbb, 0xbb), key(0xc1, 0x4f))];
        assert_eq!((link.forth, link.back), (2, 3));
        assert_eq!((links.len(), unnamed), (1, 1));
    }
}
