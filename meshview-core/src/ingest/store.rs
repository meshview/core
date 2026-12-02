// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! What becomes of a message from an observer: the rows it adds and the nodes
//! it updates.
//!
//! The software observers run differs, and so does what it puts around a
//! packet. What is taken from a message is therefore as little as can be: the
//! observer from the topic, and the packet as it was on the air, in `raw`.
//! Everything else about the packet is read from those bytes, as the firmware
//! reads them. The observer's word is taken only for what nobody else can say,
//! how well it heard the packet and what it says of itself, and checked to be
//! at least possible.
//!
//! What the packet says is trusted as far as it can be checked: a node's name
//! and position only from an advert whose signature holds and that is newer
//! than the last one taken, as the firmware takes them; a channel's message
//! only when its MAC holds.

use super::hashtags::{Hashtags, hashtag_name};
use crate::config::Config;
use crate::db::Pool;
use crate::db::write::{self, Arg, Tx};
use crate::meshcore::{self, ChannelSecret, Packet, payload_type};
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

/// The largest message taken. A packet is at most 255 bytes, a few hundred
/// characters of JSON with its hex and what observers put around it; a status
/// with its statistics is a little more.
const MAX_MESSAGE: usize = 8 * 1024;

/// The longest topic taken, in bytes.
const MAX_TOPIC: usize = 256;

/// The longest text kept of what an observer says of itself.
const MAX_TEXT: usize = 100;

/// How long an observer's copy of a packet is remembered, to tell the same
/// message published twice from the packet heard twice. A packet heard again
/// is a second transmission, which cannot come sooner than the first takes on
/// the air; the same message published twice comes with the same signal.
const DUPLICATE_WINDOW: Duration = Duration::from_secs(5);

/// How long the links a packet showed are remembered, so that each counts it
/// once however many observers hear it: its copies come within seconds, a
/// minute at most along the longest floods.
const LINK_WINDOW: Duration = Duration::from_secs(600);

const HOUR_US: i64 = 3_600_000_000;

/// What happened to a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// A packet stored, the first time it was heard by anyone.
    NewPacket,
    /// A packet already stored, heard again.
    Sighting,
    /// The same message from the same observer again, left out.
    Duplicate,
    /// An observer's status.
    Status,
    /// Not something to store: another kind of message, one from a topic
    /// that is not an observer's, one the observer sent rather than heard, or
    /// one that is not what it should be.
    Ignored,
}

/// An observer, as the store remembers it between messages.
#[derive(Debug, Clone)]
struct Observer {
    node_id: i64,
    region: String,
    /// When its statistics were last kept, and its uptime then.
    last_stats: Option<(i64, i64)>,
}

/// A channel the store can read.
#[derive(Debug, Clone)]
struct Channel {
    id: i64,
    name: String,
    secret: ChannelSecret,
}

/// The writer, and what it remembers between messages.
pub struct Store {
    pool: Pool,
    /// Nodes already in the database, by public key.
    nodes: HashMap<[u8; 32], i64>,
    observers: HashMap<[u8; 32], Observer>,
    channels: Vec<Channel>,
    /// Names to try on what no channel reads, when hashtags are discovered.
    hashtags: Option<Hashtags>,
    /// Microseconds between the statistics kept of each observer.
    stats_every_us: i64,
    /// The copies lately stored: by observer and bytes, their signal and when.
    recent: HashMap<(i64, Vec<u8>), (Signal, Instant)>,
    last_pruned: Instant,
    /// The packets lately heard: what was counted of each, and its signer.
    links: HashMap<i64, Links>,
    links_pruned: Instant,
}

/// What is remembered of a packet lately heard, so that each copy adds only
/// what the earlier ones did not: its links, the hops that relayed it, and, an
/// advert, the observers that heard it.
struct Links {
    counted: HashSet<(Vec<u8>, Vec<u8>)>,
    relayed: HashSet<Vec<u8>>,
    heard_by: HashSet<[u8; 32]>,
    /// An advert's signer, known from its first copy.
    signer: Option<[u8; 32]>,
    at: Instant,
}

/// How well an observer heard a packet, in its own words.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Signal {
    snr: Option<f64>,
    rssi: Option<i64>,
    score: Option<i64>,
}

