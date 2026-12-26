// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The database, and the line between what is true of any of them and what is
//! true of each.
//!
//! SQLite always, and PostgreSQL with the `postgres` feature. Everything that
//! knows which one it is talking to — connection options, the catalogue, the
//! migrations, the SQL — lives in [`sqlite`] or [`postgres`]. What sits here is
//! what the rest of the program reasons about whichever database it is, and a
//! [`Pool`] that is one or the other.

#[cfg(feature = "postgres")]
pub mod postgres;
pub mod sqlite;
pub mod write;

use crate::config::DatabaseUrl;
use anyhow::{Result, bail};
use sqlx::SqlitePool;
use std::fmt;
use std::path::Path;

/// Connections to the database, whichever it is.
#[derive(Debug, Clone)]
pub enum Pool {
    Sqlite(SqlitePool),
    #[cfg(feature = "postgres")]
    Postgres(sqlx::PgPool),
}

impl From<SqlitePool> for Pool {
    fn from(pool: SqlitePool) -> Self {
        Self::Sqlite(pool)
    }
}

impl From<&SqlitePool> for Pool {
    fn from(pool: &SqlitePool) -> Self {
        Self::Sqlite(pool.clone())
    }
}

impl From<&Pool> for Pool {
    fn from(pool: &Pool) -> Self {
        pool.clone()
    }
}

/// Refuses PostgreSQL in a build without it.
#[cfg(not(feature = "postgres"))]
fn no_postgres() -> anyhow::Error {
    anyhow::anyhow!(
        "this build of Meshview Core has no PostgreSQL support: use a SQLite connection string, or \
         a build with the `postgres` feature"
    )
}

/// The versions of the migrations this build carries, in order. Both databases
/// carry the same steps under the same numbers.
pub fn known_versions(database: &DatabaseUrl) -> Vec<i64> {
    match database {
        DatabaseUrl::Sqlite(_) => sqlite::known_versions(),
        #[cfg(feature = "postgres")]
        DatabaseUrl::Postgres(_) => postgres::known_versions(),
        #[cfg(not(feature = "postgres"))]
        DatabaseUrl::Postgres(_) => Vec::new(),
    }
}

/// Opens the database for writing, creating what it can, and brings its schema
/// up to date.
pub async fn open_for_writing(database: &DatabaseUrl) -> Result<Pool> {
    match database {
        DatabaseUrl::Sqlite(path) => Ok(Pool::Sqlite(sqlite::open_for_writing(path).await?)),
        #[cfg(feature = "postgres")]
        DatabaseUrl::Postgres(url) => Ok(Pool::Postgres(
            postgres::open_for_writing(url, &database.to_string()).await?,
        )),
        #[cfg(not(feature = "postgres"))]
        DatabaseUrl::Postgres(_) => Err(no_postgres()),
    }
}

/// Opens the database for reading, without ever changing it. `None` while a
/// SQLite file is not there yet.
pub async fn open_for_reading(database: &DatabaseUrl) -> Result<Option<Pool>> {
    match database {
        DatabaseUrl::Sqlite(path) => Ok(sqlite::open_for_reading(path).await?.map(Pool::Sqlite)),
        #[cfg(feature = "postgres")]
        DatabaseUrl::Postgres(url) => Ok(Some(Pool::Postgres(
            postgres::open_for_reading(url, &database.to_string()).await?,
        ))),
        #[cfg(not(feature = "postgres"))]
        DatabaseUrl::Postgres(_) => Err(no_postgres()),
    }
}

/// Opens one read connection that does not warn about slow statements.
pub async fn open_quietly_for_reading(database: &DatabaseUrl) -> Result<Pool> {
    match database {
        DatabaseUrl::Sqlite(path) => {
            Ok(Pool::Sqlite(sqlite::open_quietly_for_reading(path).await?))
        }
        #[cfg(feature = "postgres")]
        DatabaseUrl::Postgres(url) => Ok(Pool::Postgres(
            postgres::open_quietly_for_reading(url, &database.to_string()).await?,
        )),
        #[cfg(not(feature = "postgres"))]
        DatabaseUrl::Postgres(_) => Err(no_postgres()),
    }
}

