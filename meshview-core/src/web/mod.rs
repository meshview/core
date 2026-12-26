// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! HTTP: the web pages, the API, its reference, and the probes.
//!
//! The API lives under `/api/v1`, and every route is declared through utoipa's
//! router, so the reference at `/api/docs` is built from the same calls that
//! register the handlers and cannot drift from them.
//!
//! Outside the version: the reference itself, which documents whatever versions
//! there are, and the probes, whose contract has nothing in it that could change.

pub mod api;
mod health;
mod pages;
mod reference;

use crate::app::Role;
use crate::state::AppState;
use crate::web::api::lang;
use crate::web::api::params::Params;
use axum::Router;
use axum::http::header::{CONTENT_TYPE, HeaderMap, HeaderValue, VARY};
use axum::http::{Extensions, StatusCode, Version};
use axum::response::{Html, Response};
use axum::routing::get;
use bytes::Bytes;
use std::collections::BTreeMap;
use std::sync::Arc;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{Predicate, SizeAbove};
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use utoipa_scalar::Scalar;

/// Where the reference is served.
const DOCS_PATH: &str = "/api/docs";

/// Where the document behind it is served, for clients and code generators.
const OPENAPI_PATH: &str = "/api/openapi.json";

/// The smallest body worth compressing, in bytes.
const COMPRESS_FROM: u64 = 1024;

/// The current version of the API.
const CURRENT_VERSION: &str = "v1";

/// The language the reference is written in, and answered in when no other is
/// asked for or there is no catalog for the one asked for.
const REFERENCE_LANGUAGE: &str = "en";

/// Scalar's page with a title of our own, the sidebar listing paths rather
/// than summaries, as a reference is navigated by URL, and Scalar's own words
/// in the visitor's language. Scalar is pinned, so that the page does not change
/// under us from one day to the next.
const SCALAR_HTML: &str = r#"<!doctype html>
<html>
  <head>
    <title>Meshview Core API</title>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
  </head>
  <body>
    <script
      id="api-reference"
      type="application/json"
      data-configuration='{"operationTitleSource":"path","localization":{"locale":"$locale"}}'
    >$spec</script>
    <script src="https://cdn.jsdelivr.net/npm/@scalar/api-reference@1.76.4"></script>
  </body>
</html>
"#;

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Meshview Core",
        description = include_str!("../../assets/api/intro.md"),
        license(name = "AGPL-3.0-or-later", identifier = "AGPL-3.0-or-later"),
    ),
    tags(
        (name = "health", description = "Whether the process can serve"),
        (name = "meta", description = "What is answering"),
        (name = "nodes", description = "The nodes of the mesh"),
        (name = "packets", description = "The packets, and who heard them"),
        (name = "messages", description = "The messages of the group channels read"),
        (name = "stats", description = "What the mesh did, hour by hour and day by day"),
    ),
)]
struct Reference;

/// The routes for a process with this role.
///
/// Every role answers the probes. Only one that serves the web also has the API
/// and its reference: an ingester listens only so that it can be probed.
pub fn router(role: Role, state: AppState) -> Router {
    let (router, mut reference) = assemble(role);

    let router = if role.serves() {
        reference.info.contact = state.config.site.contact().map(|contact| {
            let mut told = utoipa::openapi::info::Contact::new();
            told.name = contact.name.map(str::to_string);
            told.email = contact.email.map(str::to_string);
            told.url = contact.url.map(str::to_string);
            told
        });
        let documents = Arc::new(documents(&reference, &state.config.site));
        // The reference's page in each language, Scalar's words in it too.
        let pages: Arc<BTreeMap<String, String>> = Arc::new(
            documents
                .iter()
                .map(|(code, document)| {
                    let page: serde_json::Value = serde_json::from_slice(document)
                        .expect("the reference was just serialized");
                    // Scalar has no Galician: Spanish is closer than English.
                    let locale = if code == "gl" { "es" } else { code };
                    let html = SCALAR_HTML.replace("$locale", locale);
                    (code.clone(), Scalar::new(page).custom_html(html).to_html())
                })
                .collect(),
        );
        let visitor = |documents: &BTreeMap<String, Bytes>, headers: &HeaderMap| {
            lang::visitor_language(headers, |code| documents.contains_key(code))
        };
        let in_language = Arc::clone(&documents);
        router
            .route(
                DOCS_PATH,
                get(move |headers: HeaderMap| async move {
                    let code = visitor(&in_language, &headers);
                    let html = pages.get(&code).unwrap_or(&pages[REFERENCE_LANGUAGE]);
                    ([(VARY, lang::VARY_LANGUAGE)], Html(html.clone()))
                }),
            )
            .route(
                OPENAPI_PATH,
                get(move |headers: HeaderMap, params: Params| async move {
                    let code = match params.get("lang").filter(|code| !code.is_empty()) {
                        Some(code) => code.to_string(),
                        None => visitor(&documents, &headers),
                    };
                    let body = documents
                        .get(&code)
                        .unwrap_or(&documents[REFERENCE_LANGUAGE])
                        .clone();
                    (
                        [
                            (CONTENT_TYPE, HeaderValue::from_static("application/json")),
                            (VARY, lang::VARY_LANGUAGE),
                        ],
                        body,
                    )
                }),
            )
            .merge(
                pages::router(&state.config)
                    .expect("the pages are built in and render with any configuration"),
            )
            .layer(compression())
    } else {
        router
    };
    let router = if state.config.logging.access_log {
        router.layer(axum::middleware::from_fn(access_log))
    } else {
        router
    };

    router.with_state(state)
}

