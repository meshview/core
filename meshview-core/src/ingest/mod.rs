// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! Reading the mesh from an MQTT broker into the database.
//!
//! MQTT 5 or 3.1.1: the brokers MeshCore observers publish to are reached by
//! small firmwares and scripts, and some of them, such as Mesh Galicia's,
//! refuse MQTT 5 outright. By default MQTT 5 is tried first and 3.1.1 after,
//! and whichever the broker takes is kept. Over TCP or over a WebSocket, as
//! many of them are only reachable through a web server.
//!
//! Two tasks: one keeps the connection to the broker and does nothing but take
//! messages off it, and the other opens and stores them. Kept apart so that a
//! slow write — the database busy with a cleanup, say — never stops the
//! connection from answering the broker's keep-alives, which would cost a
//! reconnection and every message sent in the meantime.

pub mod hashtags;
pub mod store;

use crate::config::{self, Config, Protocol};
use crate::state::{CHECK_MQTT, Readiness};
use anyhow::{Context, Result, bail};
use bytes::Bytes;
use lora_mqtt::{Broker, Event, Options, Version};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ClientConfig, RootCertStore};
use std::hash::{BuildHasher, RandomState};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use store::Store;
use tokio::sync::{mpsc, watch};
use tracing::{error, info, warn};

/// How long to wait before connecting again after losing the broker, at first;
/// each failure in a row doubles it, up to the longest.
const RECONNECT_DELAY: Duration = Duration::from_secs(1);
const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(60);

/// How long a connection has to last to count as good again, and bring the
/// wait back to the first: one the broker accepts only to break at once, as
/// over a message it should not have sent, is still a failure.
const GOOD_CONNECTION: Duration = Duration::from_secs(60);

/// What paho asks the broker for, as Meshview does.
const KEEP_ALIVE: Duration = Duration::from_secs(60);

/// The largest message taken from the broker. Far beyond any real one: a
/// MeshCore packet is at most 255 bytes, a few hundred characters of JSON
/// around its hex. MQTT 5 tells the broker, which then drops a larger message
/// rather than sending it; in MQTT 3.1.1 one that arrives is skipped.
const MAX_INCOMING: u32 = 64 * 1024;

/// Messages waiting to be stored before new ones are dropped. At the few a
/// second a busy mesh sends, minutes' worth.
const BACKLOG: usize = 10_000;

/// How often the count of messages processed is logged.
const REPORT_EVERY: u64 = 10_000;

/// The `[mqtt]` section.
#[derive(Debug, Clone)]
pub struct Settings {
    pub server: String,
    pub port: u16,
    pub transport: config::Transport,
    pub protocol: Protocol,
    pub path: String,
    pub username: Option<String>,
    pub password: Option<String>,
    pub topics: Vec<String>,
    pub tls: Option<Tls>,
}

/// TLS to the broker.
#[derive(Debug, Clone, Default)]
pub struct Tls {
    /// Trust only the certificates in this PEM file instead of the public roots,
    /// for a broker with a certificate of its own making.
    pub ca_file: Option<PathBuf>,
    /// A client certificate and its key, both PEM, for a broker that asks for
    /// one.
    pub client_cert: Option<PathBuf>,
    pub client_key: Option<PathBuf>,
}

impl Settings {
    pub fn from_config(config: &Config) -> Result<Self> {
        let mqtt = &config.mqtt;
        let text = |value: &str| {
            Some(value.trim())
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let path = |value: &str| text(value).map(PathBuf::from);

        let Some(server) = text(&mqtt.server) else {
            bail!("[mqtt] server is required to ingest");
        };
        if mqtt.topics.is_empty() {
            bail!("[mqtt] topics is empty: there would be nothing to ingest");
        }

        let tls = if mqtt.tls {
            let tls = Tls {
                ca_file: path(&mqtt.tls_ca_file),
                client_cert: path(&mqtt.tls_client_cert),
                client_key: path(&mqtt.tls_client_key),
            };
            if tls.client_cert.is_some() != tls.client_key.is_some() {
                bail!("[mqtt] tls_client_cert and tls_client_key go together");
            }
            Some(tls)
        } else {
            None
        };

        let path = mqtt.path.trim();
        let path = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        };

        Ok(Self {
            server,
            port: mqtt.port(),
            transport: mqtt.transport,
            protocol: mqtt.protocol,
            path,
            username: text(&mqtt.username),
            password: text(&mqtt.password),
            topics: mqtt.topics.clone(),
            tls,
        })
    }

    /// Where the broker is, as the log says it.
    fn address(&self) -> String {
        match self.transport {
            config::Transport::Tcp => format!("{}:{}", self.server, self.port),
            config::Transport::Websocket => {
                let scheme = if self.tls.is_some() { "wss" } else { "ws" };
                format!("{scheme}://{}:{}{}", self.server, self.port, self.path)
            }
        }
    }

    /// Where the broker is, and how it is reached.
    fn broker(&self) -> Result<Broker> {
        let mut broker = Broker::new(self.server.clone(), self.port);
        if let Some(tls) = &self.tls {
            broker = broker.tls(Arc::new(tls.client_config()?));
        }
        if self.transport == config::Transport::Websocket {
            broker = broker.websocket(self.path.clone());
        }
        Ok(broker)
    }