/// What the database holds, read from its catalogue.
pub async fn inspect(pool: &Pool) -> Result<Schema> {
    match pool {
        Pool::Sqlite(pool) => sqlite::inspect(pool).await,
        #[cfg(feature = "postgres")]
        Pool::Postgres(pool) => postgres::inspect(pool).await,
    }
}

/// Closes the writer: for SQLite, folding its log back in first.
pub async fn close_writer(pool: Pool) {
    match pool {
        Pool::Sqlite(pool) => sqlite::close_writer(pool).await,
        #[cfg(feature = "postgres")]
        Pool::Postgres(pool) => pool.close().await,
    }
}

/// Closes a pool that only read, waiting for its connections.
pub async fn close_reader(pool: Pool) {
    match pool {
        Pool::Sqlite(pool) => sqlite::close_reader(pool).await,
        #[cfg(feature = "postgres")]
        Pool::Postgres(pool) => pool.close().await,
    }
}

/// Copies the database to `output`. Only for SQLite: PostgreSQL has its own
/// tools for that, which do it better than anything here could.
pub async fn backup(database: &DatabaseUrl, output: &Path) -> Result<u64> {
    match database {
        DatabaseUrl::Sqlite(path) => sqlite::backup(path, output).await,
        DatabaseUrl::Postgres(_) => bail!(
            "meshview-core backup copies SQLite databases; back PostgreSQL up with its own tools, \
             such as pg_dump"
        ),
    }
}

/// Hands a read to the module of the database the pool is on.
macro_rules! on {
    ($self:ident, $name:ident ( $($arg:expr),* )) => {
        match &$self.pool {
            Pool::Sqlite(pool) => sqlite::queries::$name(pool $(, $arg)*).await,
            #[cfg(feature = "postgres")]
            Pool::Postgres(pool) => postgres::queries::$name(pool $(, $arg)*).await,
        }
    };
}

/// Reading the database, for the web server and the API.
///
/// Every query the web side makes is a method here, and nothing outside `db`
/// writes SQL. Each hands over to the queries of the database the pool is on,
/// and nothing that calls it needs to know which.
#[derive(Debug, Clone)]
pub struct Reader {
    pool: Pool,
}

impl Reader {
    pub fn new(pool: impl Into<Pool>) -> Self {
        Self { pool: pool.into() }
    }

    /// The pool, for closing it.
    pub fn pool(&self) -> &Pool {
        &self.pool
    }

    /// What the database takes on disk, where the database itself says: in
    /// PostgreSQL. A SQLite database is a file, and its size the file's.
    pub async fn size(&self) -> Result<Option<u64>> {
        match &self.pool {
            Pool::Sqlite(_) => Ok(None),
            #[cfg(feature = "postgres")]
            Pool::Postgres(pool) => postgres::queries::size(pool).await,
        }
    }

    /// When the latest packet arrived, if there is any.
    pub async fn last_import_us(&self) -> Result<Option<i64>> {
        on!(self, last_import_us())
    }

    /// The latest run of a daily job, if it has run.
    pub async fn latest_job_run(&self, job: &str) -> Result<Option<JobRun>> {
        on!(self, latest_job_run(job))
    }

    /// Packets, latest first, with the message they carry when it was read.
    pub async fn packets(&self, query: &PacketQuery) -> Result<Vec<PacketRow>> {
        on!(self, packets(query))
    }

    /// One packet.
    pub async fn packet(&self, id: i64) -> Result<Option<PacketRow>> {
        on!(self, packet(id))
    }

    /// Every sighting of these packets, with its observer, earliest first.
    pub async fn sightings_of(&self, packet_ids: &[i64]) -> Result<Vec<Sighting>> {
        on!(self, sightings_of(packet_ids))
    }

    /// The nodes whose public key starts with `prefix`.
    pub async fn nodes_with_prefix(&self, prefix: &[u8]) -> Result<Vec<NodeRow>> {
        let (from, to) = key_range(prefix);
        on!(self, nodes_in_range(&from, to.as_deref()))
    }

