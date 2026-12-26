// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! What the web pages need to know about this installation.

use crate::config::Config;
use crate::state::AppState;
use axum::Json;
use axum::extract::State;
use axum::http::header::{HeaderMap, VARY};
use axum::response::IntoResponse;
use serde::Serialize;
use utoipa::ToSchema;

const DEFAULT_TILE_URL: &str = "https://tile.openstreetmap.org/{z}/{x}/{y}.png";
const DEFAULT_TILE_ATTRIBUTION: &str =
    "&copy; <a href=\"https://www.openstreetmap.org/copyright\">OpenStreetMap</a> contributors";

#[derive(Debug, Serialize, ToSchema)]
pub struct SiteConfig {
    /// `[site]`, with the map's tiles resolved.
    pub site: Site,
    /// The broker the mesh is read from.
    pub mqtt: Mqtt,
    /// The daily cleanup.
    pub cleanup: Cleanup,
}

/// `[site]`, as the pages read it.
#[derive(Debug, Serialize, ToSchema)]
pub struct Site {
    /// The installation's domain, as configured; it is only shown.
    #[schema(example = "example.com")]
    pub domain: String,
    /// The language of the pages for whoever asks: the one chosen in the
    /// preferences, else the first their browser asks for that there is one
    /// for, else English. A code such as `es`.
    #[schema(example = "en")]
    pub language: String,
    /// The site's title, for the title bar and the headers.
    #[schema(example = "Meshview Core")]
    pub title: String,
    /// The tagline, for the page footer and description; empty when unset.
    pub message: String,
    /// The text of the banner every page shows until a visitor dismisses
    /// it; empty when unset.
    pub announcement: String,
    /// Whether to link the nodes page. The switches only hide links; the
    /// pages and the API answer either way.
    pub nodes: bool,
    /// Whether to link the chat.
    pub chat: bool,
    /// Whether to link the firehose, every packet.
    pub everything: bool,
    /// Whether to link the graphs.
    pub graphs: bool,
    /// Whether to link the statistics.
    pub stats: bool,
    /// Whether to link the top nodes.
    pub top: bool,
    /// Whether to link the map.
    pub map: bool,
    /// Whether to link this reference.
    pub api: bool,
    /// The map's bounds: latitude of the top left corner, in degrees.
    #[schema(example = 75.0)]
    pub map_top_left_lat: f64,
    /// Longitude of the top left corner.
    #[schema(example = -180.0)]
    pub map_top_left_lon: f64,
    /// Latitude of the bottom right corner.
    #[schema(example = -60.0)]
    pub map_bottom_right_lat: f64,
    /// Longitude of the bottom right corner.
    #[schema(example = 180.0)]
    pub map_bottom_right_lon: f64,
    /// Seconds between the map's refreshes; 0 or less, none.
    #[schema(example = 3)]
    pub map_interval: i64,
    /// The template of the tiles' addresses: the configured one, or
    /// OpenStreetMap's.
    #[schema(example = "https://tile.openstreetmap.org/{z}/{x}/{y}.png")]
    pub map_tile_url: String,
    /// The tiles' attribution, in HTML.
    #[schema(
        example = "&copy; <a href=\"https://www.openstreetmap.org/copyright\">OpenStreetMap</a> contributors"
    )]
    pub map_tile_attribution: String,
    /// The highest zoom the tiles have.
    #[schema(example = 19)]
    pub map_tile_max_zoom: u8,
    /// The name of the tiles in the map's layer picker.
    #[schema(example = "OpenStreetMap")]
    pub map_tile_name: String,
    /// Whether the tiles come from a server of the installation's own; the
    /// maps then leave out the OpenTopoMap layer too.
    pub map_tile_custom: bool,
    /// Seconds between the firehose's refreshes; 0 or less, none.
    #[schema(example = 3)]
    pub firehose_interval: i64,
    /// Meshview Core's version.
    #[schema(example = "0.1.0")]
    pub version: &'static str,
}

/// The broker, without its credentials.
#[derive(Debug, Serialize, ToSchema)]
pub struct Mqtt {
    /// The broker's host.
    #[schema(example = "mqtt.example.com")]
    pub server: String,
    /// The topics read.
    #[schema(example = json!(["meshcore/#"]))]
    pub topics: Vec<String>,
}