/// The reference serialized in each language there is a catalog for, and in
/// its own, with the site named where it is asked to be credited.
fn documents(
    reference: &utoipa::openapi::OpenApi,
    site: &crate::config::Site,
) -> BTreeMap<String, Bytes> {
    let english = serde_json::to_value(reference).expect("the reference serializes");
    let mut documents: BTreeMap<String, serde_json::Value> = reference::catalogs()
        .into_iter()
        .map(|(code, catalog)| (code, reference::translate(&english, &catalog)))
        .collect();
    documents.insert(REFERENCE_LANGUAGE.to_string(), english);
    // After the translation, which looks the text up as it is written.
    let credit = credited(site);
    documents
        .into_iter()
        .map(|(code, mut document)| {
            if let Some(serde_json::Value::String(intro)) =
                document.pointer_mut("/info/description")
            {
                *intro = intro.replace(SITE_MARK, &credit);
            }
            (code, Bytes::from(document.to_string()))
        })
        .collect()
}

/// Where the introduction names the site, to be credited as the data's source.
const SITE_MARK: &str = "{site}";

/// The site as the introduction names it, in Markdown: its title, in bold,
/// and its address; either alone when there is only that, and Meshview's
/// name when there is neither.
fn credited(site: &crate::config::Site) -> String {
    let title: String = site
        .title
        .trim()
        .chars()
        .flat_map(|c| {
            let escape = matches!(c, '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '>' | '#');
            escape.then_some('\\').into_iter().chain([c])
        })
        .collect();
    match (title.is_empty(), site.address()) {
        (false, Some(address)) => format!("**{title}** (<{address}>)"),
        (false, None) => format!("**{title}**"),
        (true, Some(address)) => format!("<{address}>"),
        (true, None) => "**Meshview Core**".to_string(),
    }
}

/// `[logging] access_log`: a line for every request, with how it was answered
/// and how long that took.
async fn access_log(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let method = request.method().clone();
    let uri = request.uri().clone();
    let started = std::time::Instant::now();
    let response = next.run(request).await;
    tracing::info!(
        target: "meshview_core::access",
        "{method} {uri} {} {:.1} ms",
        response.status().as_u16(),
        started.elapsed().as_secs_f64() * 1000.0
    );
    response
}

/// Gzip for what is worth compressing, as the Python version did: JSON, SVG,
/// HTML, Markdown and plain text, from a kilobyte up, and the pages' scripts
/// and styles too, which it did not compress. Unlike it, the client's
/// `Accept-Encoding` is read properly, quality values included.
fn compression() -> CompressionLayer<impl Predicate> {
    const TYPES: &[&str] = &[
        "application/json",
        "application/javascript",
        "image/svg+xml",
        "text/css",
        "text/html",
        "text/javascript",
        "text/markdown",
        "text/plain",
    ];
    let worth_it = |_: StatusCode, _: Version, headers: &HeaderMap, _: &Extensions| {
        headers
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(|value| value.split(';').next().unwrap_or("").trim())
            .is_some_and(|mime| TYPES.contains(&mime))
    };
    CompressionLayer::new()
        .gzip(true)
        .compress_when(SizeAbove::new(COMPRESS_FROM).and(worth_it))
}

/// The routes and the document describing them, built by the same calls.
pub fn assemble(role: Role) -> (Router<AppState>, utoipa::openapi::OpenApi) {
    let router = OpenApiRouter::with_openapi(Reference::openapi()).routes(routes!(health::livez));
    let router = router.routes(routes!(health::readyz));

    let router = if role.serves() {
        router
            .merge(api::unversioned())
            .nest(&format!("/api/{CURRENT_VERSION}"), v1())
    } else {
        router
    };

    router.split_for_parts()
}

/// The first version of the API. Paths are relative to it.
fn v1() -> OpenApiRouter<AppState> {
    api::v1()
}
