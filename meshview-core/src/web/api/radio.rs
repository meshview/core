// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! Who a node hears and who hears it, as flooded packets show it.
//!
//! A flood's path is the repeaters it went through, in order, each by the
//! prefix of its key: each one sent it and the next heard it. Before the
//! first is its sender, known when it is an advert's signer, and after the
//! last, the observer that heard it. Two that follow each other in a path are
//! within radio reach: the ingester counts them by the hour in `link_hour`,
//! which is all a node's neighbours are read from.

use super::error::{ApiError, ErrorBody};
use super::params::Params;
use crate::db::{LinkRow, NodeRow};
use crate::meshcore::{self, to_hex};
use crate::state::AppState;
use axum::Json;
use axum::extract::{Path, State};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const DAY_US: i64 = 86_400_000_000;

/// The hash sizes, in bytes, a hop is taken as a node by: those of two and
/// three. A byte has 256 values only, and in any mesh of some size nodes not
/// heard of share it, so it never names one for sure.
const SURE_SIZES: [usize; 2] = [2, 3];

/// A step of a path: a node known for sure, or a prefix that may be several.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Hop {
    Node(Vec<u8>),
    Prefix(Vec<u8>),
}

/// What was seen of one neighbour.
#[derive(Debug, Default, Clone, PartialEq)]
struct Tally {
    /// The packets it heard from the node.
    hears_it: i64,
    /// The packets the node heard from it.
    heard_by_it: i64,
    /// The SNR an observer at one end measured: added up, how many, the best.
    snr_sum: f64,
    snr_count: i64,
    snr_max: Option<f64>,
    last_us: i64,
}

impl Tally {
    fn merge(&mut self, other: Tally) {
        self.hears_it += other.hears_it;
        self.heard_by_it += other.heard_by_it;
        self.snr_sum += other.snr_sum;
        self.snr_count += other.snr_count;
        self.snr_max = match (self.snr_max, other.snr_max) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        self.last_us = self.last_us.max(other.last_us);
    }
}

/// A hop as a link stores it: a whole key is a node, anything shorter a
/// prefix.
fn hop(bytes: &[u8]) -> Hop {
    if bytes.len() == meshcore::PUBLIC_KEY_SIZE {
        Hop::Node(bytes.to_vec())
    } else {
        Hop::Prefix(bytes.to_vec())
    }
}

/// The hops that are the node `me`: its key, and its prefixes in the hash
/// sizes in `mine`, those where no other node known has them, so that
/// nothing of another is put down to it.
fn my_hops(me: &[u8], mine: &[usize]) -> Vec<Vec<u8>> {
    std::iter::once(me.to_vec())
        .chain(
            mine.iter()
                .filter_map(|&size| me.get(..size).map(<[u8]>::to_vec)),
        )
        .collect()
}

/// The neighbours of the node `me` in these links: the other end of each
/// that has it at one, and which way.
fn neighbours(me: &[u8], mine: &[usize], links: &[LinkRow]) -> BTreeMap<Hop, Tally> {
    let hops = my_hops(me, mine);
    let mut found: BTreeMap<Hop, Tally> = BTreeMap::new();
    for link in links {
        let (other, hears_it) = match (hops.contains(&link.from_hop), hops.contains(&link.to_hop)) {
            (true, false) => (&link.to_hop, true),
            (false, true) => (&link.from_hop, false),
            _ => continue,
        };
        let tally = Tally {
            hears_it: if hears_it { link.packets } else { 0 },
            heard_by_it: if hears_it { 0 } else { link.packets },
            snr_sum: link.snr_sum,
            snr_count: link.snr_count,
            snr_max: link.snr_max,
            last_us: link.last_us,
        };
        found.entry(hop(other)).or_default().merge(tally);
    }
    found
}

