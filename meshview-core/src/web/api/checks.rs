// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! What may be wrong with how a node is set up, as its adverts show it: only
//! what its owner can put right.
//!
//! A setting is how the node is now, so each check reads only its latest
//! advert, or those of the latest day.

use super::error::{ApiError, ErrorBody};
use super::now_us;
use crate::meshcore::{self, node_type, to_hex};
use crate::state::AppState;
use axum::Json;
use axum::extract::{Path, State};
use serde::Serialize;
use std::sync::LazyLock;
use utoipa::ToSchema;

/// How far off the clock an advert is signed with may be before it is told:
/// well above any drift, or the time a flood takes.
const CLOCK_OFF_SECS: i64 = 3600;

/// The most flooded adverts a node sends in a day by itself: the firmware
/// floods one every 3 hours at the most often it can be set to.
const DAILY_FLOOD_ADVERTS: i64 = 8;

const DAY_US: i64 = 86_400_000_000;

/// The names the firmware gives a node until it is named, lower case.
static DEFAULT_NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
    include_str!("default_names.txt")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_lowercase)
        .collect()
});

#[derive(Debug, Serialize, ToSchema)]
pub struct Checks {
    /// What may be wrong, warnings first; none when nothing is.
    pub checks: Vec<Check>,
}

/// One thing that may be wrong with how a node is set up.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Check {
    /// What it is: `clock_off`, `frequent_adverts`, `no_position` or
    /// `default_name`.
    #[schema(example = "clock_off")]
    pub check: &'static str,
    /// `warning` or `info`.
    #[schema(example = "warning")]
    pub severity: &'static str,
    /// What was found: how many seconds its clock is ahead, or behind when
    /// negative, or the flooded adverts of the latest day; null when there is
    /// no figure.
    #[schema(example = -86400)]
    pub value: Option<i64>,
    /// What it should be at most: the flooded adverts of a day.
    #[schema(example = json!(null))]
    pub limit: Option<i64>,
}

impl Check {
    fn new(check: &'static str, severity: &'static str) -> Self {
        Self {
            check,
            severity,
            value: None,
            limit: None,
        }
    }
}

/// How far ahead, or behind when negative, the clock an advert was signed
/// with was of when it was heard, when more than it may be.
fn clock_off(signed_secs: u32, heard_us: i64) -> Option<i64> {
    let off = i64::from(signed_secs) - heard_us / 1_000_000;
    (off.abs() > CLOCK_OFF_SECS).then_some(off)
}

/// The name the firmware gives a node until it is named: one of its builds',
/// or the first four bytes of its key, which a companion built with none
/// gets.
fn has_default_name(name: &str, public_key: &[u8]) -> bool {
    let name = name.trim().to_lowercase();
    DEFAULT_NAMES.contains(&name) || public_key.get(..4).is_some_and(|key| name == to_hex(key))
}

/// Node checks
///
/// What may be wrong with how a node is set up, as its adverts show it, and
/// only what its owner can put right: a clock more than an hour off, in its
/// latest advert: behind, the nodes that took a later time from it drop its
/// adverts as played again, and ahead, they will once it is put right; more
/// flooded adverts in the latest 24 hours
/// than the 8 that the shortest interval the firmware allows sends; a
/// repeater or room server with no position in its latest advert, which no
/// map can show; and the name the firmware gives a node until it is named.
#[utoipa::path(
    get,
    path = "/nodes/{key}/checks",
    tag = "nodes",
    params(
        ("key" = String, Path, description = "The node's public key, in hexadecimal."),
    ),
    responses(
        (status = 200, description = "What may be wrong, maybe nothing", body = Checks),
        (status = 404, description = "No node has this key", body = ErrorBody),
        (status = 500, description = "It could not be read", body = ErrorBody),
    )
)]
pub async fn checks(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<Checks>, ApiError> {
    let key = super::nodes::path_key(&key)?;
    let db = state.db()?;
    let internal = |e| ApiError::internal("Failed to check the node", &e);
    let node = db
        .node(&key)
        .await
        .map_err(internal)?
        .ok_or_else(|| ApiError::not_found("No such node"))?;
    let mut checks = Vec::new();

    if let Some((raw, heard_us)) = db.latest_advert(&key).await.map_err(internal)?
        && let Ok(packet) = meshcore::Packet::parse(&raw)
        && let Ok(advert) = meshcore::advert(packet.payload)
        && let Some(off) = clock_off(advert.timestamp, heard_us)
    {
        let mut check = Check::new("clock_off", "warning");
        check.value = Some(off);
        checks.push(check);
    }

    let flooded = db
        .flood_adverts(&key, now_us() - DAY_US)
        .await
        .map_err(internal)?;
    if flooded > DAILY_FLOOD_ADVERTS {
        let mut check = Check::new("frequent_adverts", "warning");
        check.value = Some(flooded);
        check.limit = Some(DAILY_FLOOD_ADVERTS);
        checks.push(check);
    }

    let fixed = [i64::from(node_type::REPEATER), i64::from(node_type::ROOM)];
    if node.node_type.is_some_and(|code| fixed.contains(&code)) && node.lat.is_none() {
        checks.push(Check::new("no_position", "info"));
    }

    if node
        .name
        .as_deref()
        .is_some_and(|name| has_default_name(name, &key))
    {
        checks.push(Check::new("default_name", "info"));
    }

    // Stable, so each keeps the order it was checked in.
    checks.sort_by_key(|check| check.severity != "warning");
    Ok(Json(Checks { checks }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_is_off_past_an_hour_either_way() {
        let heard_us = 1_796_000_000 * 1_000_000;
        assert_eq!(clock_off(1_796_000_000 + 3600, heard_us), None);
        assert_eq!(clock_off(1_796_000_000 - 30, heard_us), None);
        assert_eq!(clock_off(1_796_000_000 + 3601, heard_us), Some(3601));
        // A repeater with no clock, counting from when it started.
        assert_eq!(clock_off(1_000, heard_us), Some(1_000 - 1_796_000_000));
    }

    #[test]
    fn default_names_are_the_firmware_s_and_the_key_s() {
        let key = [0xf4, 0xbc, 0x1e, 0x1b, 0x00];
        assert!(has_default_name("repeater", &key));
        assert!(has_default_name(" Heltec Repeater ", &key));
        assert!(has_default_name("NONAME", &key));
        assert!(has_default_name("F4BC1E1B", &key));
        assert!(!has_default_name("f4bc1e1c", &key));
        assert!(!has_default_name("AV.VGS Vagueira G4/8/O", &key));
        assert!(!DEFAULT_NAMES.iter().any(|name| name.starts_with('#')));
    }
}