    /// How to connect, in the version asked for.
    fn options(&self, version: Version) -> Options {
        // A client id of its own every start: two ingesters with the same one
        // would keep throwing each other off.
        let id = format!(
            "meshview-core-{}",
            RandomState::new().hash_one(Instant::now()) as u16
        );
        let mut options = Options::new(id);
        options.version = version;
        options.username = self.username.clone();
        options.password = self.password.clone();
        options.keep_alive = KEEP_ALIVE;
        options.max_packet = MAX_INCOMING;
        options
    }
}

/// The other version, for a broker that has not taken one.
fn other(version: Version) -> Version {
    match version {
        Version::V5 => Version::V311,
        Version::V311 => Version::V5,
    }
}

impl Tls {
    fn client_config(&self) -> Result<ClientConfig> {
        let mut roots = RootCertStore::empty();
        match &self.ca_file {
            Some(file) => {
                for cert in CertificateDer::pem_file_iter(file)
                    .with_context(|| format!("reading {}", file.display()))?
                {
                    roots
                        .add(cert.with_context(|| format!("reading {}", file.display()))?)
                        .with_context(|| format!("a certificate in {}", file.display()))?;
                }
                if roots.is_empty() {
                    bail!("{} has no certificates in it", file.display());
                }
            }
            None => roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
        }

        // ring, which rustls 0.23.48 deprecates for having no post-quantum key
        // exchange; no broker asks for one yet, and aws-lc wants cmake.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let builder = ClientConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .context("setting up TLS")?
            .with_root_certificates(roots);

        let config = match (&self.client_cert, &self.client_key) {
            (Some(cert), Some(key)) => {
                let chain = CertificateDer::pem_file_iter(cert)
                    .and_then(Iterator::collect::<Result<Vec<_>, _>>)
                    .with_context(|| format!("reading {}", cert.display()))?;
                let key = PrivateKeyDer::from_pem_file(key)
                    .with_context(|| format!("reading {}", key.display()))?;
                builder
                    .with_client_auth_cert(chain, key)
                    .context("the client certificate and key")?
            }
            _ => builder.with_no_client_auth(),
        };
        Ok(config)
    }
}

/// Ingests until told to stop.
pub async fn run(
    settings: Settings,
    store: Store,
    readiness: Arc<Readiness>,
    mut stopping: watch::Receiver<bool>,
) -> Result<()> {
    let (queue, backlog) = mpsc::channel(BACKLOG);
    let mut writer = tokio::spawn(store_messages(backlog, store));

    info!(
        "Starting MQTT ingestion from {}{}",
        settings.address(),
        if settings.tls.is_some() {
            " over TLS"
        } else {
            ""
        }
    );

    // With `auto`, MQTT 5 until the broker has taken one or the other; then
    // that one for good.
    let mut version = match settings.protocol {
        Protocol::V311 => Version::V311,
        Protocol::Auto | Protocol::V5 => Version::V5,
    };
    let mut settled = settings.protocol != Protocol::Auto;
    let broker = settings.broker()?;

    let mut dropped: u64 = 0;
    let mut delay: Option<Duration> = None;
    'connecting: loop {
        let options = settings.options(version);
        let connected = tokio::select! {
            connected = lora_mqtt::connect(&broker, &options) => connected,
            _ = stopping.wait_for(|stop| *stop) => break,
        };
        let (error, lasted) = match connected {
            Ok(mut client) => {
                info!(
                    "Connected to MQTT broker at {} with {version}",
                    settings.address()
                );
                settled = true;
                // A clean session forgets what it subscribed to, so every
                // connection subscribes again.
                for topic in &settings.topics {
                    info!("Subscribing to: {topic}");
                    if let Err(e) = client.subscribe(topic) {
                        error!("could not subscribe to {topic}: {e}");
                    }
                }
                readiness.set(CHECK_MQTT, true);
                let connected_at = Instant::now();
                let error = loop {
                    let event = tokio::select! {
                        event = client.next() => Some(event),
                        _ = stopping.wait_for(|stop| *stop) => None,
                    };
                    let Some(event) = event else {
                        readiness.set(CHECK_MQTT, false);
                        client.disconnect().await;
                        break 'connecting;
                    };
                    match event {
                        Ok(Event::Message(message)) => {
                            let message = (message.topic, Bytes::from(message.payload));
                            if queue.try_send(message).is_err() {
                                dropped += 1;
                                if dropped.is_power_of_two() {
                                    warn!(
                                        "the database is not keeping up: {dropped} messages dropped so far"
                                    );
                                }
                            }
                        }
                        Ok(Event::Refused { topic, reason }) => {
                            error!("the broker refused the subscription to {topic}: {reason}");
                        }
                        Ok(_) => {}
                        Err(e) => break e,
                    }
                };
                readiness.set(CHECK_MQTT, false);
                (error, Some(connected_at.elapsed()))
            }
            Err(e) => (e, None),
        };

        let wait = next_delay(delay, lasted);
        delay = Some(wait);
        error!(
            "MQTT error: {error}, reconnecting in {}s...",
            wait.as_secs()
        );
        // A broker that has never taken this version may take the other: some
        // refuse MQTT 5, a few only speak it.
        if !settled {
            let other = other(version);
            info!("The broker has not taken {version} yet; trying {other}");
            version = other;
        }
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = stopping.wait_for(|stop| *stop) => break,
        }
    }
    readiness.set(CHECK_MQTT, false);

    // What has arrived is stored, as long as that does not take longer than a
    // container runtime would wait.
    drop(queue);
    match tokio::time::timeout(crate::app::DRAIN_GRACE, &mut writer).await {
        Ok(result) => result.context("the storing task")?,
        Err(_) => {
            writer.abort();
            warn!(
                "still storing after {:?}; the messages left are lost",
                crate::app::DRAIN_GRACE
            );
        }
    }
    Ok(())
}