/// A prefix taken as the one neighbour that starts with it, when only one
/// does: `c1` as `c14f`, or as a node whose key starts so. The shorter says
/// nothing against it, and two hops for one node would be one too many.
fn fold_prefixes(mut found: BTreeMap<Hop, Tally>) -> BTreeMap<Hop, Tally> {
    let mut prefixes: Vec<Vec<u8>> = found
        .keys()
        .filter_map(|hop| match hop {
            Hop::Prefix(prefix) => Some(prefix.clone()),
            Hop::Node(_) => None,
        })
        .collect();
    // The longest first, so that `c14f` is folded into `c14fe2` before `c1`
    // looks for the one it starts.
    prefixes.sort_by_key(|prefix| std::cmp::Reverse(prefix.len()));
    for prefix in prefixes {
        let longer: Vec<Hop> = found
            .keys()
            .filter(|hop| {
                let (Hop::Node(bytes) | Hop::Prefix(bytes)) = hop;
                bytes.len() > prefix.len() && bytes.starts_with(&prefix)
            })
            .cloned()
            .collect();
        if let [only] = longer.as_slice()
            && let Some(tally) = found.remove(&Hop::Prefix(prefix))
            && let Some(target) = found.get_mut(only)
        {
            target.merge(tally);
        }
    }
    found
}

fn node_json(node: &NodeRow) -> Value {
    json!({
        "public_key": to_hex(&node.public_key),
        "name": node.name,
        "type": node.node_type.map(|code| meshcore::node_type_name(code as u8)),
        "lat": node.lat,
        "lon": node.lon,
    })
}

fn snr_json(snr: &[f64]) -> Value {
    if snr.is_empty() {
        return Value::Null;
    }
    let sum: f64 = snr.iter().sum();
    let best = snr.iter().copied().fold(f64::MIN, f64::max);
    snr_figures(sum, snr.len() as i64, Some(best))
}

fn snr_figures(sum: f64, count: i64, best: Option<f64>) -> Value {
    if count == 0 {
        return Value::Null;
    }
    json!({
        "best": best,
        "mean": (sum / count as f64 * 100.0).round() / 100.0,
        "count": count,
    })
}

/// `since`, in microseconds, no earlier than 30 days ago; a week ago by
/// default.
fn since(params: &Params) -> Result<i64, ApiError> {
    let now = super::now_us();
    Ok(params
        .int("since", None, Some(0), None)?
        .map_or(now - 7 * DAY_US, |since| since.max(now - 30 * DAY_US)))
}

