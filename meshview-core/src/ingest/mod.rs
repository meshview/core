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

pub mod eyeballs;
pub mod hashtags;
pub mod store;

use crate::config::{self, Config, Protocol};
use crate::state::{CHECK_MQTT, Readiness};
use anyhow::{Context, Result, bail};
use bytes::Bytes;
use rumqttc::v5::mqttbytes::v5::Packet as Packet5;
use rumqttc::{Outgoing, Packet, QoS, TlsConfiguration, Transport};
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

/// How long the broker gets to hear that this client is leaving.
const DISCONNECT_GRACE: Duration = Duration::from_secs(1);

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
/// rather than sending it; MQTT 3.1.1 cannot, and one that arrives breaks the
/// connection.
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

    /// The client, of the version asked for, through the proxy at `proxy`
    /// when there is one.
    fn client(&self, version: Version, proxy: Option<std::net::SocketAddr>) -> Result<Client> {
        // A client id of its own every start: two ingesters with the same one
        // would keep throwing each other off.
        let id = format!(
            "meshview-core-{}",
            RandomState::new().hash_one(Instant::now()) as u16
        );
        // Over a WebSocket, the client takes the whole address from the host.
        let host = match self.transport {
            config::Transport::Tcp => self.server.clone(),
            config::Transport::Websocket => self.address(),
        };
        let tls = || -> Result<TlsConfiguration> {
            let tls = self.tls.as_ref().expect("only asked for with TLS");
            Ok(TlsConfiguration::Rustls(Arc::new(tls.client_config()?)))
        };
        let transport = match (self.transport, self.tls.is_some()) {
            (config::Transport::Tcp, false) => Transport::Tcp,
            (config::Transport::Tcp, true) => Transport::tls_with_config(tls()?),
            (config::Transport::Websocket, false) => Transport::Ws,
            (config::Transport::Websocket, true) => Transport::wss_with_config(tls()?),
        };
        let proxy = proxy.map(|addr| rumqttc::Proxy {
            ty: rumqttc::ProxyType::Http,
            auth: rumqttc::ProxyAuth::None,
            addr: addr.ip().to_string(),
            port: addr.port(),
        });
        let credentials = self
            .username
            .as_ref()
            .map(|user| (user.clone(), self.password.clone().unwrap_or_default()));

        Ok(match version {
            Version::V5 => {
                let mut options = rumqttc::v5::MqttOptions::new(id, host, self.port);
                options
                    .set_keep_alive(KEEP_ALIVE)
                    .set_clean_start(true)
                    .set_max_packet_size(Some(MAX_INCOMING))
                    .set_transport(transport);
                if let Some((user, password)) = credentials {
                    options.set_credentials(user, password);
                }
                if let Some(proxy) = proxy {
                    options.set_proxy(proxy);
                }
                let (client, events) = rumqttc::v5::AsyncClient::new(options, 64);
                Client::V5(client, Box::new(events))
            }
            Version::V311 => {
                let mut options = rumqttc::MqttOptions::new(id, host, self.port);
                options
                    .set_keep_alive(KEEP_ALIVE)
                    .set_clean_session(true)
                    .set_max_packet_size(MAX_INCOMING as usize, MAX_INCOMING as usize)
                    .set_transport(transport);
                if let Some((user, password)) = credentials {
                    options.set_credentials(user, password);
                }
                if let Some(proxy) = proxy {
                    options.set_proxy(proxy);
                }
                let (client, events) = rumqttc::AsyncClient::new(options, 64);
                Client::V311(client, Box::new(events))
            }
        })
    }
}

/// An MQTT version actually spoken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Version {
    V5,
    V311,
}

impl Version {
    fn other(self) -> Self {
        match self {
            Self::V5 => Self::V311,
            Self::V311 => Self::V5,
        }
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::V5 => "MQTT 5",
            Self::V311 => "MQTT 3.1.1",
        })
    }
}

/// A client of either version, and the event loop that drives it.
///
/// The event loops are boxed: they are large, and of different sizes.
enum Client {
    V5(rumqttc::v5::AsyncClient, Box<rumqttc::v5::EventLoop>),
    V311(rumqttc::AsyncClient, Box<rumqttc::EventLoop>),
}

/// What the connection did, whichever the version.
enum Happened {
    Connected,
    Message(String, Bytes),
    Disconnected,
    Other,
    Failed(String),
}

