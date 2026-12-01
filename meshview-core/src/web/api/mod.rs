// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The API, version 1.

pub mod error;
pub mod params;

mod checks;
mod coverage;
mod health;
pub(crate) mod lang;
mod links;
mod messages;
mod nodes;
pub(crate) mod packets;
mod radio;
pub(crate) mod site_config;
pub mod version;

use crate::db::Reader;
use crate::state::AppState;
use error::ApiError;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

/// The routes under `/api/v1`. Paths are relative to it.
pub fn v1() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(site_config::config))
        .routes(routes!(lang::lang))
        .routes(routes!(packets::packets))
        .routes(routes!(packets::packet))
        .routes(routes!(nodes::nodes))
        .routes(routes!(nodes::facets))
        .routes(routes!(nodes::node))
        .routes(routes!(nodes::stats))
        .routes(routes!(nodes::packet_counts))
        .routes(routes!(checks::checks))
        .routes(routes!(coverage::coverage))
        .routes(routes!(radio::neighbours_of))
        .routes(routes!(radio::reach))
        .routes(routes!(links::links))
        .routes(routes!(packets::count))
        .routes(routes!(messages::messages))
        .routes(routes!(messages::channels))
}

/// The routes outside any version, at their own full paths.
pub fn unversioned() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(version::version))
        .routes(routes!(health::health))
}

impl AppState {
    /// The database to read from, or 503 while it is not ready.
    pub fn db(&self) -> Result<&Reader, ApiError> {
        self.reader.get().ok_or_else(ApiError::not_ready)
    }
}

/// Microseconds since the epoch, as every time in the database is.
pub(crate) fn now_us() -> i64 {
    jiff::Timestamp::now().as_microsecond()
}
