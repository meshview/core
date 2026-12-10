// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! MeshCore messages for the tests, built as an observer would publish them:
//! adverts signed with keys made here, and channel messages encrypted with the
//! channel's secret, both as the firmware makes them.

use aes::Aes128;
use aes::cipher::{BlockCipherEncrypt, KeyInit};
use ed25519_dalek::{Signer, SigningKey};
use hmac::{Hmac, Mac};
use meshview_core::meshcore::{ChannelSecret, to_hex};
use serde_json::{Value, json};
use sha2::Sha256;

/// A node's key pair, made from a seed so that it is the same every run.
pub fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

/// A node's public key in hex, as topics carry it.
pub fn public_hex(key: &SigningKey) -> String {
    to_hex(key.verifying_key().as_bytes()).to_uppercase()
}

/// A flood packet's bytes: header, path length with the hash size, path, payload.
pub fn flood(payload_type: u8, hash_size: u8, path: &[u8], payload: &[u8]) -> Vec<u8> {
    let hops = path.len() / usize::from(hash_size);
    let mut raw = vec![(payload_type << 2) | 1, ((hash_size - 1) << 6) | hops as u8];
    raw.extend_from_slice(path);
    raw.extend_from_slice(payload);
    raw
}

/// An advert's payload, signed by `key`: a repeater, with a position and a name.
pub fn advert(key: &SigningKey, timestamp: u32, name: &str, position: (f64, f64)) -> Vec<u8> {
    let mut data = vec![0x80 | 0x10 | 2];
    data.extend_from_slice(&((position.0 * 1e6) as i32).to_le_bytes());
    data.extend_from_slice(&((position.1 * 1e6) as i32).to_le_bytes());
    data.extend_from_slice(name.as_bytes());

    let public = key.verifying_key().to_bytes();
    let mut signed = public.to_vec();
    signed.extend_from_slice(&timestamp.to_le_bytes());
    signed.extend_from_slice(&data);
    let signature = key.sign(&signed).to_bytes();

    let mut payload = public.to_vec();
    payload.extend_from_slice(&timestamp.to_le_bytes());
    payload.extend_from_slice(&signature);
    payload.extend_from_slice(&data);
    payload
}

/// A channel message's payload, encrypted with `secret` as the firmware does:
/// timestamp, plain text type, `sender: text`, padded, then the MAC.
pub fn group_text(secret: &ChannelSecret, timestamp: u32, text: &str) -> Vec<u8> {
    let mut plain = timestamp.to_le_bytes().to_vec();
    plain.push(0);
    plain.extend_from_slice(text.as_bytes());
    while !plain.len().is_multiple_of(16) {
        plain.push(0);
    }
    let cipher = Aes128::new_from_slice(&secret.bytes()[..16]).unwrap();
    for block in plain.as_chunks_mut::<16>().0 {
        cipher.encrypt_block(block.into());
    }
    let mut mac_key = [0u8; 32];
    mac_key[..secret.bytes().len()].copy_from_slice(secret.bytes());
    let mut hmac = <Hmac<Sha256> as KeyInit>::new_from_slice(&mac_key).unwrap();
    hmac.update(&plain);
    let mac = hmac.finalize().into_bytes();

    let mut payload = vec![secret.hash(), mac[0], mac[1]];
    payload.extend_from_slice(&plain);
    payload
}

/// The topic an observer publishes to.
pub fn topic(observer: &SigningKey, leaf: &str) -> String {
    format!("meshcore/GAL/{}/{leaf}", public_hex(observer))
}

/// A packet as an observer publishes it, with the signal it heard it with.
pub fn packet_message(observer: &SigningKey, raw: &[u8], snr: &str, rssi: &str) -> Vec<u8> {
    json!({
        "origin": "Test Observer",
        "origin_id": public_hex(observer),
        "timestamp": "2026-12-01T09:12:47.000000",
        "type": "PACKET",
        "direction": "rx",
        "raw": to_hex(raw).to_uppercase(),
        "SNR": snr,
        "RSSI": rssi,
        "score": "1000",
    })
    .to_string()
    .into_bytes()
}