impl Store {
    /// Takes the writer pool, and puts the channels the configuration names in
    /// the database.
    pub async fn new(pool: impl Into<Pool>, config: &Config) -> Result<Self> {
        let pool = pool.into();
        let mut wanted = vec![("Public".to_string(), ChannelSecret::public(), "builtin")];
        for channel in &config.channels {
            let name = channel.name.trim().to_string();
            let secret = match &channel.key {
                Some(key) => channel_key(key).with_context(|| {
                    format!("[[channel]] {name}: the key is not 16 or 32 bytes in base64 or hex")
                })?,
                None if name.starts_with('#') => ChannelSecret::hashtag(&name),
                None => anyhow::bail!(
                    "[[channel]] {name}: a channel that is not a hashtag needs its key"
                ),
            };
            wanted.push((name, secret, "config"));
        }
        for name in &config.ingest.hashtags {
            let name = hashtag_name(name).with_context(|| {
                format!("[ingest] hashtags: {name:?} is not a hashtag channel's name")
            })?;
            if !wanted.iter().any(|(other, _, _)| *other == name) {
                let secret = ChannelSecret::hashtag(&name);
                wanted.push((name, secret, "config"));
            }
        }

        let now = now_us();
        let mut tx = write::begin(&pool).await?;
        for (name, secret, source) in &wanted {
            tx.execute(
                "INSERT INTO channel (name, key, hash, source, first_seen_us) \
                 VALUES (?, ?, ?, ?, ?) \
                 ON CONFLICT (name) DO UPDATE SET key = excluded.key, hash = excluded.hash, \
                 source = excluded.source",
                &[
                    Arg::Text(name),
                    Arg::Bytes(secret.bytes()),
                    Arg::Int(i64::from(secret.hash())),
                    Arg::Text(source),
                    Arg::Int(now),
                ],
            )
            .await
            .with_context(|| format!("recording the channel {name}"))?;
        }
        tx.commit().await?;

        let channels = load_channels(&pool).await?;
        info!(
            "Reading {} channel(s): {}",
            channels.len(),
            channels
                .iter()
                .map(|channel| channel.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );

        let hashtags = if config.ingest.discover_hashtags {
            let file = config.ingest.hashtag_wordlist.trim();
            let hashtags = Hashtags::new((!file.is_empty()).then_some(file))?;
            info!(
                "Discovering hashtag channels, {} names to try",
                hashtags.len()
            );
            Some(hashtags)
        } else {
            None
        };

        Ok(Self {
            pool,
            nodes: HashMap::new(),
            observers: HashMap::new(),
            channels,
            hashtags,
            stats_every_us: i64::from(config.ingest.observer_stats_minutes) * 60_000_000,
            recent: HashMap::new(),
            last_pruned: Instant::now(),
            links: HashMap::new(),
            links_pruned: Instant::now(),
        })
    }

    /// Stores one message that arrived on `topic`.
    pub async fn process(&mut self, topic: &str, payload: &[u8]) -> Result<Outcome> {
        if topic.len() > MAX_TOPIC || payload.len() > MAX_MESSAGE {
            debug!(
                "a message of {} bytes on a topic of {} skipped",
                payload.len(),
                topic.len()
            );
            return Ok(Outcome::Ignored);
        }
        let Some((region, public_key, leaf)) = observer_topic(topic) else {
            return Ok(Outcome::Ignored);
        };
        let Ok(Value::Object(message)) = serde_json::from_slice::<Value>(payload) else {
            return Ok(Outcome::Ignored);
        };

        match leaf {
            "packets" => self.packet(region, public_key, &message).await,
            "status" => self.status(region, public_key, &message).await,
            // `raw` repeats what `packets` has; anything else is not ours.
            _ => Ok(Outcome::Ignored),
        }
    }

    /// A packet an observer heard.
    async fn packet(
        &mut self,
        region: &str,
        public_key: [u8; 32],
        message: &serde_json::Map<String, Value>,
    ) -> Result<Outcome> {
        // What the observer sent, not what it heard.
        if message
            .get("direction")
            .and_then(Value::as_str)
            .is_some_and(|direction| direction.eq_ignore_ascii_case("tx"))
        {
            return Ok(Outcome::Ignored);
        }
        let Some(raw) = message
            .get("raw")
            .and_then(Value::as_str)
            .and_then(meshcore::from_hex)
        else {
            return Ok(Outcome::Ignored);
        };
        let packet = match Packet::parse(&raw) {
            Ok(packet) => packet,
            Err(e) => {
                debug!("a packet that is not one skipped: {e}");
                return Ok(Outcome::Ignored);
            }
        };
        let signal = Signal {
            snr: number(message.get("SNR"))
                .filter(|snr| (-40.0..=40.0).contains(snr))
                .map(|snr| (snr * 100.0).round() / 100.0),
            rssi: number(message.get("RSSI"))
                .filter(|rssi| (-200.0..=0.0).contains(rssi))
                .map(|rssi| rssi.round() as i64),
            score: number(message.get("score"))
                .filter(|score| (0.0..=1000.0).contains(score))
                .map(|score| score.round() as i64),
        };

        let now = now_us();
        let mut tx = write::begin(&self.pool).await?;
        let observer = self
            .observer(&mut tx, region, public_key, now)
            .await?
            .node_id;

        if self.is_duplicate(observer, &raw, signal) {
            tx.commit().await?;
            return Ok(Outcome::Duplicate);
        }

        let id = packet.id();
        let new = tx
            .execute(
                "INSERT INTO packet (id, payload_type, route_type, payload_version, raw, \
                 first_seen_us) VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT (id) DO NOTHING",
                &[
                    Arg::Int(id),
                    Arg::Int(i64::from(packet.payload_type())),
                    Arg::Int(packet.route() as i64),
                    Arg::Int(i64::from(packet.payload_version())),
                    Arg::Bytes(&raw),
                    Arg::Int(now),
                ],
            )
            .await
            .context("storing the packet")?
            == 1;

        tx.execute(
            "INSERT INTO packet_seen (packet_id, observer_id, rx_time_us, path, path_hash_size, \
             snr, rssi, score) VALUES (?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
            &[
                Arg::Int(id),
                Arg::Int(observer),
                Arg::Int(now),
                Arg::Bytes(packet.path),
                Arg::Int(packet.path_hash_size() as i64),
                Arg::OptReal(signal.snr),
                Arg::OptInt(signal.rssi),
                Arg::OptInt(signal.score),
            ],
        )
        .await
        .context("storing the sighting")?;
        tx.execute(
            "UPDATE observer SET last_packet_us = ? WHERE node_id = ?",
            &[Arg::Int(now), Arg::Int(observer)],
        )
        .await?;
        self.count_hour(&mut tx, &packet, new, now).await?;

        // What a packet says is taken once, the first time it is heard: later
        // copies say the same, and an advert's would look like itself played
        // again.
        let mut signer = None;
        if new {
            match packet.payload_type() {
                payload_type::ADVERT => {
                    signer = self.advert(&mut tx, id, packet.payload, now).await?;
                }
                payload_type::GRP_TXT => self.group_text(&mut tx, id, packet.payload, now).await?,
                _ => {}
            }
        }
        let flooded = packet.route().is_flood() && packet.payload_type() != payload_type::TRACE;
        if flooded || packet.payload_type() == payload_type::ADVERT {
            self.node_hour(&mut tx, id, &packet, signer, public_key, now)
                .await?;
        }
        if flooded {
            self.links(&mut tx, id, &packet, signer, public_key, signal.snr, now)
                .await?;
        }
        tx.commit().await?;

        Ok(if new {
            Outcome::NewPacket
        } else {
            Outcome::Sighting
        })
    }

    /// Whether this observer published this very copy a moment ago, and
    /// remembers it if not.
    fn is_duplicate(&mut self, observer: i64, raw: &[u8], signal: Signal) -> bool {
        let now = Instant::now();
        if now.duration_since(self.last_pruned) > DUPLICATE_WINDOW {
            self.recent
                .retain(|_, (_, at)| now.duration_since(*at) < DUPLICATE_WINDOW);
            self.last_pruned = now;
        }
        let key = (observer, raw.to_vec());
        if let Some((seen, at)) = self.recent.get(&key)
            && *seen == signal
            && now.duration_since(*at) < DUPLICATE_WINDOW
        {
            return true;
        }
        self.recent.insert(key, (signal, now));
        false
    }

    /// An advert: the node's name, type and position, if its signature holds
    /// and it is newer than the last one taken. Its signer, if it holds.
    async fn advert(
        &mut self,
        tx: &mut Tx<'_>,
        packet_id: i64,
        payload: &[u8],
        now: i64,
    ) -> Result<Option<[u8; 32]>> {
        let advert = match meshcore::advert(payload) {
            Ok(advert) => advert,
            Err(e) => {
                debug!("{e}, not taken");
                return Ok(None);
            }
        };
        let node = self.node(tx, advert.public_key, now).await?;
        // Its author is proven by its signature, whether or not it is taken.
        tx.execute(
            "UPDATE packet SET from_node_id = ? WHERE id = ?",
            &[Arg::Int(node), Arg::Int(packet_id)],
        )
        .await
        .context("recording who sent the advert")?;
        let last = tx
            .integers(
                "SELECT COALESCE(advert_ts, -1) FROM node WHERE id = ?",
                &[Arg::Int(node)],
            )
            .await?
            .first()
            .copied()
            .unwrap_or(-1);
        let timestamp = i64::from(advert.timestamp);
        if timestamp <= last {
            debug!(
                "an advert of {} older than the last one taken, as one played again",
                meshcore::to_hex(&advert.public_key[..4])
            );
            return Ok(Some(advert.public_key));
        }
        let name = advert.name.as_deref().map(clean);
        tx.execute(
            "UPDATE node SET node_type = ?, name = ?, lat = ?, lon = ?, advert_ts = ?, \
             advert_packet_id = ?, last_advert_us = ? WHERE id = ?",
            &[
                Arg::Int(i64::from(advert.node_type)),
                Arg::OptText(name.as_deref()),
                Arg::OptReal(advert.position.map(|(lat, _)| lat)),
                Arg::OptReal(advert.position.map(|(_, lon)| lon)),
                Arg::Int(timestamp),
                Arg::Int(packet_id),
                Arg::Int(now),
                Arg::Int(node),
            ],
        )
        .await
        .context("updating the node from its advert")?;
        Ok(Some(advert.public_key))
    }

    /// This sighting counted in its hour, for the stats: a packet more of its
    /// type and route when it is new, a sighting always, and, when flooded,
    /// one more of its path's hash size and hops.
    async fn count_hour(
        &mut self,
        tx: &mut Tx<'_>,
        packet: &Packet<'_>,
        new: bool,
        now: i64,
    ) -> Result<()> {
        let hour_us = now / HOUR_US * HOUR_US;
        tx.execute(
            "INSERT INTO packet_hour (hour_us, payload_type, route_type, packets, sightings) \
             VALUES (?, ?, ?, ?, 1) ON CONFLICT (hour_us, payload_type, route_type) DO UPDATE SET \
             packets = packet_hour.packets + excluded.packets, \
             sightings = packet_hour.sightings + 1",
            &[
                Arg::Int(hour_us),
                Arg::Int(i64::from(packet.payload_type())),
                Arg::Int(packet.route() as i64),
                Arg::Int(i64::from(new)),
            ],
        )
        .await
        .context("counting the packet in its hour")?;
        if packet.route().is_flood() && packet.payload_type() != payload_type::TRACE {
            let size = packet.path_hash_size().max(1);
            tx.execute(
                "INSERT INTO path_hour (hour_us, hash_size, hops, sightings) VALUES (?, ?, ?, 1) \
                 ON CONFLICT (hour_us, hash_size, hops) DO UPDATE SET \
                 sightings = path_hour.sightings + 1",
                &[
                    Arg::Int(hour_us),
                    Arg::Int(size as i64),
                    Arg::Int((packet.path.len() / size) as i64),
                ],
            )
            .await
            .context("counting the path in its hour")?;
        }
        Ok(())
    }

    /// What is remembered of a packet lately heard, with its signer when this
    /// copy brings it.
    fn remember(&mut self, packet_id: i64, signer: Option<[u8; 32]>) -> &mut Links {
        let at = Instant::now();
        if at.duration_since(self.links_pruned) > LINK_WINDOW {
            self.links
                .retain(|_, links| at.duration_since(links.at) < LINK_WINDOW);
            self.links_pruned = at;
        }
        let memory = self.links.entry(packet_id).or_insert_with(|| Links {
            counted: HashSet::new(),
            relayed: HashSet::new(),
            heard_by: HashSet::new(),
            signer: None,
            at,
        });
        memory.signer = memory.signer.or(signer);
        memory
    }

    /// What this copy shows the nodes did, counted by the hour: the hops of a
    /// flooded packet's path relayed it, when they are prefixes of two or three
    /// bytes, as a byte names no node for sure; and an advert's signer sent it
    /// and this observer heard it. Each packet counts once a hop, and an advert
    /// once an observer.
    async fn node_hour(
        &mut self,
        tx: &mut Tx<'_>,
        packet_id: i64,
        packet: &Packet<'_>,
        signer: Option<[u8; 32]>,
        observer: [u8; 32],
        now: i64,
    ) -> Result<()> {
        let flooded = packet.route().is_flood() && packet.payload_type() != payload_type::TRACE;
        let advert = packet.payload_type() == payload_type::ADVERT;
        let memory = self.remember(packet_id, signer);
        // (node, relayed, adverts, advert observers)
        let mut counts: Vec<(Vec<u8>, i64, i64, i64)> = Vec::new();
        if let Some(key) = memory.signer.filter(|_| advert) {
            let first = memory.heard_by.is_empty();
            if memory.heard_by.insert(observer) {
                counts.push((key.to_vec(), 0, i64::from(first), 1));
            }
        }
        let size = packet.path_hash_size();
        if flooded && size >= 2 {
            for hop in packet.path.chunks(size) {
                if memory.relayed.insert(hop.to_vec()) {
                    counts.push((hop.to_vec(), 1, 0, 0));
                }
            }
        }
        let hour_us = now / HOUR_US * HOUR_US;
        for (node, relayed, adverts, observers) in counts {
            tx.execute(
                "INSERT INTO node_hour (hour_us, node, relayed, adverts, advert_observers) \
                 VALUES (?, ?, ?, ?, ?) ON CONFLICT (hour_us, node) DO UPDATE SET \
                 relayed = node_hour.relayed + excluded.relayed, \
                 adverts = node_hour.adverts + excluded.adverts, \
                 advert_observers = node_hour.advert_observers + excluded.advert_observers",
                &[
                    Arg::Int(hour_us),
                    Arg::Bytes(&node),
                    Arg::Int(relayed),
                    Arg::Int(adverts),
                    Arg::Int(observers),
                ],
            )
            .await
            .context("counting what a node did")?;
        }
        Ok(())
    }

    /// The links a flooded packet's path shows, counted by the hour: each pair
    /// of hops one after the other, after its signer when it is an advert and
    /// before the observer that heard it. A packet counts once a link however
    /// many observers hear it; the SNR is the observer's, of the last link.
    #[allow(clippy::too_many_arguments)]
    async fn links(
        &mut self,
        tx: &mut Tx<'_>,
        packet_id: i64,
        packet: &Packet<'_>,
        signer: Option<[u8; 32]>,
        observer: [u8; 32],
        snr: Option<f64>,
        now: i64,
    ) -> Result<()> {
        let memory = self.remember(packet_id, signer);
        let size = packet.path_hash_size().max(1);
        let hops: Vec<Vec<u8>> = memory
            .signer
            .map(|key| key.to_vec())
            .into_iter()
            .chain(packet.path.chunks(size).map(<[u8]>::to_vec))
            .chain([observer.to_vec()])
            .collect();
        let last = hops.len().saturating_sub(2);
        let hour_us = now / HOUR_US * HOUR_US;
        for (i, pair) in hops.windows(2).enumerate() {
            let (sent, heard) = (&pair[0], &pair[1]);
            // A byte names no node for sure, nor does a hop that is itself.
            if (sent.len() == 1 && heard.len() == 1) || sent == heard {
                continue;
            }
            let first = memory.counted.insert((sent.clone(), heard.clone()));
            let snr = snr.filter(|_| i == last);
            if !first && snr.is_none() {
                continue;
            }
            tx.execute(
                "INSERT INTO link_hour (from_hop, to_hop, hour_us, packets, snr_sum, snr_count, \
                 snr_max, last_us) VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (from_hop, to_hop, hour_us) DO UPDATE SET \
                 packets = link_hour.packets + excluded.packets, \
                 snr_sum = link_hour.snr_sum + excluded.snr_sum, \
                 snr_count = link_hour.snr_count + excluded.snr_count, \
                 snr_max = CASE WHEN link_hour.snr_max IS NULL \
                 OR excluded.snr_max > link_hour.snr_max THEN excluded.snr_max \
                 ELSE link_hour.snr_max END, \
                 last_us = CASE WHEN excluded.last_us > link_hour.last_us \
                 THEN excluded.last_us ELSE link_hour.last_us END",
                &[
                    Arg::Bytes(sent),
                    Arg::Bytes(heard),
                    Arg::Int(hour_us),
                    Arg::Int(i64::from(first)),
                    Arg::OptReal(Some(snr.unwrap_or(0.0))),
                    Arg::Int(i64::from(snr.is_some())),
                    Arg::OptReal(snr),
                    Arg::Int(now),
                ],
            )
            .await
            .context("counting a link")?;
        }
        Ok(())
    }

    /// A message of a group channel, if a channel known or found reads it.
    async fn group_text(
        &mut self,
        tx: &mut Tx<'_>,
        packet_id: i64,
        payload: &[u8],
        now: i64,
    ) -> Result<()> {
        let Some(hash) = meshcore::group_channel_hash(payload) else {
            return Ok(());
        };
        let mut read = self
            .channels
            .iter()
            .filter(|channel| channel.secret.hash() == hash)
            .find_map(|channel| {
                meshcore::group_text(payload, &channel.secret).map(|text| (channel.id, text))
            });

        if read.is_none()
            && let Some(hashtags) = &self.hashtags
            && let Some((name, secret, text)) = hashtags.read(payload)
        {
            let id = tx
                .integers(
                    "INSERT INTO channel (name, key, hash, source, first_seen_us) \
                     VALUES (?, ?, ?, 'discovered', ?) \
                     ON CONFLICT (name) DO UPDATE SET name = excluded.name RETURNING id",
                    &[
                        Arg::Text(&name),
                        Arg::Bytes(secret.bytes()),
                        Arg::Int(i64::from(hash)),
                        Arg::Int(now),
                    ],
                )
                .await
                .context("recording a channel found")?
                .first()
                .copied()
                .context("recording a channel found: no id came back")?;
            info!("Found the hashtag channel {name}");
            self.channels.push(Channel {
                id,
                name: name.clone(),
                secret,
            });
            if let Some(hashtags) = &mut self.hashtags {
                hashtags.found(&name);
            }
            read = Some((id, text));
        }

        let Some((channel, message)) = read else {
            return Ok(());
        };
        if let Some(hashtags) = &mut self.hashtags {
            hashtags.learn(&message.text);
        }
        let sender = message.sender.as_deref().map(clean);
        tx.execute(
            "INSERT INTO text_message (packet_id, channel_id, time_us, sent_ts, sender_name, \
             text) VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT (packet_id) DO NOTHING",
            &[
                Arg::Int(packet_id),
                Arg::Int(channel),
                Arg::Int(now),
                Arg::Int(i64::from(message.timestamp)),
                Arg::OptText(sender.as_deref()),
                Arg::Text(&message.text),
            ],
        )
        .await
        .context("storing the message")?;
        Ok(())
    }

    /// What an observer says of itself.
    async fn status(
        &mut self,
        region: &str,
        public_key: [u8; 32],
        message: &serde_json::Map<String, Value>,
    ) -> Result<Outcome> {
        let now = now_us();
        let mut tx = write::begin(&self.pool).await?;
        let observer = self.observer(&mut tx, region, public_key, now).await?;
        let node = observer.node_id;

        if message
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(|status| status.eq_ignore_ascii_case("offline"))
        {
            tx.execute(
                "UPDATE observer SET offline_us = ? WHERE node_id = ?",
                &[Arg::Int(now), Arg::Int(node)],
            )
            .await?;
            tx.commit().await?;
            return Ok(Outcome::Status);
        }

        let text = |key: &str| text(message.get(key));
        let position = position(message.get("lat"), message.get("lon"));
        let radio = text("radio").and_then(|radio| radio_settings(&radio));
        let repeat = message
            .get("repeat")
            .and_then(Value::as_str)
            .and_then(|repeat| match repeat.to_ascii_lowercase().as_str() {
                "on" | "true" | "1" => Some(true),
                "off" | "false" | "0" => Some(false),
                _ => None,
            });
        tx.execute(
            "UPDATE observer SET name = ?, lat = ?, lon = ?, model = ?, firmware_version = ?, \
             client_version = ?, freq_mhz = ?, bw_khz = ?, sf = ?, cr = ?, repeat = ?, \
             last_status_us = ?, offline_us = NULL WHERE node_id = ?",
            &[
                Arg::OptText(text("origin").as_deref()),
                Arg::OptReal(position.map(|(lat, _)| lat)),
                Arg::OptReal(position.map(|(_, lon)| lon)),
                Arg::OptText(text("model").as_deref()),
                Arg::OptText(text("firmware_version").as_deref()),
                Arg::OptText(text("client_version").as_deref()),
                Arg::OptReal(radio.map(|radio| radio.0)),
                Arg::OptReal(radio.map(|radio| radio.1)),
                Arg::OptInt(radio.map(|radio| radio.2)),
                Arg::OptInt(radio.map(|radio| radio.3)),
                Arg::OptBool(repeat),
                Arg::Int(now),
                Arg::Int(node),
            ],
        )
        .await
        .context("updating the observer")?;

        if let Some(Value::Object(stats)) = message.get("stats") {
            self.stats(&mut tx, public_key, node, stats, now).await?;
        }
        tx.commit().await?;
        Ok(Outcome::Status)
    }

    /// An observer's statistics, kept every so often, and whenever it has
    /// restarted.
    async fn stats(
        &mut self,
        tx: &mut Tx<'_>,
        public_key: [u8; 32],
        node: i64,
        stats: &serde_json::Map<String, Value>,
        now: i64,
    ) -> Result<()> {
        let int = |key: &str| {
            number(stats.get(key))
                .filter(|value| value.is_finite() && *value >= -1e15 && *value <= 1e15)
                .map(|value| value.round() as i64)
        };
        let uptime = int("uptime_secs");
        let last = self
            .observers
            .get(&public_key)
            .and_then(|observer| observer.last_stats);
        let restarted = matches!((last, uptime), (Some((_, before)), Some(up)) if up < before);
        let due = last.is_none_or(|(at, _)| now - at >= self.stats_every_us);
        if !due && !restarted {
            return Ok(());
        }

        const COMMON: [&str; 8] = [
            "uptime_secs",
            "battery_mv",
            "noise_floor",
            "tx_air_secs",
            "rx_air_secs",
            "recv_errors",
            "errors",
            "queue_len",
        ];
        let extra: serde_json::Map<String, Value> = stats
            .iter()
            .filter(|(key, value)| !COMMON.contains(&key.as_str()) && value.is_number())
            .take(32)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let extra = (!extra.is_empty()).then(|| Value::Object(extra).to_string());

        tx.execute(
            "INSERT INTO observer_stats (node_id, time_us, uptime_secs, battery_mv, noise_floor, \
             tx_air_secs, rx_air_secs, recv_errors, errors, queue_len, extra) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
            &[
                Arg::Int(node),
                Arg::Int(now),
                Arg::OptInt(uptime),
                Arg::OptInt(int("battery_mv")),
                Arg::OptInt(int("noise_floor").filter(|dbm| (-200..=0).contains(dbm))),
                Arg::OptInt(int("tx_air_secs")),
                Arg::OptInt(int("rx_air_secs")),
                Arg::OptInt(int("recv_errors")),
                Arg::OptInt(int("errors")),
                Arg::OptInt(int("queue_len")),
                Arg::OptText(extra.as_deref()),
            ],
        )
        .await
        .context("storing the observer's statistics")?;

        if let Some(observer) = self.observers.get_mut(&public_key) {
            observer.last_stats = Some((now, uptime.unwrap_or(0)));
        }
        Ok(())
    }

    /// The observer with this key, put in the database the first time it is
    /// heard from.
    async fn observer(
        &mut self,
        tx: &mut Tx<'_>,
        region: &str,
        public_key: [u8; 32],
        now: i64,
    ) -> Result<Observer> {
        if let Some(observer) = self.observers.get(&public_key)
            && observer.region == region
        {
            return Ok(observer.clone());
        }
        let node_id = self.node(tx, public_key, now).await?;
        tx.execute(
            "INSERT INTO observer (node_id, region, first_seen_us) VALUES (?, ?, ?) \
             ON CONFLICT (node_id) DO UPDATE SET region = excluded.region",
            &[Arg::Int(node_id), Arg::Text(region), Arg::Int(now)],
        )
        .await
        .context("recording the observer")?;
        let last_stats = match self.observers.get(&public_key) {
            Some(observer) => observer.last_stats,
            None => None,
        };
        let observer = Observer {
            node_id,
            region: region.to_string(),
            last_stats,
        };
        self.observers.insert(public_key, observer.clone());
        Ok(observer)
    }

    /// The node with this key, put in the database the first time it is met.
    async fn node(&mut self, tx: &mut Tx<'_>, public_key: [u8; 32], now: i64) -> Result<i64> {
        if let Some(&id) = self.nodes.get(&public_key) {
            return Ok(id);
        }
        tx.execute(
            "INSERT INTO node (public_key, first_seen_us) VALUES (?, ?) \
             ON CONFLICT (public_key) DO NOTHING",
            &[Arg::Bytes(&public_key), Arg::Int(now)],
        )
        .await
        .context("recording the node")?;
        let id = tx
            .integers(
                "SELECT id FROM node WHERE public_key = ?",
                &[Arg::Bytes(&public_key)],
            )
            .await?
            .first()
            .copied()
            .context("a node just recorded is not there")?;
        self.nodes.insert(public_key, id);
        Ok(id)
    }
}

/// The channels in the database that are read.
async fn load_channels(pool: &Pool) -> Result<Vec<Channel>> {
    let rows: Vec<(i64, String, Vec<u8>)> = match pool {
        Pool::Sqlite(pool) => {
            sqlx::query_as("SELECT id, name, key FROM channel ORDER BY id")
                .fetch_all(pool)
                .await?
        }
        #[cfg(feature = "postgres")]
        Pool::Postgres(pool) => {
            sqlx::query_as("SELECT id, name, key FROM channel ORDER BY id")
                .fetch_all(pool)
                .await?
        }
    };
    Ok(rows
        .into_iter()
        .filter_map(|(id, name, key)| {
            let secret = ChannelSecret::new(&key);
            if secret.is_none() {
                warn!("the channel {name} has a key that is not one; not read");
            }
            Some(Channel {
                id,
                name,
                secret: secret?,
            })
        })
        .collect())
}

/// A channel's key as the apps share it: base64 or hex, 16 or 32 bytes.
fn channel_key(text: &str) -> Option<ChannelSecret> {
    use base64::Engine;
    let text = text.trim();
    let bytes = meshcore::from_hex(text)
        .filter(|bytes| bytes.len() == 16 || bytes.len() == 32)
        .or_else(|| base64::engine::general_purpose::STANDARD.decode(text).ok())?;
    ChannelSecret::new(&bytes)
}

/// The region, the observer's key and what the message is, from a topic of
/// the form `<prefix>/<region>/<key>/<what>`: anything before the region is
/// the broker's business.
fn observer_topic(topic: &str) -> Option<(&str, [u8; 32], &str)> {
    let mut parts = topic.rsplit('/');
    let leaf = parts.next()?;
    let key = parts.next()?;
    let region = parts.next()?;
    parts.next()?;
    if key.len() != 64 || region.is_empty() || region.len() > 32 {
        return None;
    }
    let key: [u8; 32] = meshcore::from_hex(key)?.try_into().ok()?;
    Some((region, key, leaf))
}

/// A number, whether it came as one or as text, as observers send both.
fn number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
    .filter(|number: &f64| number.is_finite())
}

