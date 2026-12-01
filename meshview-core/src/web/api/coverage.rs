// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! Where a node is predicted to be heard.

use super::error::{ApiError, ErrorBody};
use super::params::Params;
use crate::coverage::{self, Radio};
use crate::state::AppState;
use axum::Json;
use axum::extract::{Path, State};
use serde::Serialize;
use utoipa::ToSchema;

/// The most steps out to the radius: beyond this a prediction is too costly
/// to make on request.
const MAX_STEPS: f64 = 4000.0;

const DEFAULT_MIN_DBM: f64 = -130.0;
const DEFAULT_MAX_DBM: f64 = -80.0;

#[derive(Debug, Serialize, ToSchema)]
#[serde(untagged)]
pub enum Coverage {
    Perimeter {
        #[schema(example = "perimeter")]
        mode: &'static str,
        /// The threshold asked for.
        #[schema(example = -120.0)]
        threshold_dbm: f64,
        /// `[latitude, longitude]` in degrees: for each bearing, every 5°,
        /// the furthest point that reaches the threshold; none when nowhere
        /// does. The first point is not repeated at the end: it is not a
        /// closed GeoJSON polygon.
        #[schema(value_type = Vec<Vec<f64>>, example = json!([[42.9581, -8.4], [42.958, -8.3934]]))]
        perimeter: Vec<(f64, f64)>,
    },
    Heatmap {
        #[schema(example = "heatmap")]
        mode: &'static str,
        /// The weakest power among the points, or -130 if none is weaker:
        /// the bottom of a colour scale.
        #[schema(example = -130.0)]
        min_dbm: f64,
        /// The strongest power among the points, or -80 if none is
        /// stronger: the top of a colour scale.
        #[schema(example = -62.4)]
        max_dbm: f64,
        /// `[latitude, longitude, received_power_dbm]`, latitude and
        /// longitude in degrees, by distance and then bearing.
        #[schema(value_type = Vec<Vec<f64>>, example = json!([[42.609, -8.4, -62.4]]))]
        points: Vec<(f64, f64, f64)>,
    },
}