    /// The nodes matching a query, a page of them, and how many match in all.
    pub async fn node_list(&self, query: &NodeQuery) -> Result<(i64, Vec<NodeListRow>)> {
        on!(self, node_list(query))
    }

    /// How many nodes of each type there are among those seen since `since_us`.
    pub async fn node_types(&self, since_us: Option<i64>) -> Result<Vec<(Option<i64>, i64)>> {
        on!(self, node_types(since_us))
    }

    /// One node, with what it says of itself as an observer if it is one.
    pub async fn node(&self, public_key: &[u8]) -> Result<Option<NodeDetail>> {
        on!(self, node(public_key))
    }

    /// How many packets a node sent, and as an observer heard, since a time.
    pub async fn node_counts(&self, public_key: &[u8], since_us: i64) -> Result<(i64, i64)> {
        on!(self, node_counts(public_key, since_us))
    }

    /// An observer's statistics since a time, oldest first.
    pub async fn observer_stats(&self, public_key: &[u8], since_us: i64) -> Result<Vec<StatsRow>> {
        on!(self, observer_stats(public_key, since_us))
    }

    /// How many packets of each type a node sent, or as an observer heard, in
    /// each hour since a time.
    pub async fn node_packet_counts(
        &self,
        public_key: &[u8],
        since_us: i64,
        heard: bool,
    ) -> Result<Vec<HourCount>> {
        on!(self, node_packet_counts(public_key, since_us, heard))
    }

    /// A node's latest advert, as it came, and when it was first heard.
    pub async fn latest_advert(&self, public_key: &[u8]) -> Result<Option<(Vec<u8>, i64)>> {
        on!(self, latest_advert(public_key))
    }

    /// How many flooded adverts a node sent since a time.
    pub async fn flood_adverts(&self, public_key: &[u8], since_us: i64) -> Result<i64> {
        on!(self, flood_adverts(public_key, since_us))
    }

    /// The frequencies, in MHz, the observers say they listen on.
    pub async fn observer_frequencies(&self) -> Result<Vec<f64>> {
        on!(self, observer_frequencies())
    }

    /// The links since a time with one of these hops at either end, each
    /// pair once with its figures added up.
    pub async fn links_of(&self, hops: &[Vec<u8>], since_us: i64) -> Result<Vec<LinkRow>> {
        on!(self, links_of(hops, since_us))
    }

    /// Every link since a time, each pair once with its figures added up.
    pub async fn links_since(&self, since_us: i64) -> Result<Vec<LinkRow>> {
        on!(self, links_since(since_us))
    }

    /// What each node did since a time, by what names it, added up.
    pub async fn node_hours_since(&self, since_us: i64) -> Result<Vec<NodeHourRow>> {
        on!(self, node_hours_since(since_us))
    }

    /// Every node's public key.
    pub async fn node_keys(&self) -> Result<Vec<Vec<u8>>> {
        on!(self, node_keys())
    }

    /// How many packets were first heard since a time.
    pub async fn packet_count(&self, since_us: i64) -> Result<i64> {
        on!(self, packet_count(since_us))
    }

    /// The messages of the channels shown, latest first.
    pub async fn messages(&self, query: &MessageQuery) -> Result<Vec<MessageRow>> {
        on!(self, messages(query))
    }

    /// The channels shown that have messages, by name.
    pub async fn message_channels(&self) -> Result<Vec<String>> {
        on!(self, message_channels())
    }

    /// The summary's figures since a time.
    pub async fn summary(&self, since_us: i64) -> Result<Summary> {
        on!(self, summary(since_us))
    }

    /// Packets and sightings since a time, by period of `bucket_us` and by
    /// type, or with `by_route` by route.
    pub async fn packet_series(
        &self,
        since_us: i64,
        bucket_us: i64,
        by_route: bool,
    ) -> Result<Vec<PeriodCount>> {
        on!(self, packet_series(since_us, bucket_us, by_route))
    }

    /// Messages since a time, by period of `bucket_us` and by channel shown.
    pub async fn message_series(&self, since_us: i64, bucket_us: i64) -> Result<Vec<MessageCount>> {
        on!(self, message_series(since_us, bucket_us))
    }

