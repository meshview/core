// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! What the API answers about what was ingested.

mod common;

use meshview_core::db::sqlite;
use serde_json::json;
use tempfile::TempDir;

#[tokio::test]
async fn the_packets_are_answered_as_read() {
    let dir = TempDir::new().unwrap();
    let pool = sqlite::open_for_writing(&dir.path().join("core.db"))
        .await
        .unwrap();
    common::mesh::scenario(pool.clone().into()).await;

    let answers = common::mesh::api_answers(pool.clone().into()).await;
    let list = answers[0].as_array().unwrap();
    assert_eq!(list.len(), 7);
    let (answers, nodes) = answers.split_at(8);

    // Two observers and the repeater; the observer that said its name, by it.
    let all = &nodes[0];
    assert_eq!(all["total"], 3);
    let names: Vec<_> = nodes[1]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["name"].clone())
        .collect();
    assert_eq!(
        names,
        [json!("Test Observer"), json!("Monte Faro"), json!(null)]
    );
    assert_eq!(nodes[2]["total"], 3);
    assert_eq!(nodes[2]["nodes"], 1);
    // In any case.
    assert_eq!(nodes[3]["total"], 1);
    assert_eq!(nodes[3], nodes[4]);
    assert_eq!(nodes[3]["nodes"][0]["type"], "repeater");
    assert_eq!(nodes[3]["nodes"][0]["lat"], 42.2);
    assert_eq!(nodes[5]["total"], 1);
    assert_eq!(nodes[6]["total"], 0);
    assert_eq!(
        nodes[7]["facets"]["type"],
        json!([{"value": "repeater", "count": 1}])
    );
    // The repeater: its last advert taken, and the two it signed, not the forged one.
    let repeater = &nodes[8];
    assert_eq!(repeater["name"], "Monte Faro");
    assert_eq!(repeater["type"], "repeater");
    assert_eq!(repeater["observer"], json!(null));
    assert_eq!(repeater["adverts_24h"], 2);
    let sent = nodes[9]["packets"].as_array().unwrap();
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|packet| packet["type"] == "ADVERT"));
    // The observer's two samples: the first, and the one after its restart.
    let stats = nodes[10]["stats"].as_array().unwrap();
    assert_eq!(stats.len(), 2);
    assert_eq!(stats[1]["uptime_secs"], 10);
    assert_eq!(stats[0]["noise_floor"], -115);
    // It heard four adverts: the first twice, the older and the forged one.
    let heard: i64 = nodes[11]["counts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|count| count["packets"].as_i64().unwrap())
        .sum();
    assert_eq!(heard, 4);
    // The repeater sent its two adverts, which may fall in two hours.
    let sent = nodes[12]["counts"].as_array().unwrap();
    assert!(sent.iter().all(|count| count["type"] == "ADVERT"));
    let sent: i64 = sent
        .iter()
        .map(|count| count["packets"].as_i64().unwrap())
        .sum();
    assert_eq!(sent, 2);
    // A point a bearing, every 5°, around it.
    assert_eq!(nodes[14]["perimeter"].as_array().unwrap().len(), 72);
    // The observer heard the repeater's adverts from the last hops of their
    // paths, with their SNR, each a prefix of a node not heard of.
    let heard: Vec<&str> = nodes[15]["neighbours"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["prefix"].as_str().unwrap())
        .collect();
    assert_eq!(heard, ["11", "c14f"]);
    assert_eq!(nodes[15]["neighbours"][1]["snr"]["best"], 11.2);
    // The repeater was heard by those hops and, straight, by the other observer.
    let neighbours = nodes[16]["neighbours"].as_array().unwrap();
    assert_eq!(neighbours.len(), 3);
    assert!(neighbours.iter().all(|entry| entry["hears_it"] == 1));
    let straight = common::mesh::public_hex(&common::mesh::key(2)).to_lowercase();
    assert!(
        neighbours
            .iter()
            .any(|entry| entry["node"]["public_key"] == straight.as_str())
    );
    // Its two adverts: the first observer heard both after a hop, the other
    // one straight.
    assert_eq!(nodes[17]["adverts"], 2);
    assert_eq!(nodes[17]["observers"][0]["heard"], 2);
    assert_eq!(nodes[17]["observers"][1]["min_hops"], 0);
    // The links between nodes known for sure: the repeater and the observer
    // that heard it straight; the hops of the paths are prefixes of nodes
    // not heard of.
    assert_eq!(nodes[18]["links"].as_array().unwrap().len(), 1);
    assert!(nodes[18]["unnamed"].as_i64().unwrap() > 0);
    assert!(nodes[19]["packets"].as_i64().unwrap() > 0);
    // Three messages read, latest first, as their senders said them.
    let said = |answer: &serde_json::Value| -> Vec<String> {
        answer["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|message| {
                format!(
                    "{}: {}",
                    message["sender"].as_str().unwrap(),
                    message["text"].as_str().unwrap()
                )
            })
            .collect()
    };
    assert_eq!(said(&nodes[20]).len(), 3);
    assert_eq!(said(&nodes[21]), ["Bea: probando"]);
    assert_eq!(said(&nodes[22]).len(), 2);
    assert_eq!(nodes[23]["messages"][0]["channel"], "#bueu");
    assert_eq!(
        nodes[24]["channels"],
        json!(["#bueu", "#galicia", "Public"])
    );
    // The stats, from the counts kept as the packets were heard.
    let summary = &nodes[25];
    assert_eq!(summary["messages"], 3);
    assert!(summary["packets"].as_i64().unwrap() > 0);
    assert!(summary["sightings"].as_i64().unwrap() >= summary["packets"].as_i64().unwrap());
    let total = |series: &serde_json::Value, field: &str| -> i64 {
        series["series"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row[field].as_i64().unwrap())
            .sum()
    };
    assert_eq!(
        total(&nodes[26], "packets"),
        summary["packets"].as_i64().unwrap()
    );
    assert_eq!(
        total(&nodes[27], "sightings"),
        summary["sightings"].as_i64().unwrap()
    );
    assert!(
        nodes[26]["series"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["key"] == "ADVERT")
    );
    assert!(
        nodes[27]["series"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["key"] == "FLOOD")
    );
    assert_eq!(total(&nodes[28], "messages"), 3);
    assert!(!nodes[29]["regions"].as_array().unwrap().is_empty());
    assert!(!nodes[30]["hash_sizes"].as_array().unwrap().is_empty());
    assert_eq!(nodes[31]["snapshots"], json!([]));
    // Its adverts are signed in 1970: a clock never set, and nothing else.
    assert_eq!(
        nodes[13]["checks"],
        json!([{"check": "clock_off", "severity": "warning", "value": true, "limit": null}])
    );
    assert!(
        all["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|node| node["is_observer"] == true)
            .count()
            == 2
    );

    // The advert, heard three times by two observers, along two paths.
    let advert = answers[1..]
        .iter()
        .find(|packet| packet["heard"] == 3)
        .unwrap();
    assert_eq!(advert["type"], "ADVERT");
    assert_eq!(advert["route"], "FLOOD");
    assert_eq!(advert["observers"], 2);
    assert_eq!(advert["hops"], 0);
    assert_eq!(advert["best_snr"], 11.2);
    assert_eq!(advert["decoded"]["verified"], true);
    assert_eq!(advert["decoded"]["node"]["name"], "Monte Faro");
    assert_eq!(advert["decoded"]["node"]["type"], "repeater");
    let sightings = advert["sightings"].as_array().unwrap();
    assert_eq!(sightings.len(), 3);
    let along = sightings.iter().find(|s| s["hops"] == 1).unwrap();
    assert_eq!(along["path"], json!([{"hash": "c14f", "nodes": []}]));
    assert_eq!(along["observer"]["name"], "Test Observer");

    // The forged one, as it is.
    assert!(
        answers[1..]
            .iter()
            .any(|packet| packet["type"] == "ADVERT" && packet["decoded"]["verified"] == false)
    );

    // The messages read, and the one that was not.
    let texts: Vec<_> = answers[1..]
        .iter()
        .filter_map(|packet| packet["decoded"]["text"].as_str())
        .collect();
    assert_eq!(texts.len(), 3);
    assert!(texts.contains(&"pasaos por #bueu"));
    let bueu = answers[1..]
        .iter()
        .find(|packet| packet["decoded"]["text"] == "probando")
        .unwrap();
    assert_eq!(bueu["decoded"]["channel"], "#bueu");
    assert_eq!(bueu["decoded"]["sender"], "Bea");
    // Its path's one hop is a prefix of the repeater's key? No: 0x22 is nobody's.
    assert_eq!(bueu["sightings"][0]["path"][0]["hash"], "22");
    assert!(
        answers[1..]
            .iter()
            .any(|packet| packet["type"] == "GRP_TXT" && packet["decoded"]["text"].is_null())
    );

    sqlite::close_writer(pool).await;
}