/// Node neighbours
///
/// The nodes a node is seen within radio reach of in the flooded packets
/// since a time: those that follow it in a path, which heard it, and those
/// that come before it, which it heard. Its sender is before the first hop
/// when it is an advert's signer, and the observer that heard it after the
/// last. A hop is taken as the node only in the hash sizes in
/// `prefix_sizes`: of two or three bytes, as one byte is shared by nodes not
/// heard of in any mesh of some size, and where no other node known shares
/// its prefix.
///
/// A neighbour is a node when its prefix, of two or three bytes, names one
/// only; otherwise it comes as its prefix, with the nodes it may be. A shorter
/// prefix is taken as the one neighbour that starts with it, when only one
/// does. Counts are of packets, each once however many observers heard it,
/// and the SNR is that an observer at one end measured.
#[utoipa::path(
    get,
    path = "/nodes/{key}/neighbours",
    tag = "nodes",
    params(
        ("key" = String, Path, description = "The node's public key, in hexadecimal."),
        ("since" = Option<i64>, Query, description = "Only packets from this time, in microseconds since the epoch; no earlier than 30 days ago. Default: a week ago."),
    ),
    responses(
        (status = 200, description = "The neighbours, the most often seen first, maybe none", body = Object, example = json!({
            "prefix_sizes": [2, 3],
            "neighbours": [{
                "node": {"public_key": "c14fe2…", "name": "Monte Faro", "type": "repeater", "lat": 42.2, "lon": -8.8},
                "prefix": null, "candidates": [],
                "hears_it": 12, "heard_by_it": 30,
                "snr": {"best": 9.5, "mean": 6.25, "count": 30},
                "last_us": 1796135660349678_i64,
            }],
        })),
        (status = 400, description = "`since` is not an integer", body = ErrorBody),
        (status = 404, description = "No node has this key", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn neighbours_of(
    State(state): State<AppState>,
    Path(key): Path<String>,
    params: Params,
) -> Result<Json<Value>, ApiError> {
    let key = super::nodes::path_key(&key)?;
    let since = since(&params)?;
    let db = state.db()?;
    let internal = |e| ApiError::internal("Failed to read the neighbours", &e);
    if db.node(&key).await.map_err(internal)?.is_none() {
        return Err(ApiError::not_found("No such node"));
    }

    let mut mine = Vec::new();
    for size in SURE_SIZES {
        let named = db.nodes_with_prefix(&key[..size]).await.map_err(internal)?;
        if named.len() == 1 {
            mine.push(size);
        }
    }
    let links = db
        .links_of(&my_hops(&key, &mine), since)
        .await
        .map_err(internal)?;
    let found = neighbours(&key, &mine, &links);

    // A prefix of two or three bytes that names one node only is that node.
    let mut named: BTreeMap<Hop, Tally> = BTreeMap::new();
    let mut candidates_of: BTreeMap<Vec<u8>, Vec<NodeRow>> = BTreeMap::new();
    for (hop, tally) in found {
        let hop = match hop {
            Hop::Prefix(prefix) => {
                let mut candidates = db.nodes_with_prefix(&prefix).await.map_err(internal)?;
                candidates.retain(|node| node.public_key != key);
                match candidates.as_slice() {
                    [only] if SURE_SIZES.contains(&prefix.len()) => {
                        Hop::Node(only.public_key.clone())
                    }
                    _ => {
                        candidates_of.insert(prefix.clone(), candidates);
                        Hop::Prefix(prefix)
                    }
                }
            }
            node => node,
        };
        named.entry(hop).or_default().merge(tally);
    }
    let mut resolved: BTreeMap<Vec<u8>, Tally> = BTreeMap::new();
    let mut unresolved: Vec<(Vec<u8>, Vec<NodeRow>, Tally)> = Vec::new();
    for (hop, tally) in fold_prefixes(named) {
        match hop {
            Hop::Node(node) => {
                resolved.insert(node, tally);
            }
            Hop::Prefix(prefix) => {
                let candidates = candidates_of.remove(&prefix).unwrap_or_default();
                unresolved.push((prefix, candidates, tally));
            }
        }
    }
    let keys: Vec<Vec<u8>> = resolved.keys().cloned().collect();
    let nodes: BTreeMap<Vec<u8>, NodeRow> = db
        .nodes_by_key(&keys)
        .await
        .map_err(internal)?
        .into_iter()
        .map(|node| (node.public_key.clone(), node))
        .collect();

    let entry = |node: Value, prefix: Option<&[u8]>, candidates: Vec<Value>, tally: &Tally| {
        json!({
            "node": node,
            "prefix": prefix.map(to_hex),
            "candidates": candidates,
            "hears_it": tally.hears_it,
            "heard_by_it": tally.heard_by_it,
            "snr": snr_figures(tally.snr_sum, tally.snr_count, tally.snr_max),
            "last_us": tally.last_us,
        })
    };
    let mut listed: Vec<(i64, Value)> = resolved
        .iter()
        .map(|(public_key, tally)| {
            let node = nodes.get(public_key).map_or_else(
                || json!({"public_key": to_hex(public_key), "name": null, "type": null, "lat": null, "lon": null}),
                node_json,
            );
            (tally.hears_it + tally.heard_by_it, entry(node, None, Vec::new(), tally))
        })
        .chain(unresolved.iter().map(|(prefix, candidates, tally)| {
            (
                tally.hears_it + tally.heard_by_it,
                entry(Value::Null, Some(prefix), candidates.iter().map(node_json).collect(), tally),
            )
        }))
        .collect();
    // The most often seen first.
    // Of as many, the latest, and then by key or prefix, to be the same
    // every time.
    let name = |entry: &Value| {
        entry["node"]["public_key"]
            .as_str()
            .or(entry["prefix"].as_str())
            .unwrap_or_default()
            .to_string()
    };
    listed.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1["last_us"].as_i64().cmp(&a.1["last_us"].as_i64()))
            .then_with(|| name(&a.1).cmp(&name(&b.1)))
    });
    Ok(Json(json!({
        "prefix_sizes": mine,
        "neighbours": listed.into_iter().map(|(_, value)| value).collect::<Vec<_>>(),
    })))
}