    /// The observers heard of since a time, grouped by what they say.
    pub async fn observer_kinds(&self, since_us: i64) -> Result<Vec<ObserverKind>> {
        on!(self, observer_kinds(since_us))
    }

    /// Flooded sightings since a time, by hash size and hops.
    pub async fn path_counts(&self, since_us: i64) -> Result<Vec<PathCount>> {
        on!(self, path_counts(since_us))
    }

    /// The latest daily snapshots, oldest first.
    pub async fn daily_snapshots(&self, days: i64) -> Result<Vec<DailySnapshot>> {
        on!(self, daily_snapshots(days))
    }

    /// The latest flooded adverts a node sent, latest first.
    pub async fn latest_flood_adverts(&self, public_key: &[u8], limit: i64) -> Result<Vec<i64>> {
        on!(self, latest_flood_adverts(public_key, limit))
    }

    /// The nodes with these public keys.
    pub async fn nodes_by_key(&self, keys: &[Vec<u8>]) -> Result<Vec<NodeRow>> {
        on!(self, nodes_by_key(keys))
    }
}

/// The keys starting with `prefix`, as a range: from the prefix itself, up to
/// the next prefix of its length, or to the end when there is none.
pub fn key_range(prefix: &[u8]) -> (Vec<u8>, Option<Vec<u8>>) {
    let mut to = prefix.to_vec();
    while let Some(last) = to.pop() {
        if last < 0xff {
            to.push(last + 1);
            return (prefix.to_vec(), Some(to));
        }
    }
    (prefix.to_vec(), None)
}

/// What to list of the messages.
#[derive(Debug, Clone, Default)]
pub struct MessageQuery {
    /// Only those of the channel of this name.
    pub channel: Option<String>,
    /// Only those with this in their text or sender's name, ignoring case.
    pub search: Option<String>,
    pub after_us: Option<i64>,
    pub before_us: Option<i64>,
    pub limit: i64,
}

/// A message of a group channel.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct MessageRow {
    pub packet_id: i64,
    pub time_us: i64,
    pub sent_ts: Option<i64>,
    pub sender_name: Option<String>,
    pub text: String,
    pub channel: String,
}

/// An observer that heard no more times than this is listed by what it heard,
/// rather than by going through the packets.
const FEW_HEARD: i64 = 500;

/// What to list of the packets.
#[derive(Debug, Clone, Default)]
pub struct PacketQuery {
    pub limit: i64,
    /// Only those first heard before this time, the page cursor.
    pub before_us: Option<i64>,
    /// Only those first heard after this time, for following new ones.
    pub after_us: Option<i64>,
    pub payload_type: Option<i64>,
    /// Only those this observer, by its public key, heard.
    pub observer_key: Option<Vec<u8>>,
    /// Only those this node, by its public key, is proven to have sent.
    pub from_key: Option<Vec<u8>>,
}

/// A packet, with the channel message it carries when one was read.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct PacketRow {
    pub id: i64,
    pub payload_type: i64,
    pub route_type: i64,
    pub raw: Vec<u8>,
    pub first_seen_us: i64,
    pub channel: Option<String>,
    pub sender_name: Option<String>,
    pub text: Option<String>,
}

/// One time an observer heard a packet.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Sighting {
    pub packet_id: i64,
    pub observer_key: Vec<u8>,
    /// What the observer calls itself, or failing that, its advert's name.
    pub observer_name: Option<String>,
    /// Where the observer is, as it says, or failing that, as its advert says.
    pub observer_lat: Option<f64>,
    pub observer_lon: Option<f64>,
    pub rx_time_us: i64,
    pub path: Vec<u8>,
    pub path_hash_size: i64,
    pub snr: Option<f64>,
    pub rssi: Option<i64>,
    pub score: Option<i64>,
}

/// What to list of the nodes.
#[derive(Debug, Clone, Default)]
pub struct NodeQuery {
    /// Only those seen since this time.
    pub since_us: Option<i64>,
    pub node_type: Option<i64>,
    /// A piece of the name, in any case, or the start of the public key in hex.
    pub search: Option<String>,
    /// Only these, by public key.
    pub keys: Option<Vec<Vec<u8>>>,
    pub sort: NodeSort,
    pub descending: bool,
    pub limit: i64,
    pub offset: i64,
}