/// An observer's status, with or without its statistics.
pub fn status_message(observer: &SigningKey, uptime: Option<i64>) -> Vec<u8> {
    let mut status = json!({
        "status": "online",
        "timestamp": "2026-12-01T09:13:01.000000",
        "origin": "Test Observer",
        "origin_id": public_hex(observer),
        "model": "Heltec_V3",
        "firmware_version": "v1.16.0",
        "radio": "869.617981,62.5,7,6",
        "client_version": "v1.16.0",
        "repeat": "off",
        "lat": 42.4,
        "lon": -8.7,
    });
    if let Some(uptime) = uptime {
        status["stats"] = json!({
            "battery_mv": 4174,
            "uptime_secs": uptime,
            "errors": 0,
            "queue_len": 0,
            "noise_floor": -115,
            "tx_air_secs": 0,
            "rx_air_secs": 55824,
            "recv_errors": 19767,
            "internal_heap": 132360,
        });
    }
    status.to_string().into_bytes()
}

/// A JSON value as bytes.
pub fn bytes(value: Value) -> Vec<u8> {
    value.to_string().into_bytes()
}

use meshview_core::config::Config;
use meshview_core::db::Pool;
use meshview_core::db::write;
use meshview_core::ingest::store::{Outcome, Store};

/// What a run of [`scenario`] left, by what was asked.
pub type Left = Vec<(&'static str, Vec<i64>)>;

/// Feeds a store a little of everything, checking what each message came to,
/// and answers what is left in the database: the same, whichever it is.
pub async fn scenario(pool: Pool) -> Left {
    // A hashtag in the list too, in the case it was written, and one already
    // a [[channel]]: once each, as the apps name them.
    let config = Config::parse(
        "[ingest]\nhashtags = [\"Marin\", \"#galicia\"]\n\n[[channel]]\nname = \"#galicia\"\n",
    )
    .unwrap();
    let mut store = Store::new(pool.clone(), &config).await.unwrap();
    let (a, b, repeater) = (key(1), key(2), key(3));
    let public = ChannelSecret::public();

    let mut feed =
        async |topic: String, message: Vec<u8>| store.process(&topic, &message).await.unwrap();

    assert_eq!(
        feed(topic(&a, "status"), status_message(&a, Some(1000))).await,
        Outcome::Status
    );

    // An advert heard by two observers, along two paths.
    let advert_raw = flood(
        4,
        2,
        &[0xC1, 0x4F],
        &advert(&repeater, 1000, "Monte Faro", (42.2, -8.8)),
    );
    let direct_raw = flood(
        4,
        2,
        &[],
        &advert(&repeater, 1000, "Monte Faro", (42.2, -8.8)),
    );
    assert_eq!(
        feed(
            topic(&a, "packets"),
            packet_message(&a, &advert_raw, "11.2", "-97")
        )
        .await,
        Outcome::NewPacket
    );
    assert_eq!(
        feed(
            topic(&b, "packets"),
            packet_message(&b, &direct_raw, "-4.0", "-110")
        )
        .await,
        Outcome::Sighting
    );
    // The same message published twice is one sighting.
    assert_eq!(
        feed(
            topic(&a, "packets"),
            packet_message(&a, &advert_raw, "11.2", "-97")
        )
        .await,
        Outcome::Duplicate
    );
    // The same frame heard again, by the signal, is another.
    assert_eq!(
        feed(
            topic(&a, "packets"),
            packet_message(&a, &advert_raw, "9.5", "-99")
        )
        .await,
        Outcome::Sighting
    );

    // An older advert, played again: stored as a packet, not taken.
    let older = flood(
        4,
        1,
        &[0x11],
        &advert(&repeater, 900, "Old Name", (1.0, 1.0)),
    );
    assert_eq!(
        feed(
            topic(&a, "packets"),
            packet_message(&a, &older, "10", "-90")
        )
        .await,
        Outcome::NewPacket
    );
    // A newer one whose name was changed after signing: not taken either.
    let mut forged = advert(&repeater, 2000, "Monte Faro", (42.2, -8.8));
    let last = forged.len() - 1;
    forged[last] ^= 0x20;
    let forged = flood(4, 1, &[], &forged);
    assert_eq!(
        feed(
            topic(&a, "packets"),
            packet_message(&a, &forged, "10", "-90")
        )
        .await,
        Outcome::NewPacket
    );

    // Public, which mentions a hashtag; then that hashtag, found; then a
    // channel configured; then one nobody can read.
    for (secret, text) in [
        (public.clone(), "Ana: pasaos por #bueu"),
        (ChannelSecret::hashtag("#bueu"), "Bea: probando"),
        (ChannelSecret::hashtag("#galicia"), "Cris: bos días"),
        (ChannelSecret::new(&[9; 16]).unwrap(), "Dani: secreto"),
    ] {
        let raw = flood(5, 1, &[0x22], &group_text(&secret, 1_796_117_000, text));
        assert_eq!(
            feed(topic(&b, "packets"), packet_message(&b, &raw, "5", "-100")).await,
            Outcome::NewPacket
        );
    }

    // What is not to be stored.
    let mut sent = serde_json::from_slice::<Value>(&packet_message(&a, &older, "1", "-1")).unwrap();
    sent["direction"] = json!("tx");
    assert_eq!(
        feed(topic(&a, "packets"), bytes(sent)).await,
        Outcome::Ignored
    );
    assert_eq!(
        feed(
            "meshcore/GAL/notakey/packets".into(),
            packet_message(&a, &older, "1", "-1")
        )
        .await,
        Outcome::Ignored
    );
    assert_eq!(
        feed(topic(&a, "packets"), bytes(json!({"raw": "01C0AA"}))).await,
        Outcome::Ignored
    );
    assert_eq!(
        feed(topic(&a, "raw"), bytes(json!({"data": "00"}))).await,
        Outcome::Ignored
    );

    // Statistics: not again so soon, but a restart always.
    feed(topic(&a, "status"), status_message(&a, Some(1100))).await;
    feed(topic(&a, "status"), status_message(&a, Some(10))).await;
    // And B goes away, as a last will says.
    feed(
        topic(&b, "status"),
        bytes(json!({"status": "offline", "origin_id": public_hex(&b)})),
    )
    .await;

    let mut left = Left::new();
    for (what, sql) in [
        ("packets", "SELECT count(*) FROM packet"),
        ("sightings", "SELECT count(*) FROM packet_seen"),
        (
            "sightings with signal",
            "SELECT count(*) FROM packet_seen WHERE snr IS NOT NULL",
        ),
        ("nodes", "SELECT count(*) FROM node"),
        ("observers", "SELECT count(*) FROM observer"),
        (
            "repeater",
            "SELECT advert_ts FROM node WHERE name = 'Monte Faro' AND node_type = 2 \
             AND lat > 42.19 AND lat < 42.21",
        ),
        (
            "relayed",
            "SELECT CAST(sum(relayed) AS BIGINT) FROM node_hour WHERE length(node) = 2",
        ),
        (
            "adverts",
            "SELECT CAST(sum(adverts) AS BIGINT) * 100 + CAST(sum(advert_observers) AS BIGINT) \
             FROM node_hour WHERE length(node) = 32",
        ),
        ("messages", "SELECT count(*) FROM text_message"),
        (
            "channels",
            "SELECT count(*) FROM channel WHERE source = 'discovered' AND name = '#bueu'",
        ),
        ("channel rows", "SELECT count(*) FROM channel"),
        (
            "configured",
            "SELECT count(*) FROM channel WHERE source = 'config' AND name IN ('#galicia', '#marin')",
        ),
        ("stats", "SELECT count(*) FROM observer_stats"),
        (
            "observer",
            "SELECT CAST(sf AS BIGINT) * 1000 + cr FROM observer WHERE model = 'Heltec_V3' AND repeat = false",
        ),
        (
            "offline",
            "SELECT count(*) FROM observer WHERE offline_us IS NOT NULL",
        ),
    ] {
        left.push((what, write::integers(&pool, sql, &[]).await.unwrap()));
    }
    left
}

use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use meshview_core::app::Role;
use meshview_core::db::Reader;
use meshview_core::state::{AppState, CHECK_DATABASE, Readiness};
use tower::ServiceExt;

/// What the API answers about the packets [`scenario`] left, the times of
/// each run taken out: the list, and each packet on its own.
pub async fn api_answers(pool: Pool) -> Vec<Value> {
    let state = AppState::new(
        std::sync::Arc::new(Readiness::new([CHECK_DATABASE])),
        Config::default(),
    );
    let _ = state.reader.set(Reader::new(pool));
    let app = meshview_core::web::router(Role::Serve, state);
    let get = async |uri: String| {
        let response = app
            .clone()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert!(response.status().is_success(), "{}", response.status());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };

    let mut list = get("/api/v1/packets".into()).await;
    let ids: Vec<String> = list["packets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|packet| packet["id"].as_str().unwrap().to_string())
        .collect();
    let mut answers = Vec::new();
    for id in ids {
        answers.push(untimed(get(format!("/api/v1/packets/{id}")).await));
    }
    // Latest first by when each was stored, which is a matter of
    // microseconds: by id, to compare.
    let packets = list["packets"].as_array_mut().unwrap();
    packets.sort_by_key(|packet| packet["id"].as_str().unwrap().to_string());
    answers.sort_by_key(|packet| packet["id"].as_str().unwrap().to_string());
    answers.insert(0, untimed(json!(packets)));
    // The nodes, in every order and by each filter.
    for query in [
        "sort=public_key",
        "sort=-name",
        "sort=last_seen_us&limit=1&offset=1",
        "search=monte",
        "search=MONTE",
        "type=repeater",
        "keys=00,ff",
    ] {
        let mut nodes = get(format!("/api/v1/nodes?{query}")).await;
        if query.starts_with("sort=last_seen") {
            // Which comes second by time is whichever was stored second.
            nodes["nodes"] = json!(nodes["nodes"].as_array().unwrap().len());
        }
        answers.push(untimed(nodes));
    }
    answers.push(get("/api/v1/nodes/facets".into()).await);
    // The repeater on its own, and what it is proven to have sent.
    let repeater = public_hex(&key(3)).to_lowercase();
    answers.push(untimed(get(format!("/api/v1/nodes/{repeater}")).await));
    let mut sent = get(format!("/api/v1/packets?from={repeater}")).await;
    let packets = sent["packets"].as_array_mut().unwrap();
    packets.sort_by_key(|packet| packet["id"].as_str().unwrap().to_string());
    answers.push(untimed(sent));
    // An observer's statistics, and what each sent and heard, by hour.
    let observer = public_hex(&key(1)).to_lowercase();
    answers.push(untimed(
        get(format!("/api/v1/nodes/{observer}/stats")).await,
    ));
    answers.push(untimed(
        get(format!("/api/v1/nodes/{observer}/packet_counts?heard=true")).await,
    ));
    answers.push(untimed(
        get(format!("/api/v1/nodes/{repeater}/packet_counts")).await,
    ));
    // What may be wrong with the repeater: how far its clock is off depends on
    // when this ran, so only whether it is behind.
    let mut checks = get(format!("/api/v1/nodes/{repeater}/checks")).await;
    for check in checks["checks"].as_array_mut().unwrap() {
        if check["check"] == "clock_off" {
            check["value"] = Value::Bool(check["value"].as_i64().unwrap() < 0);
        }
    }
    answers.push(checks);
    // Its predicted coverage, around its advert's position.
    answers.push(get(format!("/api/v1/nodes/{repeater}/coverage")).await);
    // Who the observer heard the repeater's adverts through, and who heard them.
    answers.push(untimed(
        get(format!("/api/v1/nodes/{observer}/neighbours")).await,
    ));
    answers.push(untimed(
        get(format!("/api/v1/nodes/{repeater}/neighbours")).await,
    ));
    answers.push(untimed(
        get(format!("/api/v1/nodes/{repeater}/reach")).await,
    ));
    // The mesh's links, and how many packets there are.
    answers.push(untimed(get("/api/v1/links".into()).await));
    answers.push(get("/api/v1/packets/count".into()).await);
    // The messages: all, by a name's piece, by a piece too short for the
    // index, by channel, and the channels.
    for query in ["", "search=BEA", "search=os", "channel=%23bueu"] {
        answers.push(untimed(get(format!("/api/v1/messages?{query}")).await));
    }
    answers.push(get("/api/v1/messages/channels".into()).await);
    // The stats.
    for path in [
        "stats/summary",
        "stats/packets",
        "stats/packets?by=route&bucket=day",
        "stats/messages",
        "stats/observers",
        "stats/paths",
        "snapshots/daily",
    ] {
        answers.push(untimed(get(format!("/api/v1/{path}")).await));
    }
    answers
}

/// A JSON value with the times taken out, which are whenever it ran.
fn untimed(mut value: Value) -> Value {
    match &mut value {
        Value::Object(map) => {
            map.retain(|key, _| !key.ends_with("_us"));
            for (_, value) in map.iter_mut() {
                *value = untimed(value.take());
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                *item = untimed(item.take());
            }
        }
        _ => {}
    }
    value
}