/// Predicted coverage
///
/// Where a node is predicted to be heard, from the ITS Irregular Terrain Model
/// in area mode over average, hilly ground: by default the outline, the
/// furthest point every 5° where the power received still reaches
/// `threshold_dbm`; with any other `mode`, the power received at every point
/// sampled.
///
/// It is a prediction from the model, centred on the position of the node's
/// advert, or failing that the one it gives as an observer, not a measure of
/// where it was heard, and it knows nothing of the actual terrain. Points are
/// sampled every 5° of bearing and every `step_km` from 1 km, or `step_km` if
/// further, out to `radius_km`: a smaller step costs more to compute. Every
/// number has to be finite and within its range, ends included.
///
/// An empty outline or list of points is an answer too: nowhere reaches the
/// threshold, or the model has no answer for the inputs, as with an antenna 0
/// m high.
#[utoipa::path(
    get,
    path = "/nodes/{key}/coverage",
    tag = "nodes",
    params(
        ("key" = String, Path, description = "The node's public key, in hexadecimal. It needs a position."),
        ("mode" = Option<String>, Query, description = "`perimeter` (the default), or anything else for every point."),
        ("freq_mhz" = Option<f64>, Query, description = "Frequency, 1 to 10000 MHz. Default: the one most observers say they listen on, or 915, the firmware's, when none says."),
        ("tx_dbm" = Option<f64>, Query, description = "Transmitted power, -50 to 60 dBm. Default 22, what most boards send at."),
        ("tx_height_m" = Option<f64>, Query, description = "Height of the node's antenna, 0 to 1000 m. Default 5."),
        ("rx_height_m" = Option<f64>, Query, description = "Height of a receiving antenna, 0 to 1000 m. Default 1.5."),
        ("radius_km" = Option<f64>, Query, description = "How far out to look, 1 to 200 km. Default 40."),
        ("step_km" = Option<f64>, Query, description = "The step out, 0.05 to 50 km, at most 4000 to the radius. Default 0.25."),
        ("reliability" = Option<f64>, Query, description = "The fraction of time and locations to be heard in, 0.01 to 0.99. Default 0.5."),
        ("threshold_dbm" = Option<f64>, Query, description = "The weakest power that counts as heard, -200 to 0 dBm. Default -120. Checked, but not used, for the points."),
    ),
    responses(
        (status = 200, description = "The prediction", body = Coverage),
        (status = 400, description = "A parameter is not a number or out of its range", body = ErrorBody),
        (status = 404, description = "No such node, or it has no position", body = ErrorBody),
        (status = 500, description = "It could not be computed", body = ErrorBody),
    )
)]
pub async fn coverage(
    State(state): State<AppState>,
    Path(key): Path<String>,
    params: Params,
) -> Result<Json<Coverage>, ApiError> {
    let key = super::nodes::path_key(&key)?;
    let freq_given = params.get("freq_mhz").is_some_and(|raw| !raw.is_empty());
    let mut freq_mhz = params.number("freq_mhz", coverage::DEFAULT_FREQ_MHZ, 1.0, 10000.0)?;
    let tx_dbm = params.number("tx_dbm", coverage::DEFAULT_TX_DBM, -50.0, 60.0)?;
    let tx_height_m = params.number("tx_height_m", 5.0, 0.0, 1000.0)?;
    let rx_height_m = params.number("rx_height_m", 1.5, 0.0, 1000.0)?;
    let radius_km = params.number("radius_km", 40.0, 1.0, 200.0)?;
    let step_km = params.number("step_km", 0.25, 0.05, 50.0)?;
    let reliability = params.number("reliability", 0.5, 0.01, 0.99)?;
    let threshold_dbm = params.number("threshold_dbm", -120.0, -200.0, 0.0)?;
    if radius_km / step_km > MAX_STEPS {
        return Err(ApiError::bad_request(
            "radius_km / step_km must not exceed 4000",
        ));
    }

    let db = state.db()?;
    let internal = |e| ApiError::internal("Failed to compute coverage", &e);
    let node = db.node(&key).await.map_err(internal)?;
    let Some((lat, lon)) = node.and_then(|node| match (node.lat, node.lon) {
        (Some(lat), Some(lon)) => Some((lat, lon)),
        _ => Some((node.observer_lat?, node.observer_lon?)),
    }) else {
        return Err(ApiError::not_found("Node not found or missing location"));
    };
    if !freq_given {
        freq_mhz =
            coverage::mesh_frequency_mhz(&db.observer_frequencies().await.map_err(internal)?);
    }

    let radio = Radio {
        lat,
        lon,
        freq_mhz,
        tx_dbm,
        tx_height_m,
        rx_height_m,
        radius_km,
        step_km,
        reliability,
    };
    let perimeter_mode = params.get("mode").unwrap_or("perimeter") == "perimeter";

    // Pure computation, hundreds of model runs: off the threads serving
    // requests.
    let answer = tokio::task::spawn_blocking(move || {
        if perimeter_mode {
            Coverage::Perimeter {
                mode: "perimeter",
                threshold_dbm,
                perimeter: coverage::perimeter(&radio, threshold_dbm),
            }
        } else {
            let points = coverage::heatmap(&radio);
            Coverage::Heatmap {
                mode: "heatmap",
                min_dbm: points.iter().map(|p| p.2).fold(DEFAULT_MIN_DBM, f64::min),
                max_dbm: points.iter().map(|p| p.2).fold(DEFAULT_MAX_DBM, f64::max),
                points,
            }
        }
    })
    .await
    .map_err(|e| ApiError::internal("Failed to compute coverage", &anyhow::anyhow!(e)))?;

    Ok(Json(answer))
}