/// What nodes can be listed by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NodeSort {
    #[default]
    Name,
    Type,
    Lat,
    Lon,
    Observer,
    LastSeen,
    PublicKey,
}

impl NodeSort {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "name" => Self::Name,
            "type" => Self::Type,
            "lat" => Self::Lat,
            "lon" => Self::Lon,
            "is_observer" => Self::Observer,
            "last_seen_us" => Self::LastSeen,
            "public_key" => Self::PublicKey,
            _ => return None,
        })
    }

    /// The column of the listing it sorts by.
    pub fn column(self) -> &'static str {
        match self {
            Self::Name => "lower(n.name)",
            Self::Type => "n.node_type",
            Self::Lat => "n.lat",
            Self::Lon => "n.lon",
            Self::Observer => "n.is_observer",
            Self::LastSeen => "n.last_seen_us",
            Self::PublicKey => "n.public_key",
        }
    }
}

/// A node in the list.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct NodeListRow {
    pub public_key: Vec<u8>,
    pub node_type: Option<i64>,
    pub name: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    /// 1 when it publishes what it hears.
    pub is_observer: i64,
    pub first_seen_us: i64,
    /// The latest of its last advert, and, an observer, its last status and
    /// packet.
    pub last_seen_us: i64,
}

/// A node, all of it.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct NodeDetail {
    pub public_key: Vec<u8>,
    pub node_type: Option<i64>,
    /// Its advert's name, and an observer's own.
    pub name: Option<String>,
    pub observer_name: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub observer_lat: Option<f64>,
    pub observer_lon: Option<f64>,
    pub first_seen_us: i64,
    pub last_advert_us: Option<i64>,
    /// 1 when it is an observer, and then what it says of itself.
    pub is_observer: i64,
    pub region: Option<String>,
    pub model: Option<String>,
    pub firmware_version: Option<String>,
    pub client_version: Option<String>,
    pub freq_mhz: Option<f64>,
    pub bw_khz: Option<f64>,
    pub sf: Option<i64>,
    pub cr: Option<i64>,
    pub repeat: Option<bool>,
    pub last_status_us: Option<i64>,
    pub last_packet_us: Option<i64>,
    pub offline_us: Option<i64>,
}

/// One sample of an observer's statistics.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct StatsRow {
    pub time_us: i64,
    pub uptime_secs: Option<i64>,
    pub battery_mv: Option<i64>,
    pub noise_floor: Option<i64>,
    pub tx_air_secs: Option<i64>,
    pub rx_air_secs: Option<i64>,
    pub recv_errors: Option<i64>,
}

/// A link between two hops, as paths show it: the first sent, the second
/// heard. A hop is a prefix of a key, or a whole key.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct LinkRow {
    pub from_hop: Vec<u8>,
    pub to_hop: Vec<u8>,
    pub packets: i64,
    pub snr_sum: f64,
    pub snr_count: i64,
    pub snr_max: Option<f64>,
    pub last_us: i64,
}

/// What a node did over some hours, by what names it: a whole key, or the
/// prefix of one a path names it by.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct NodeHourRow {
    pub node: Vec<u8>,
    pub relayed: i64,
    pub adverts: i64,
    pub advert_observers: i64,
}

/// Packets and sightings in a period, of a type or route.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct PeriodCount {
    pub period_us: i64,
    pub key: i64,
    pub packets: i64,
    pub sightings: i64,
}

/// Messages in a period, on a channel.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct MessageCount {
    pub period_us: i64,
    pub channel: String,
    pub messages: i64,
}

/// Observers alike in what they say of themselves.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ObserverKind {
    pub model: Option<String>,
    pub firmware: Option<String>,
    pub region: String,
    pub observers: i64,
}

/// Flooded sightings by their path's hash size and hops.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct PathCount {
    pub hash_size: i64,
    pub hops: i64,
    pub sightings: i64,
}

