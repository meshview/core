// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The messages of the group channels read, for the chat.

use super::error::{ApiError, ErrorBody};
use super::params::Params;
use super::reactions;
use crate::db::MessageQuery;
use crate::state::AppState;
use axum::Json;
use axum::extract::State;
use serde_json::{Value, json};

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 1000;

/// Messages
///
/// The latest messages of the group channels read, but those of the channels
/// hidden: their text, the name they were sent under, which is only what the
/// text says before its colon and anybody with the channel's key can write, the
/// time the sender's clock gave them, and when they were first heard.
///
/// Each comes with its `hash` and its `open_hash`, by which the reactions of
/// MeshCore One and of meshcore-open name the message they answer. A
/// reaction, which the apps send as a message, comes with what it is: its
/// `emoji` and, for MeshCore One's, the sender of the message it answers,
/// `to`, and that message's `hash`; for meshcore-open's, its `open_hash`.
///
/// `search` is looked for, ignoring case in any alphabet, in the texts and in
/// the names; one of three characters or more is found by an index, however
/// many messages there are.
///
/// Pages of up to `limit`, older ones by passing `next_before` as `before`; to
/// follow new ones, poll with `since` set to the `latest_time_us` of the
/// previous answer.
#[utoipa::path(
    get,
    path = "/messages",
    tag = "messages",
    params(
        ("limit" = Option<i64>, Query, description = "Up to this many, 1 to 1000. Default 50."),
        ("before" = Option<i64>, Query, description = "Only messages first heard before this time, in microseconds since the epoch: the page cursor."),
        ("since" = Option<i64>, Query, description = "Only messages first heard after this time, in microseconds since the epoch."),
        ("channel" = Option<String>, Query, description = "Only messages of the channel of this name, exactly."),
        ("search" = Option<String>, Query, description = "Only messages with this in their text or their sender's name, ignoring case."),
    ),
    responses(
        (status = 200, description = "The messages, latest first", body = Object, example = json!({
            "messages": [{
                "id": "FBCE4AA1E43F4DE4",
                "time_us": 1796937759344721_i64,
                "sent_ts": 1796937755,
                "channel": "#galicia",
                "sender": "Solo probando",
                "text": "@[🇪🇸EA1IXE]💤\n0akn6w70",
                "hash": "7qp1d1p8",
                "open_hash": "6376",
                "reaction": {"emoji": "💤", "to": "🇪🇸EA1IXE", "hash": "0akn6w70"},
            }, {
                "id": "7E1747440A843742",
                "time_us": 1796937724692747_i64,
                "sent_ts": 1796937717,
                "channel": "#galicia",
                "sender": "🇪🇸EA1IXE",
                "text": "Boas noites",
                "hash": "0akn6w70",
                "open_hash": "c821",
            }],
            "latest_time_us": 1796937759344721_i64,
            "next_before": null,
        })),
        (status = 400, description = "A parameter is not an integer", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn messages(
    State(state): State<AppState>,
    params: Params,
) -> Result<Json<Value>, ApiError> {
    let limit = params
        .int("limit", Some(DEFAULT_LIMIT), Some(1), Some(MAX_LIMIT))?
        .unwrap_or(DEFAULT_LIMIT);
    let query = MessageQuery {
        channel: params.text("channel").map(str::to_string),
        search: params
            .text("search")
            .map(str::trim)
            .filter(|search| !search.is_empty())
            .map(str::to_string),
        after_us: params.int("since", None, Some(0), None)?,
        before_us: params.int("before", None, Some(0), None)?,
        limit,
    };
    let rows = state
        .db()?
        .messages(&query)
        .await
        .map_err(|e| ApiError::internal("Failed to fetch the messages", &e))?;
    let next_before = (rows.len() as i64 == limit)
        .then(|| rows.last().map(|row| row.time_us))
        .flatten();
    let latest_time_us = rows.iter().map(|row| row.time_us).max();
    let messages: Vec<Value> = rows
        .iter()
        .map(|row| {
            let mut message = json!({
                "id": super::packets::packet_id(row.packet_id),
                "time_us": row.time_us,
                "sent_ts": row.sent_ts,
                "channel": row.channel,
                "sender": row.sender_name,
                "text": row.text,
            });
            let sender = row.sender_name.as_deref();
            let body = reactions::body(sender, &row.text);
            if let Some(sent_ts) = row.sent_ts {
                message["hash"] = json!(reactions::mc1_hash(&body, sent_ts));
                message["open_hash"] = json!(reactions::open_hash(sent_ts, sender, &row.text));
            }
            if let Some(reaction) = reactions::parse(&body) {
                message["reaction"] = reaction.to_json();
            }
            message
        })
        .collect();
    Ok(Json(json!({
        "messages": messages,
        "latest_time_us": latest_time_us,
        "next_before": next_before,
    })))
}

/// Channels of the messages
///
/// The channels shown that have messages, by name: for the chat's filter,
/// which can find them whenever they were sent.
#[utoipa::path(
    get,
    path = "/messages/channels",
    tag = "messages",
    responses(
        (status = 200, description = "The channels", body = Object, example = json!({"channels": ["#ping", "Public"]})),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn channels(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let channels = state
        .db()?
        .message_channels()
        .await
        .map_err(|e| ApiError::internal("Failed to fetch the channels", &e))?;
    Ok(Json(json!({"channels": channels})))
}