/// Text an observer gives, cleaned, or none.
fn text(value: Option<&Value>) -> Option<String> {
    let text = clean(value?.as_str()?);
    (!text.is_empty()).then_some(text)
}

/// Text from somebody else, without control characters, trimmed and kept
/// short.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect::<String>()
        .trim()
        .to_string()
}

/// A position, if it is one: in range, and not 0,0.
fn position(lat: Option<&Value>, lon: Option<&Value>) -> Option<(f64, f64)> {
    let (lat, lon) = (number(lat)?, number(lon)?);
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) && (lat, lon) != (0.0, 0.0))
        .then_some((lat, lon))
}

/// The radio's settings from `freq,bw,sf,cr`: MHz, kHz, spreading factor and
/// coding rate.
fn radio_settings(text: &str) -> Option<(f64, f64, i64, i64)> {
    let mut parts = text.split(',').map(str::trim);
    let freq: f64 = parts.next()?.parse().ok()?;
    let bw: f64 = parts.next()?.parse().ok()?;
    let sf: i64 = parts.next()?.parse().ok()?;
    let cr: i64 = parts.next()?.parse().ok()?;
    ((100.0..=3000.0).contains(&freq)
        && (1.0..=1000.0).contains(&bw)
        && (5..=12).contains(&sf)
        && (4..=8).contains(&cr))
    .then_some((freq, bw, sf, cr))
}