/// A day's figures, as the daily snapshot recorded them.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct DailySnapshot {
    pub day_us: i64,
    pub node_count: i64,
    pub observer_count: i64,
    pub packet_count: i64,
    pub sighting_count: i64,
    pub message_count: i64,
}

/// The figures of a period, for the stats' summary.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Summary {
    pub nodes: i64,
    pub active_nodes: i64,
    pub observers: i64,
    pub packets: i64,
    pub sightings: i64,
    pub messages: i64,
}

/// How many packets of a type in an hour.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct HourCount {
    pub hour_us: i64,
    pub payload_type: i64,
    pub packets: i64,
}

/// A node, as the pages name it.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct NodeRow {
    pub public_key: Vec<u8>,
    pub node_type: Option<i64>,
    pub name: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub last_advert_us: Option<i64>,
}

/// A row of `job_run`: one run of a daily job.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct JobRun {
    pub job: String,
    pub status: String,
    pub started_us: i64,
    pub finished_us: Option<i64>,
    /// JSON, the job's own.
    pub details: Option<String>,
    pub error: Option<String>,
}

/// What a database holds, as far as its schema goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Schema {
    /// Nothing at all: a new file, about to be built from scratch.
    Empty,
    /// Already ours, with these migrations applied, in order.
    Migrated { applied: Vec<i64> },
    /// Tables, but not ours. Not something to write over.
    Unknown,
}

/// How a database's schema compares with what this build expects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Compatibility {
    /// Exactly what this build was written against.
    Current,
    /// Not there yet. A writer would migrate it; a reader waits for that.
    Behind,
    /// Migrated by a newer build than this one, which this one cannot be trusted
    /// to understand.
    Ahead { latest_known: i64, found: i64 },
    /// Something that cannot become current by migrating, and why.
    Incompatible(String),
}

impl Schema {
    /// Compares this schema with the migrations a build carries.
    pub fn compatibility(&self, known: &[i64]) -> Compatibility {
        let latest_known = known.last().copied().unwrap_or(0);
        match self {
            Self::Empty => Compatibility::Behind,
            Self::Migrated { applied } => {
                let found = applied.last().copied().unwrap_or(0);
                if found > latest_known {
                    Compatibility::Ahead {
                        latest_known,
                        found,
                    }
                } else if applied.as_slice() == known {
                    Compatibility::Current
                } else {
                    Compatibility::Behind
                }
            }
            Self::Unknown => Compatibility::Incompatible(
                "this database has tables but was not created by Meshview Core: refusing to touch it"
                    .to_string(),
            ),
        }
    }
}

impl fmt::Display for Schema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "empty"),
            Self::Migrated { applied } => match applied.last() {
                Some(last) => write!(f, "Meshview Core at migration {last}"),
                None => write!(f, "Meshview Core with no migrations applied"),
            },
            Self::Unknown => write!(f, "not a Meshview Core database"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prefix_is_a_range_of_keys() {
        assert_eq!(
            key_range(&[0xc1, 0x4f]),
            (vec![0xc1, 0x4f], Some(vec![0xc1, 0x50]))
        );
        assert_eq!(
            key_range(&[0xc1, 0xff]),
            (vec![0xc1, 0xff], Some(vec![0xc2]))
        );
        assert_eq!(key_range(&[0xff, 0xff]), (vec![0xff, 0xff], None));
    }

    const KNOWN: &[i64] = &[1, 2];

    #[test]
    fn migrated_databases_are_compared_with_what_this_build_knows() {
        let at = |applied: &[i64]| Schema::Migrated {
            applied: applied.to_vec(),
        };

        assert_eq!(at(&[1, 2]).compatibility(KNOWN), Compatibility::Current);
        assert_eq!(at(&[1]).compatibility(KNOWN), Compatibility::Behind);
        assert_eq!(
            at(&[1, 2, 3]).compatibility(KNOWN),
            Compatibility::Ahead {
                latest_known: 2,
                found: 3
            }
        );
        assert_eq!(Schema::Empty.compatibility(KNOWN), Compatibility::Behind);
        assert!(matches!(
            Schema::Unknown.compatibility(KNOWN),
            Compatibility::Incompatible(_)
        ));
    }
}