/// Node reach
///
/// How the observers heard the latest flooded adverts of a node, the only
/// packets that are proven to be its own: how many of them each heard, after
/// how many hops at the fewest and on average, and the SNR of those it heard
/// straight from the node, with no hop between.
#[utoipa::path(
    get,
    path = "/nodes/{key}/reach",
    tag = "nodes",
    params(
        ("key" = String, Path, description = "The node's public key, in hexadecimal."),
        ("adverts" = Option<i64>, Query, description = "How many of its latest flooded adverts, 1 to 50. Default 10."),
    ),
    responses(
        (status = 200, description = "The adverts looked at and the observers that heard them, those that heard the most first", body = Object, example = json!({
            "adverts": 10,
            "observers": [{
                "node": {"public_key": "5851…", "name": "Observer Pastoriza", "type": null, "lat": 43.3, "lon": -7.34},
                "heard": 8, "min_hops": 2, "mean_hops": 3.5, "snr": null,
                "last_us": 1796135660349678_i64,
            }],
        })),
        (status = 400, description = "`adverts` is not an integer", body = ErrorBody),
        (status = 404, description = "No node has this key", body = ErrorBody),
        (status = 500, description = "It could not be read", body = ErrorBody),
    )
)]
pub async fn reach(
    State(state): State<AppState>,
    Path(key): Path<String>,
    params: Params,
) -> Result<Json<Value>, ApiError> {
    let key = super::nodes::path_key(&key)?;
    let limit = params
        .int("adverts", Some(10), Some(1), Some(50))?
        .unwrap_or(10);
    let db = state.db()?;
    let internal = |e| ApiError::internal("Failed to read the reach", &e);
    if db.node(&key).await.map_err(internal)?.is_none() {
        return Err(ApiError::not_found("No such node"));
    }
    let adverts = db
        .latest_flood_adverts(&key, limit)
        .await
        .map_err(internal)?;
    let sightings = db.sightings_of(&adverts).await.map_err(internal)?;

    struct Heard {
        /// Each advert heard, by the fewest hops it came after.
        hops: BTreeMap<i64, usize>,
        snr: Vec<f64>,
        last_us: i64,
    }
    let mut by_observer: BTreeMap<Vec<u8>, Heard> = BTreeMap::new();
    for sighting in &sightings {
        let size = sighting.path_hash_size.max(1) as usize;
        let hops = sighting.path.len() / size;
        let heard = by_observer
            .entry(sighting.observer_key.clone())
            .or_insert_with(|| Heard {
                hops: BTreeMap::new(),
                snr: Vec::new(),
                last_us: 0,
            });
        heard
            .hops
            .entry(sighting.packet_id)
            .and_modify(|fewest| *fewest = (*fewest).min(hops))
            .or_insert(hops);
        if hops == 0 {
            heard.snr.extend(sighting.snr);
        }
        heard.last_us = heard.last_us.max(sighting.rx_time_us);
    }
    let keys: Vec<Vec<u8>> = by_observer.keys().cloned().collect();
    let nodes: BTreeMap<Vec<u8>, NodeRow> = db
        .nodes_by_key(&keys)
        .await
        .map_err(internal)?
        .into_iter()
        .map(|node| (node.public_key.clone(), node))
        .collect();
    let mut observers: Vec<(usize, i64, Value)> = by_observer
        .iter()
        .map(|(public_key, heard)| {
            let mean = heard.hops.values().sum::<usize>() as f64 / heard.hops.len() as f64;
            let node = nodes.get(public_key).map_or_else(
                || json!({"public_key": to_hex(public_key), "name": null, "type": null, "lat": null, "lon": null}),
                node_json,
            );
            (
                heard.hops.len(),
                heard.last_us,
                json!({
                    "node": node,
                    "heard": heard.hops.len(),
                    "min_hops": heard.hops.values().min(),
                    "mean_hops": (mean * 10.0).round() / 10.0,
                    "snr": snr_json(&heard.snr),
                    "last_us": heard.last_us,
                }),
            )
        })
        .collect();
    observers.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    Ok(Json(json!({
        "adverts": adverts.len(),
        "observers": observers.into_iter().map(|(_, _, value)| value).collect::<Vec<_>>(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(byte: u8) -> Vec<u8> {
        let mut key = vec![byte; meshcore::PUBLIC_KEY_SIZE];
        key[1] = 0x4f;
        key
    }

    fn link(from: &[u8], to: &[u8], packets: i64, snr: Option<f64>) -> LinkRow {
        LinkRow {
            from_hop: from.to_vec(),
            to_hop: to.to_vec(),
            packets,
            snr_sum: snr.unwrap_or(0.0),
            snr_count: i64::from(snr.is_some()),
            snr_max: snr,
            last_us: packets,
        }
    }

    #[test]
    fn the_other_end_of_each_link_is_a_neighbour() {
        let me = key(0xc1);
        let found = neighbours(
            &me,
            &[2],
            &[
                // It heard aaaa, and bbbb heard it.
                link(&[0xaa, 0xaa], &[0xc1, 0x4f], 3, None),
                link(&[0xc1, 0x4f], &[0xbb, 0xbb], 2, None),
                // An observer heard it straight, with its SNR.
                link(&me, &key(0x99), 1, Some(5.0)),
                // Someone else's.
                link(&[0xaa, 0xaa], &[0xbb, 0xbb], 9, None),
            ],
        );
        assert_eq!(found[&Hop::Prefix(vec![0xaa, 0xaa])].heard_by_it, 3);
        assert_eq!(found[&Hop::Prefix(vec![0xbb, 0xbb])].hears_it, 2);
        assert_eq!(found[&Hop::Node(key(0x99))].snr_max, Some(5.0));
        assert_eq!(found.len(), 3);
    }

    #[test]
    fn a_prefix_it_shares_is_not_taken_as_it() {
        let me = key(0xc1);
        let found = neighbours(&me, &[], &[link(&[0xc1, 0x4f], &[0xbb, 0xbb], 2, None)]);
        assert!(found.is_empty());
    }

    #[test]
    fn a_shorter_prefix_is_the_one_longer_it_starts() {
        let tally = |packets: i64| Tally {
            hears_it: packets,
            ..Tally::default()
        };
        let found = BTreeMap::from([
            (Hop::Prefix(vec![0xc1]), tally(1)),
            (Hop::Prefix(vec![0xc1, 0x4f]), tally(2)),
            (Hop::Prefix(vec![0xc1, 0x4f, 0xe2]), tally(4)),
            (Hop::Prefix(vec![0xaa]), tally(8)),
            (Hop::Prefix(vec![0xaa, 0x01]), tally(16)),
            (Hop::Prefix(vec![0xaa, 0x02]), tally(32)),
        ]);
        let folded = fold_prefixes(found);
        assert_eq!(folded[&Hop::Prefix(vec![0xc1, 0x4f, 0xe2])].hears_it, 7);
        // Two start with it: it stays apart.
        assert_eq!(folded[&Hop::Prefix(vec![0xaa])].hears_it, 8);
        assert_eq!(folded.len(), 4);
    }
}