impl Client {
    async fn poll(&mut self) -> Happened {
        match self {
            Self::V5(_, events) => match events.poll().await {
                Ok(rumqttc::v5::Event::Incoming(Packet5::ConnAck(_))) => Happened::Connected,
                Ok(rumqttc::v5::Event::Incoming(Packet5::Publish(publish))) => {
                    // MQTT 5 sends the topic as bytes; one that is not text is
                    // no topic an observer would publish to.
                    match String::from_utf8(publish.topic.to_vec()) {
                        Ok(topic) => Happened::Message(topic, publish.payload),
                        Err(_) => Happened::Other,
                    }
                }
                Ok(rumqttc::v5::Event::Outgoing(Outgoing::Disconnect)) => Happened::Disconnected,
                Ok(_) => Happened::Other,
                Err(e) => Happened::Failed(e.to_string()),
            },
            Self::V311(_, events) => match events.poll().await {
                Ok(rumqttc::Event::Incoming(Packet::ConnAck(_))) => Happened::Connected,
                Ok(rumqttc::Event::Incoming(Packet::Publish(publish))) => {
                    Happened::Message(publish.topic, publish.payload)
                }
                Ok(rumqttc::Event::Outgoing(Outgoing::Disconnect)) => Happened::Disconnected,
                Ok(_) => Happened::Other,
                Err(e) => Happened::Failed(e.to_string()),
            },
        }
    }

    fn subscribe(&self, topic: &str) -> Result<()> {
        match self {
            Self::V5(client, _) => {
                client.try_subscribe(topic, rumqttc::v5::mqttbytes::QoS::AtMostOnce)?
            }
            Self::V311(client, _) => client.try_subscribe(topic, QoS::AtMostOnce)?,
        }
        Ok(())
    }

    /// Tells the broker, which takes driving the connection a little longer: a
    /// disconnect that is only queued is never sent.
    async fn disconnect(mut self) {
        let asked = match &self {
            Self::V5(client, _) => client.try_disconnect().is_ok(),
            Self::V311(client, _) => client.try_disconnect().is_ok(),
        };
        if asked {
            let _ = tokio::time::timeout(DISCONNECT_GRACE, async {
                loop {
                    match self.poll().await {
                        Happened::Disconnected | Happened::Failed(_) => break,
                        _ => {}
                    }
                }
            })
            .await;
        }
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

        let builder =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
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
    // Every connection goes through this, so that the broker is reached at
    // whichever of its addresses answers first; see `eyeballs`.
    let proxy = eyeballs::start(&settings.server, settings.port)
        .await
        .context("starting the connection helper")?;
    let mut client = settings.client(version, Some(proxy.addr))?;

    let mut dropped: u64 = 0;
    let mut delay: Option<Duration> = None;
    let mut connected_at: Option<Instant> = None;
    loop {
        let happened = tokio::select! {
            happened = client.poll() => happened,
            _ = stopping.wait_for(|stop| *stop) => break,
        };

        match happened {
            Happened::Connected => {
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
                connected_at = Some(Instant::now());
            }
            Happened::Message(topic, payload) => {
                if queue.try_send((topic, payload)).is_err() {
                    dropped += 1;
                    if dropped.is_power_of_two() {
                        warn!("the database is not keeping up: {dropped} messages dropped so far");
                    }
                }
            }
            Happened::Disconnected | Happened::Other => {}
            Happened::Failed(e) => {
                readiness.set(CHECK_MQTT, false);
                let wait = next_delay(delay, connected_at.take().map(|at| at.elapsed()));
                delay = Some(wait);
                error!("MQTT error: {e}, reconnecting in {}s...", wait.as_secs());
                // A broker that has never taken this version may take the
                // other: some refuse MQTT 5, a few only speak it.
                if !settled {
                    let other = version.other();
                    info!("The broker has not taken {version} yet; trying {other}");
                    version = other;
                    client = settings.client(version, Some(proxy.addr))?;
                }
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = stopping.wait_for(|stop| *stop) => break,
                }
            }
        }
    }

    readiness.set(CHECK_MQTT, false);
    client.disconnect().await;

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
        assert!(settings.client(Version::V5, None).is_ok());
        assert!(settings.client(Version::V311, None).is_ok());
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
        assert!(settings.client(Version::V311, None).is_ok());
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
