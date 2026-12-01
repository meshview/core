// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

use axum::Json;
use serde::Serialize;
use utoipa::ToSchema;

/// Which build is answering.
#[derive(Debug, Serialize, ToSchema)]
pub struct Version {
    /// The version, as in Cargo.toml.
    #[schema(example = "0.1.0")]
    pub version: &'static str,
    /// The date of the commit it was built from, `unknown` when that was not
    /// known at build time.
    #[schema(example = "2026-11-11")]
    pub release_date: &'static str,
    /// The commit it was built from, or `unknown`.
    #[schema(example = "75279f5e2a0c4b0b8f1e3c4d5a6b7c8d9e0f1a2b")]
    pub git_revision: &'static str,
    /// Its first seven characters, or `unknown`.
    #[schema(example = "75279f5")]
    pub git_revision_short: &'static str,
    /// Which Meshview this is, always `core`, to tell it from the others that
    /// answer `/version` too: Meshview answers `rust`.
    #[schema(example = "core")]
    pub flavor: &'static str,
    /// The mesh network it reads, always `meshcore`: Meshview Core reads
    /// MeshCore and Meshview, Meshtastic, which answers `meshtastic`.
    #[schema(example = "meshcore")]
    pub network: &'static str,
}

pub const REVISION: &str = env!("MESHVIEW_GIT_REVISION");

/// What `network` says: the mesh network this reads.
pub const NETWORK: &str = "meshcore";

/// What `flavor` says. A token for clients to compare, not a name to show.
pub const FLAVOR: &str = "core";

/// The build: version, and the commit it was built from.
pub fn current() -> Version {
    Version {
        version: env!("CARGO_PKG_VERSION"),
        release_date: env!("MESHVIEW_GIT_DATE"),
        git_revision: REVISION,
        git_revision_short: if REVISION == "unknown" {
            REVISION
        } else {
            &REVISION[..REVISION.len().min(7)]
        },
        flavor: FLAVOR,
        network: NETWORK,
    }
}

/// Version
///
/// The version of Meshview Core answering, and the commit it was built from.
/// The commit is `unknown` when it was built from outside a Git checkout.
#[utoipa::path(
    get,
    path = "/version",
    tag = "meta",
    responses((status = 200, description = "The version", body = Version))
)]
pub async fn version() -> Json<Version> {
    Json(current())
}