/// A node or a packet that is not there is a 404, said in the visitor's
/// language; one that is, its page.
#[tokio::test]
async fn a_node_or_packet_not_there_is_a_404() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use http_body_util::BodyExt;
    use meshview_core::app::Role;
    use meshview_core::config::Config;
    use meshview_core::db::Reader;
    use meshview_core::state::{AppState, CHECK_DATABASE, Readiness};
    use tower::ServiceExt;

    let dir = TempDir::new().unwrap();
    let pool = sqlite::open_for_writing(&dir.path().join("core.db"))
        .await
        .unwrap();
    common::mesh::scenario(pool.clone().into()).await;
    let state = AppState::new(
        std::sync::Arc::new(Readiness::new([CHECK_DATABASE])),
        Config::default(),
    );
    let _ = state.reader.set(Reader::new(pool.clone()));
    let app = meshview_core::web::router(Role::Serve, state);
    let get = async |uri: String| {
        app.clone()
            .oneshot(
                Request::get(uri)
                    .header(header::ACCEPT_LANGUAGE, "es")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    };

    let repeater = common::mesh::public_hex(&common::mesh::key(3));
    let packets = common::mesh::api_answers(pool.clone().into()).await;
    let packet = packets[0][0]["id"].as_str().unwrap().to_string();
    for (path, status) in [
        (format!("/node/{repeater}"), StatusCode::OK),
        (format!("/packet/{packet}"), StatusCode::OK),
        (format!("/node/{}", "00".repeat(32)), StatusCode::NOT_FOUND),
        ("/node/zzz".to_string(), StatusCode::NOT_FOUND),
        (
            "/packet/0000000000000000".to_string(),
            StatusCode::NOT_FOUND,
        ),
        ("/packet/123".to_string(), StatusCode::NOT_FOUND),
    ] {
        assert_eq!(get(path.clone()).await.status(), status, "{path}");
    }
    let text = |response: axum::response::Response| async move {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    };
    assert!(
        text(get("/node/zzz".into()).await)
            .await
            .contains("Nodo no encontrado")
    );
    // A node's page previews the node.
    let page = text(get(format!("/node/{repeater}")).await).await;
    let start = repeater[..8].to_lowercase();
    assert!(page.contains(r#"<meta property="og:title" content="Monte Faro">"#));
    assert!(page.contains(&format!(
        r#"<meta property="og:description" content="{start} · Repetidor">"#
    )));
    assert!(page.contains("/og-instance-node.png"));
    assert!(
        text(get("/packet/123".into()).await)
            .await
            .contains("Paquete no encontrado")
    );
    sqlite::close_writer(pool).await;
}