/// How long to wait after a failure, given the wait before it, if there was
/// one, and how long the connection lasted, if there was one: the first wait
/// for the first failure and after a connection that lasted, twice the last
/// otherwise.
fn next_delay(last: Option<Duration>, lasted: Option<Duration>) -> Duration {
    match last {
        Some(last) if !lasted.is_some_and(|lasted| lasted >= GOOD_CONNECTION) => {
            (last * 2).min(MAX_RECONNECT_DELAY)
        }
        _ => RECONNECT_DELAY,
    }
}

/// Stores what the connection hands over, one message at a time.
async fn store_messages(mut backlog: mpsc::Receiver<(String, bytes::Bytes)>, mut store: Store) {
    let started = Instant::now();
    let mut processed: u64 = 0;

    while let Some((topic, payload)) = backlog.recv().await {
        processed += 1;
        if processed.is_multiple_of(REPORT_EVERY) {
            let rate = processed as f64 / started.elapsed().as_secs_f64().max(f64::EPSILON);
            info!("Processed {processed} messages so far... ({rate:.2} msg/sec)");
        }

        // One bad or unexpected message must not stop ingestion for everyone.
        if let Err(e) = store.process(&topic, &payload).await {
            error!("Failed to store a message from topic {topic:?}; skipping it: {e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_in_a_row_wait_longer_each_time() {
        let second = Duration::from_secs(1);
        assert_eq!(next_delay(None, None), second);
        // Never connected, or broken at once: twice as long, up to a minute.
        assert_eq!(next_delay(Some(second), None), 2 * second);
        assert_eq!(
            next_delay(Some(2 * second), Some(second / 1000)),
            4 * second
        );
        assert_eq!(next_delay(Some(32 * second), None), MAX_RECONNECT_DELAY);
        assert_eq!(
            next_delay(Some(MAX_RECONNECT_DELAY), None),
            MAX_RECONNECT_DELAY
        );
        // A connection that lasted starts over.
        let lasted = Some(GOOD_CONNECTION);
        assert_eq!(
            next_delay(Some(MAX_RECONNECT_DELAY), lasted),
            RECONNECT_DELAY
        );
    }

    #[test]
    fn the_sample_mqtt_section_is_enough() {
        let config = Config::parse(include_str!("../../../sample.config.toml")).unwrap();
        let settings = Settings::from_config(&config).unwrap();

        assert_eq!(settings.port, 1883);
        assert_eq!(settings.topics.len(), 1);
        // Empty credentials are none.
        assert_eq!(settings.username, None);
        assert!(settings.tls.is_none());
    }

    #[test]
    fn tls_moves_the_default_port_and_builds_a_client() {
        let config = Config::parse("[mqtt]\nserver = \"broker\"\ntls = true\n").unwrap();
        let settings = Settings::from_config(&config).unwrap();

        assert_eq!(settings.port, 8883);
        assert!(settings.broker().unwrap().tls.is_some());
    }

    #[test]
    fn a_websocket_is_addressed_by_url() {
        let config = Config::parse(
            "[mqtt]\nserver = \"mqtt.example.org\"\ntransport = \"websocket\"\ntls = true\n\
             path = \"mqtt\"\n",
        )
        .unwrap();
        let settings = Settings::from_config(&config).unwrap();

        assert_eq!(settings.address(), "wss://mqtt.example.org:443/mqtt");
        let broker = settings.broker().unwrap();
        assert_eq!(broker.websocket.as_deref(), Some("/mqtt"));
        assert!(broker.tls.is_some());
    }

    #[test]
    fn a_client_certificate_needs_its_key() {
        let config =
            Config::parse("[mqtt]\nserver = \"broker\"\ntls = true\ntls_client_cert = \"c.pem\"\n")
                .unwrap();
        assert!(Settings::from_config(&config).is_err());
    }

    #[test]
    fn ingesting_needs_a_server_and_topics() {
        let no_topics = Config::parse("[mqtt]\nserver = \"broker\"\ntopics = []\n").unwrap();
        assert!(Settings::from_config(&no_topics).is_err());
        let no_server = Config::parse("[mqtt]\ntopics = [\"meshcore/#\"]\n").unwrap();
        assert!(Settings::from_config(&no_server).is_err());
    }
}