/// `[cleanup]`.
#[derive(Debug, Serialize, ToSchema)]
pub struct Cleanup {
    /// Whether old data is deleted every day.
    pub enabled: bool,
    /// How many days of data are kept.
    #[schema(example = 14)]
    pub days_to_keep: u32,
    /// The hour of the day it is done at, local time.
    #[schema(example = 2)]
    pub hour: u8,
    /// The minute of that hour.
    #[schema(example = 0)]
    pub minute: u8,
    /// Whether the database is vacuumed afterwards, to give the space back.
    pub vacuum: bool,
}

/// The host part of a URL template, lowercased and without a port, which is
/// what the tile layer is named after when nothing else names it. Templates such
/// as `{s}.tile.example.org` are not URLs a parser accepts, so this is by hand.
fn hostname(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = if let Some(bracketed) = host.strip_prefix('[') {
        bracketed.split(']').next()?
    } else {
        host.split(':').next()?
    };
    Some(host.to_lowercase()).filter(|host| !host.is_empty())
}

pub fn build(config: &Config) -> SiteConfig {
    let site = &config.site;
    let url = site.map_tile_url.trim();
    let custom = !url.is_empty();
    let attribution = site.map_tile_attribution.trim();
    let name = site.map_tile_name.trim();

    SiteConfig {
        site: Site {
            domain: site.domain.clone(),
            language: "en".into(),
            title: site.title.clone(),
            message: site.message.clone(),
            announcement: site.announcement.clone(),
            nodes: site.nodes,
            chat: site.chat,
            everything: site.everything,
            graphs: site.graphs,
            stats: site.stats,
            top: site.top,
            map: site.map,
            api: site.api,
            map_top_left_lat: site.map_top_left_lat,
            map_top_left_lon: site.map_top_left_lon,
            map_bottom_right_lat: site.map_bottom_right_lat,
            map_bottom_right_lon: site.map_bottom_right_lon,
            map_interval: site.map_interval,
            map_tile_url: if custom { url } else { DEFAULT_TILE_URL }.to_string(),
            map_tile_attribution: if custom || !attribution.is_empty() {
                attribution
            } else {
                DEFAULT_TILE_ATTRIBUTION
            }
            .to_string(),
            map_tile_max_zoom: site.map_tile_max_zoom.clamp(1, 22),
            map_tile_name: if !name.is_empty() {
                name.to_string()
            } else if custom {
                hostname(url).unwrap_or_else(|| "Map".to_string())
            } else {
                "OpenStreetMap".to_string()
            },
            map_tile_custom: custom,
            firehose_interval: site.firehose_interval,
            version: env!("CARGO_PKG_VERSION"),
        },
        mqtt: Mqtt {
            server: config.mqtt.server.clone(),
            topics: config.mqtt.topics.clone(),
        },
        cleanup: Cleanup {
            enabled: config.cleanup.enabled,
            days_to_keep: config.cleanup.days_to_keep,
            hour: config.cleanup.hour,
            minute: config.cleanup.minute,
            vacuum: config.cleanup.vacuum,
        },
    }
}

/// Site configuration
///
/// What the web pages need to know about this installation: its title and
/// texts, which links to show, the map's bounds and tiles, the broker it reads
/// (not its credentials) and when it cleans up.
///
/// The configuration is read at start: a change shows once the server is
/// restarted and the page reloaded.
#[utoipa::path(
    get,
    path = "/config",
    tag = "meta",
    responses((status = 200, description = "The configuration", body = SiteConfig))
)]
pub async fn config(State(state): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    let mut config = build(&state.config);
    config.site.language = super::lang::visitor_language(&headers, |code| {
        super::lang::available().iter().any(|known| known == code)
    });
    ([(VARY, super::lang::VARY_LANGUAGE)], Json(config))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_layers_are_named_after_their_host() {
        assert_eq!(
            hostname("https://{s}.Tiles.Example.org:8443/{z}/{x}/{y}.png").as_deref(),
            Some("{s}.tiles.example.org")
        );
        assert_eq!(hostname("http://user@[::1]:80/t").as_deref(), Some("::1"));
        assert_eq!(hostname("not a url"), None);
    }

    #[test]
    fn the_defaults_are_openstreetmap() {
        let built = build(&Config::default());
        assert_eq!(built.site.map_tile_url, DEFAULT_TILE_URL);
        assert_eq!(built.site.map_tile_name, "OpenStreetMap");
        assert!(!built.site.map_tile_custom);
        assert!(built.site.nodes);
        assert!(!built.cleanup.enabled);
    }
}