fn now_us() -> i64 {
    jiff::Timestamp::now().as_microsecond()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_observer_is_read_from_the_topic() {
        let key = "58510882".repeat(8);
        let topic = format!("meshcore/GAL/{key}/packets");
        let (region, public_key, leaf) = observer_topic(&topic).unwrap();
        assert_eq!((region, leaf), ("GAL", "packets"));
        assert_eq!(public_key[..4], [0x58, 0x51, 0x08, 0x82]);
        // Whatever the broker puts before the region.
        assert!(observer_topic(&format!("a/b/GAL/{key}/status")).is_some());
        assert!(observer_topic(&format!("GAL/{key}/status")).is_none());
        assert!(observer_topic("meshcore/GAL/notakey/packets").is_none());
    }

    #[test]
    fn numbers_come_as_numbers_or_text() {
        assert_eq!(number(Some(&json!("11.2"))), Some(11.2));
        assert_eq!(number(Some(&json!(-97))), Some(-97.0));
        assert_eq!(number(Some(&json!("Unknown"))), None);
        assert_eq!(number(Some(&json!(null))), None);
        assert_eq!(number(None), None);
    }

    #[test]
    fn the_radio_settings_are_read_and_checked() {
        assert_eq!(
            radio_settings("869.617981,62.5,7,6"),
            Some((869.617981, 62.5, 7, 6))
        );
        assert_eq!(radio_settings("unknown"), None);
        assert_eq!(radio_settings("869.6,62.5,40,6"), None);
    }

    #[test]
    fn positions_have_to_be_possible() {
        assert_eq!(
            position(Some(&json!(42.5)), Some(&json!("-8.7"))),
            Some((42.5, -8.7))
        );
        assert_eq!(position(Some(&json!(0)), Some(&json!(0))), None);
        assert_eq!(position(Some(&json!(95)), Some(&json!(0))), None);
    }

    #[test]
    fn channel_keys_are_base64_or_hex() {
        let public = ChannelSecret::public();
        assert_eq!(
            channel_key("izOH6cXN6mrJ5e26oRXNcg=="),
            Some(public.clone())
        );
        assert_eq!(
            channel_key("8b3387e9c5cdea6ac9e5edbaa115cd72"),
            Some(public)
        );
        assert_eq!(channel_key("not a key"), None);
    }

    #[test]
    fn text_from_others_is_cleaned() {
        assert_eq!(clean(" a\u{7}b \n"), "ab");
        assert_eq!(clean(&"x".repeat(500)).len(), MAX_TEXT);
    }
}
