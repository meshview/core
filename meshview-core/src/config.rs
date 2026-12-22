// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! Configuration: a TOML file, with environment variables on top.
//!
//! The sections and keys follow Meshview's wherever they mean the same thing,
//! so that running both is one way of doing things rather than two. A key or a
//! section this program does not know is an error, so a typo is found rather
//! than quietly ignored.
//!
//! Any value can be overridden from the environment as
//! `MESHVIEW_CORE_<SECTION>__<KEY>`, which is how a container or a Kubernetes
//! pod is configured without a file at all. The value is read as the type the
//! key has: `MESHVIEW_CORE_MQTT__PASSWORD=1234` is a string,
//! `MESHVIEW_CORE_MQTT__TLS=true` a boolean and
//! `MESHVIEW_CORE_MQTT__TOPICS='["meshcore/#"]'` a list. The channels, a list
//! of tables, are only read from the file.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use toml::{Table, Value};

/// The prefix every configuration variable in the environment carries.
const ENV_PREFIX: &str = "MESHVIEW_CORE_";

/// Between the section and the key in an environment variable's name. Double,
/// because both may contain single ones.
const ENV_SEPARATOR: &str = "__";

/// The whole configuration. Every section and every key has a default, so an
/// empty file, or none, is a valid configuration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub server: Server,
    pub site: Site,
    pub mqtt: Mqtt,
    pub ingest: Ingest,
    /// The group channels to read besides Public, as `[[channel]]` tables.
    #[serde(rename = "channel")]
    pub channels: Vec<Channel>,
    pub database: Database,
    pub cleanup: Cleanup,
    pub snapshot: Snapshot,
    pub logging: Logging,
    /// The file this came from, if any.
    #[serde(skip)]
    source: Option<PathBuf>,
    /// The `MESHVIEW_CORE_` variables laid over it, by name.
    #[serde(skip)]
    environment: Vec<EnvSetting>,
    /// Whether the file named the database.
    #[serde(skip)]
    database_in_file: bool,
}

/// A variable of the environment that set a key.
#[derive(Debug, Clone, PartialEq)]
struct EnvSetting {
    name: String,
    section: String,
    key: String,
}

/// `[server]`: where the web server listens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    /// The address to listen on. `*` means every interface.
    pub bind: String,
    pub port: u16,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            bind: "*".into(),
            // Next to Meshview's 8081, so that both can run on one machine as
            // they come.
            port: 8082,
        }
    }
}

/// `[site]`: what the web pages show and how they behave.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Site {
    pub domain: String,
    pub title: String,
    pub message: String,
    pub announcement: String,
    pub nodes: bool,
    pub chat: bool,
    pub everything: bool,
    pub graphs: bool,
    pub stats: bool,
    pub top: bool,
    pub map: bool,
    pub api: bool,
    /// Who runs this installation, for whoever uses its data: a name, an email
    /// address and a web address, each optional.
    pub contact_name: String,
    pub contact_email: String,
    pub contact_url: String,
    pub map_top_left_lat: f64,
    pub map_top_left_lon: f64,
    pub map_bottom_right_lat: f64,
    pub map_bottom_right_lon: f64,
    pub map_interval: i64,
    pub map_tile_url: String,
    pub map_tile_attribution: String,
    pub map_tile_max_zoom: u8,
    pub map_tile_name: String,
    /// Kiosk screens (`/map?kiosk`) without the full screen button, so that
    /// nothing on them leaves it: for a kiosk proper.
    pub map_kiosk_lock: bool,
    pub firehose_interval: i64,
}

impl Site {
    /// The address the site is reached at; see [`address`].
    pub fn address(&self) -> Option<String> {
        address(&self.domain)
    }

    /// Who runs this installation, as far as it is told: the name, the email
    /// address if it looks like one and the web address if it is one. `None`
    /// when there is none of them.
    pub fn contact(&self) -> Option<Contact<'_>> {
        let name = Some(self.contact_name.trim()).filter(|name| !name.is_empty());
        let email = Some(self.contact_email.trim()).filter(|email| {
            email.split_once('@').is_some_and(|(user, host)| {
                !user.is_empty() && !host.is_empty() && !email.contains(char::is_whitespace)
            })
        });
        let url = self.contact_url.trim();
        let url = (url.starts_with("https://") || url.starts_with("http://")).then_some(url);
        (name.is_some() || email.is_some() || url.is_some()).then_some(Contact { name, email, url })
    }
}

/// The address a site is reached at, from its `domain`: as written when it
/// starts with `http://` or `https://`, else with `https://` in front, and
/// without a slash at the end. `None` when there is no domain.
pub fn address(domain: &str) -> Option<String> {
    let domain = domain.trim().trim_end_matches('/');
    if domain.is_empty() {
        None
    } else if domain.starts_with("https://") || domain.starts_with("http://") {
        Some(domain.to_string())
    } else {
        Some(format!("https://{domain}"))
    }
}

/// Who runs an installation; see [`Site::contact`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contact<'a> {
    pub name: Option<&'a str>,
    pub email: Option<&'a str>,
    pub url: Option<&'a str>,
}

impl Default for Site {
    /// Every page on, and for the map, the whole world.
    fn default() -> Self {
        Self {
            domain: String::new(),
            title: String::new(),
            message: String::new(),
            announcement: String::new(),
            nodes: true,
            chat: true,
            everything: true,
            graphs: true,
            stats: true,
            top: true,
            map: true,
            api: true,
            contact_name: String::new(),
            contact_email: String::new(),
            contact_url: String::new(),
            // The whole world, from Alaska to the south of Patagonia.
            map_top_left_lat: 75.0,
            map_top_left_lon: -180.0,
            map_bottom_right_lat: -60.0,
            map_bottom_right_lon: 180.0,
            map_interval: 3,
            map_tile_url: String::new(),
            map_tile_attribution: String::new(),
            map_tile_max_zoom: 19,
            map_tile_name: String::new(),
            map_kiosk_lock: false,
            firehose_interval: 3,
        }
    }
}

/// How the broker is reached.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    /// MQTT over TCP, the usual.
    #[default]
    Tcp,
    /// MQTT over WebSocket, for brokers that are only reachable through a web
    /// server, as many MeshCore ones are.
    Websocket,
}

/// Which MQTT to speak.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Protocol {
    /// MQTT 5 first, and 3.1.1 when the broker does not take it.
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "5")]
    V5,
    #[serde(rename = "3.1.1")]
    V311,
}

/// `[mqtt]`: the broker the observers publish to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Mqtt {
    pub server: String,
    /// When not given: 1883, or 8883 with TLS, over TCP; 80, or 443 with TLS,
    /// over WebSocket.
    pub port: Option<u16>,
    pub transport: Transport,
    pub protocol: Protocol,
    /// The WebSocket's path on the server.
    pub path: String,
    pub topics: Vec<String>,
    pub username: String,
    pub password: String,
    pub tls: bool,
    pub tls_ca_file: String,
    pub tls_client_cert: String,
    pub tls_client_key: String,
}

impl Default for Mqtt {
    fn default() -> Self {
        Self {
            server: String::new(),
            port: None,
            transport: Transport::Tcp,
            protocol: Protocol::Auto,
            path: "/".into(),
            topics: vec!["meshcore/#".into()],
            username: String::new(),
            password: String::new(),
            tls: false,
            tls_ca_file: String::new(),
            tls_client_cert: String::new(),
            tls_client_key: String::new(),
        }
    }
}

impl Mqtt {
    /// The port, given or the default for the transport.
    pub fn port(&self) -> u16 {
        self.port.unwrap_or(match (self.transport, self.tls) {
            (Transport::Tcp, false) => 1883,
            (Transport::Tcp, true) => 8883,
            (Transport::Websocket, false) => 80,
            (Transport::Websocket, true) => 443,
        })
    }
}

/// `[ingest]`: what is kept of what arrives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ingest {
    /// Minutes between the observer statistics kept for each observer; 0 keeps
    /// every one. A restart is kept whatever this says.
    pub observer_stats_minutes: u32,
    /// Hashtag channels to read, by name, with or without their `#`: each the
    /// same as a `[[channel]]` with only its name, in one line for many.
    pub hashtags: Vec<String>,
    /// Whether hashtag channels are found by trying names: the built-in list,
    /// the file below, and the hashtags people mention in the channels read.
    pub discover_hashtags: bool,
    /// A file of more hashtag names to try, one per line; none when empty.
    pub hashtag_wordlist: String,
}

impl Default for Ingest {
    fn default() -> Self {
        Self {
            observer_stats_minutes: 5,
            hashtags: Vec::new(),
            discover_hashtags: true,
            hashtag_wordlist: String::new(),
        }
    }
}

/// `[[channel]]`: a group channel to read.
///
/// A hashtag channel, whose name starts with `#`, needs no key: its key is made
/// from its name, as the firmware makes it. Any other needs its key, as the
/// apps share it: 16 or 32 bytes, in base64 or hex.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Channel {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// `[database]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Database {
    /// `sqlite:///relative.db`, `sqlite:////absolute.db` or
    /// `postgresql://user:password@host/database`.
    pub connection_string: String,
}

impl Default for Database {
    fn default() -> Self {
        Self {
            connection_string: "sqlite:///meshview-core.db".into(),
        }
    }
}

/// `[cleanup]`: pruning old data, daily.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cleanup {
    pub enabled: bool,
    pub days_to_keep: u32,
    pub hour: u8,
    pub minute: u8,
    pub vacuum: bool,
}

impl Default for Cleanup {
    fn default() -> Self {
        Self {
            enabled: false,
            days_to_keep: 14,
            hour: 2,
            minute: 0,
            vacuum: false,
        }
    }
}

/// `[snapshot]`: when the previous UTC day's figures are recorded, daily.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Snapshot {
    pub hour: u8,
    pub minute: u8,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self { hour: 1, minute: 0 }
    }
}

/// `[logging]`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Logging {
    pub access_log: bool,
}

/// Where the configuration is looked for when none is named, in order: the
/// working directory first, then the system's place for it. Both optional:
/// without either, the defaults and the environment are the configuration.
pub const SEARCHED: [&str; 2] = ["config.toml", "/etc/meshview-core/config.toml"];

/// The first of `candidates` that exists.
pub fn first_existing<'a>(candidates: &[&'a Path]) -> Option<&'a Path> {
    candidates.iter().copied().find(|path| path.exists())
}

impl Config {
    /// Reads the file at `path`, if there is one, and applies the environment.
    ///
    /// A missing file is an error only when `required` is set, which is the case
    /// when somebody named it. Otherwise the defaults and the environment are a
    /// complete configuration, which is what a container started with nothing but
    /// variables wants.
    pub fn load(path: &Path, required: bool) -> Result<Self> {
        let (text, source) = match std::fs::read_to_string(path) {
            Ok(text) => (text, Some(path.to_path_buf())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !required => {
                (String::new(), None)
            }
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };

        let mut table: Table =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        let database_in_file = names_the_database(&table);
        let environment = apply_env(&mut table, std::env::vars())?;

        let mut config: Self = Value::Table(table)
            .try_into()
            .with_context(|| match &source {
                Some(path) => format!("in {} or the environment", path.display()),
                None => "in the environment".to_string(),
            })?;
        config.source = source;
        config.environment = environment;
        config.database_in_file = database_in_file;
        Ok(config)
    }

    /// Parses TOML text, without the environment.
    pub fn parse(text: &str) -> Result<Self> {
        Ok(toml::from_str(text)?)
    }

    /// Parses TOML text and lays these variables over it, as [`Config::load`]
    /// does with the real environment.
    pub fn parse_with_env(
        text: &str,
        vars: impl IntoIterator<Item = (String, String)>,
    ) -> Result<Self> {
        let mut table: Table = toml::from_str(text)?;
        let database_in_file = names_the_database(&table);
        let environment = apply_env(&mut table, vars)?;
        let mut config: Self = Value::Table(table).try_into()?;
        config.environment = environment;
        config.database_in_file = database_in_file;
        Ok(config)
    }

    /// The `MESHVIEW_CORE_` variables that set keys, by name: what to log at
    /// start, without their values, which can be secrets.
    pub fn environment_variables(&self) -> impl Iterator<Item = &str> {
        self.environment.iter().map(|setting| setting.name.as_str())
    }

    /// Where the database's connection string came from, to log beside it: a
    /// variable left set in the environment wins over the file without a word
    /// otherwise.
    pub fn database_origin(&self) -> String {
        let from_env =
            self.environment.iter().rev().find(|setting| {
                setting.section == "database" && setting.key == "connection_string"
            });
        match from_env {
            Some(setting) => format!("set by {}", setting.name),
            None if self.database_in_file => "set in the configuration file".to_string(),
            None => "the default".to_string(),
        }
    }

    /// The file this came from, or none when it is defaults and environment only.
    pub fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }

    /// Where the web server listens.
    pub fn listen_addr(&self) -> Result<SocketAddr> {
        let ip = match self.server.bind.trim() {
            "" | "*" => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            bind => bind
                .parse()
                .with_context(|| format!("[server] bind is not an IP address: {bind}"))?,
        };
        Ok(SocketAddr::new(ip, self.server.port))
    }

    /// The database to use.
    pub fn database(&self) -> Result<DatabaseUrl> {
        DatabaseUrl::parse(self.database.connection_string.trim())
    }
}

/// Whether a parsed file has `[database] connection_string`.
fn names_the_database(table: &Table) -> bool {
    table
        .get("database")
        .and_then(Value::as_table)
        .is_some_and(|database| database.contains_key("connection_string"))
}

/// Lays `MESHVIEW_CORE_<SECTION>__<KEY>` variables over a parsed file, and answers
/// those it laid.
///
/// Each value is read as the type its key has, which the defaults say. A key
/// that has no default to go by (an optional number) is read as a TOML value if
/// it is one and as a string otherwise. Unknown sections and keys are put in
/// anyway, so that reading the result refuses them as it would in the file.
fn apply_env(
    table: &mut Table,
    vars: impl IntoIterator<Item = (String, String)>,
) -> Result<Vec<EnvSetting>> {
    let mut applied = Vec::new();
    let defaults = Table::try_from(Config::default()).expect("the defaults serialise");
    let a_string = Value::String(String::new());

    for (name, raw) in vars {
        let Some(rest) = name.strip_prefix(ENV_PREFIX) else {
            continue;
        };
        let Some((section, key)) = rest.split_once(ENV_SEPARATOR) else {
            continue;
        };
        if section.is_empty() || key.is_empty() {
            continue;
        }
        let (section, key) = (section.to_lowercase(), key.to_lowercase());

        let expected = defaults.get(&section).and_then(|s| match s {
            // A section that is a map of strings, such as the channel colours.
            Value::Table(keys) if keys.is_empty() => Some(&a_string),
            Value::Table(keys) => keys.get(&key),
            _ => None,
        });
        let value = coerce(&raw, expected).with_context(|| format!("{name}={raw:?}"))?;

        let entry = table
            .entry(section.clone())
            .or_insert_with(|| Value::Table(Table::new()));
        let Value::Table(keys) = entry else {
            bail!("{name}: [{section}] is not a section");
        };
        keys.insert(key.clone(), value);
        applied.push(EnvSetting { name, section, key });
    }
    Ok(applied)
}

/// Reads a value from the environment as the type of `expected`.
fn coerce(raw: &str, expected: Option<&Value>) -> Result<Value> {
    let literal = || {
        toml::from_str::<Table>(&format!("v = {raw}"))
            .ok()
            .and_then(|mut table| table.remove("v"))
    };

    Ok(match expected {
        Some(Value::String(_)) => Value::String(raw.to_string()),
        Some(Value::Boolean(_)) => Value::Boolean(match raw.trim().to_lowercase().as_str() {
            "1" | "yes" | "true" | "on" => true,
            "0" | "no" | "false" | "off" => false,
            _ => bail!("not a boolean"),
        }),
        Some(Value::Integer(_)) => match literal() {
            Some(value @ Value::Integer(_)) => value,
            _ => bail!("not a whole number"),
        },
        Some(Value::Float(_)) => match literal() {
            Some(Value::Float(f)) => Value::Float(f),
            Some(Value::Integer(i)) => Value::Float(i as f64),
            _ => bail!("not a number"),
        },
        Some(Value::Array(_)) => match literal() {
            Some(value @ Value::Array(_)) => value,
            _ => bail!("not a list, such as [\"a\", \"b\"]"),
        },
        _ => literal().unwrap_or_else(|| Value::String(raw.to_string())),
    })
}

/// Which database, and where.
#[derive(Clone, PartialEq, Eq)]
pub enum DatabaseUrl {
    /// A SQLite file.
    Sqlite(PathBuf),
    /// A PostgreSQL database, as a `postgresql://` URL the driver takes.
    Postgres(String),
}

impl fmt::Debug for DatabaseUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(path) => f.debug_tuple("Sqlite").field(path).finish(),
            Self::Postgres(_) => f.debug_tuple("Postgres").field(&self.to_string()).finish(),
        }
    }
}

/// The database as it can be logged: a SQLite path, or a PostgreSQL URL with
/// its password left out.
impl fmt::Display for DatabaseUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(path) => write!(f, "{}", path.display()),
            Self::Postgres(url) => {
                let Some((scheme, rest)) = url.split_once("://") else {
                    return f.write_str(url);
                };
                match rest.split_once('@') {
                    Some((user, host)) => {
                        let user = user.split(':').next().unwrap_or(user);
                        write!(f, "{scheme}://{user}@{host}")
                    }
                    None => f.write_str(url),
                }
            }
        }
    }
}

impl DatabaseUrl {
    /// Reads a connection string, in the form Meshview's take.
    ///
    /// SQLite is `sqlite:///relative/path` or `sqlite:////absolute/path`, three
    /// slashes and then the path. A driver name after a `+`, such as
    /// `sqlite+aiosqlite://`, means nothing here and is accepted and ignored, and
    /// so is a query string.
    ///
    /// PostgreSQL comes as `postgresql://user:password@host:port/database`,
    /// with or without a driver (`postgresql+asyncpg://`), and is handed to the
    /// driver as `postgresql://`. `ssl=` is the driver's `sslmode=`, and is
    /// renamed; anything else in the query string goes through as it is.
    pub fn parse(value: &str) -> Result<Self> {
        let Some((scheme, rest)) = value.split_once("://") else {
            bail!("[database] connection_string is not a URL: {value}");
        };
        let dialect = scheme.split('+').next().unwrap_or(scheme);

        match dialect {
            "sqlite" => {
                let Some(path) = rest.strip_prefix('/') else {
                    bail!(
                        "[database] connection_string needs three slashes before a SQLite \
                         path, as in sqlite:///meshview-core.db: {value}"
                    );
                };
                let path = path.split('?').next().unwrap_or(path);
                if path.is_empty() || path == ":memory:" {
                    bail!("[database] connection_string has to name a SQLite file: {value}");
                }
                Ok(Self::Sqlite(PathBuf::from(path)))
            }
            "postgresql" | "postgres" => {
                let (location, query) = match rest.split_once('?') {
                    Some((location, query)) => (location, Some(query)),
                    None => (rest, None),
                };
                if location.is_empty() {
                    bail!("[database] connection_string has to name a PostgreSQL server: {value}");
                }
                let mut url = format!("postgresql://{location}");
                if let Some(query) = query {
                    let params: Vec<String> = query
                        .split('&')
                        .filter(|param| !param.is_empty())
                        .map(|param| match param.split_once('=') {
                            Some(("ssl", mode)) => format!("sslmode={}", ssl_mode(mode)),
                            _ => param.to_string(),
                        })
                        .collect();
                    if !params.is_empty() {
                        url.push('?');
                        url.push_str(&params.join("&"));
                    }
                }
                Ok(Self::Postgres(url))
            }
            _ => bail!("[database] connection_string names an unknown database: {value}"),
        }
    }
}

/// `ssl` values as the driver's `sslmode`: its booleans, and the
/// modes, which are the same words.
fn ssl_mode(value: &str) -> &str {
    match value {
        "true" | "True" => "require",
        "false" | "False" => "disable",
        mode => mode,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const SAMPLE: &str = include_str!("../../sample.config.toml");

    fn env(vars: &[(&str, &str)]) -> Vec<(String, String)> {
        vars.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn the_sample_is_a_valid_configuration() {
        let config = Config::parse(SAMPLE).unwrap();
        assert_eq!(config.site.title, "My Mesh");
        assert!(config.site.nodes);
        assert_eq!(config.mqtt.topics, ["meshcore/#"]);
    }

    #[test]
    fn nothing_at_all_is_the_defaults() {
        let config = Config::parse("").unwrap();
        assert_eq!(config, Config::default());
        assert_eq!(
            config.listen_addr().unwrap(),
            "0.0.0.0:8082".parse().unwrap()
        );
        assert_eq!(config.mqtt.port(), 1883);
        assert!(config.channels.is_empty());
        assert_eq!(config.ingest.observer_stats_minutes, 5);
    }

    #[test]
    fn typos_are_refused() {
        assert!(Config::parse("[mqtt]\npasword = \"x\"\n").is_err());
        assert!(Config::parse("[sitte]\ntitle = \"x\"\n").is_err());
        assert!(Config::parse("[server]\nport = \"8082\"\n").is_err());
        assert!(Config::parse("[server]\nport = 70000\n").is_err());
        assert!(Config::parse("[mqtt]\ntransport = \"udp\"\n").is_err());
        assert!(Config::parse("[mqtt]\nprotocol = \"4\"\n").is_err());
        assert_eq!(
            Config::parse("[mqtt]\nprotocol = \"3.1.1\"\n")
                .unwrap()
                .mqtt
                .protocol,
            Protocol::V311
        );
        assert!(Config::parse("[[channel]]\nname = \"#x\"\nkee = \"y\"\n").is_err());
    }

    #[test]
    fn the_port_follows_the_transport() {
        let port = |text| Config::parse(text).unwrap().mqtt.port();
        assert_eq!(port("[mqtt]\ntls = true\n"), 8883);
        assert_eq!(port("[mqtt]\ntransport = \"websocket\"\n"), 80);
        assert_eq!(port("[mqtt]\ntransport = \"websocket\"\ntls = true\n"), 443);
        assert_eq!(port("[mqtt]\nport = 9001\ntls = true\n"), 9001);
    }

    #[test]
    fn channels_are_a_list_of_tables() {
        let config = Config::parse(
            "[[channel]]\nname = \"#galicia\"\n\n\
             [[channel]]\nname = \"Mesh\"\nkey = \"izOH6cXN6mrJ5e26oRXNcg==\"\n",
        )
        .unwrap();
        assert_eq!(config.channels.len(), 2);
        assert_eq!(config.channels[0].key, None);
        assert_eq!(config.channels[1].name, "Mesh");
    }

    #[test]
    fn hashtags_are_a_list_of_names() {
        let config = Config::parse("[ingest]\nhashtags = [\"#marin\", \"csi\"]\n").unwrap();
        assert_eq!(config.ingest.hashtags, ["#marin", "csi"]);
        let config = Config::parse_with_env(
            "",
            env(&[("MESHVIEW_CORE_INGEST__HASHTAGS", r##"["#csy"]"##)]),
        )
        .unwrap();
        assert_eq!(config.ingest.hashtags, ["#csy"]);
    }

    #[test]
    fn the_environment_wins_and_keeps_each_key_its_type() {
        let config = Config::parse_with_env(
            "[mqtt]\nserver = \"from-file\"\npassword = \"file\"\n",
            env(&[
                ("MESHVIEW_CORE_MQTT__SERVER", "from-env"),
                ("MESHVIEW_CORE_MQTT__PASSWORD", "1234"),
                ("MESHVIEW_CORE_MQTT__TLS", "True"),
                ("MESHVIEW_CORE_MQTT__PORT", "8884"),
                ("MESHVIEW_CORE_MQTT__TRANSPORT", "websocket"),
                ("MESHVIEW_CORE_MQTT__TOPICS", r#"["meshcore/GAL/#"]"#),
                ("MESHVIEW_CORE_SITE__MAP_TOP_LEFT_LAT", "43"),
                ("MESHVIEW_CORE_INGEST__OBSERVER_STATS_MINUTES", "0"),
                ("MESHVIEW_CORE_CONFIG", "ignored"),
                ("MESHVIEW_MQTT__SERVER", "Meshview's, ignored"),
                ("PATH", "ignored"),
            ]),
        )
        .unwrap();

        assert_eq!(config.mqtt.server, "from-env");
        assert_eq!(config.mqtt.password, "1234");
        assert!(config.mqtt.tls);
        assert_eq!(config.mqtt.port, Some(8884));
        assert_eq!(config.mqtt.transport, Transport::Websocket);
        assert_eq!(config.mqtt.topics, ["meshcore/GAL/#"]);
        assert_eq!(config.site.map_top_left_lat, 43.0);
        assert_eq!(config.ingest.observer_stats_minutes, 0);
    }

    #[test]
    fn the_environment_is_checked_as_the_file_is() {
        let refused =
            |name: &str, value: &str| Config::parse_with_env("", env(&[(name, value)])).is_err();
        assert!(refused("MESHVIEW_CORE_MQTT__PASWORD", "x"));
        assert!(refused("MESHVIEW_CORE_MQTT__TLS", "maybe"));
        assert!(refused("MESHVIEW_CORE_SERVER__PORT", "http"));
        assert!(refused("MESHVIEW_CORE_MQTT__TOPICS", "meshcore/#"));
    }

    #[test]
    fn where_the_database_was_named_is_known() {
        let default = Config::parse_with_env("", Vec::new()).unwrap();
        assert_eq!(default.database_origin(), "the default");

        let file = "[database]\nconnection_string = \"sqlite:////var/lib/m/core.db\"\n";
        let in_file = Config::parse_with_env(file, Vec::new()).unwrap();
        assert_eq!(in_file.database_origin(), "set in the configuration file");

        let overridden = Config::parse_with_env(
            file,
            env(&[
                (
                    "MESHVIEW_CORE_DATABASE__CONNECTION_STRING",
                    "sqlite:////data/core.db",
                ),
                ("MESHVIEW_CORE_MQTT__PASSWORD", "secret"),
            ]),
        )
        .unwrap();
        assert_eq!(
            overridden.database_origin(),
            "set by MESHVIEW_CORE_DATABASE__CONNECTION_STRING"
        );
        // Names only: values can be secrets.
        let names: Vec<_> = overridden.environment_variables().collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(names.contains(&"MESHVIEW_CORE_MQTT__PASSWORD"));
    }

    #[test]
    fn the_working_directory_comes_before_the_system() {
        let dir = tempfile::TempDir::new().unwrap();
        let local = dir.path().join("config.toml");
        let system = dir.path().join("etc-config.toml");
        let candidates = [local.as_path(), system.as_path()];

        assert_eq!(first_existing(&candidates), None);
        std::fs::write(&system, "").unwrap();
        assert_eq!(first_existing(&candidates), Some(system.as_path()));
        std::fs::write(&local, "").unwrap();
        assert_eq!(first_existing(&candidates), Some(local.as_path()));
        assert_eq!(SEARCHED[1], "/etc/meshview-core/config.toml");
    }

    /// Every key there is, as sections of key names: the defaults with every
    /// optional key given a value, so that serialising them leaves none out.
    /// A new optional key has to be set here too, or the check below misses it.
    fn every_key() -> BTreeMap<String, Vec<String>> {
        let mut config = Config::default();
        config.mqtt.port = Some(1883);
        config.channels = vec![Channel {
            name: "Mesh".into(),
            key: Some(String::new()),
        }];

        Table::try_from(config)
            .unwrap()
            .into_iter()
            .map(|(section, keys)| {
                let keys = match keys {
                    Value::Table(keys) => keys.keys().cloned().collect(),
                    Value::Array(tables) => match tables.first() {
                        Some(Value::Table(keys)) => keys.keys().cloned().collect(),
                        _ => Vec::new(),
                    },
                    _ => Vec::new(),
                };
                (section, keys)
            })
            .collect()
    }

    /// The documented keys, by section: the rows of each section's table in
    /// docs/configuration.md, under a heading `[section]` or `[[section]]`.
    fn documented_keys() -> BTreeMap<String, Vec<String>> {
        const DOCS: &str = include_str!("../../docs/configuration.md");
        let mut documented = BTreeMap::new();

        for part in DOCS.split("\n### `[").skip(1) {
            let part = part.trim_start_matches('[');
            let (section, body) = part.split_once(']').unwrap();
            let body = body.split("\n## ").next().unwrap();
            let keys = body
                .lines()
                .filter_map(|line| line.strip_prefix("| `"))
                .filter_map(|line| line.split_once("` |"))
                .map(|(key, _)| key.to_string())
                .collect();
            documented.insert(section.to_string(), keys);
        }
        documented
    }

    #[test]
    fn the_documentation_has_every_key_and_no_other() {
        let every = every_key();
        let documented = documented_keys();

        assert_eq!(
            every.keys().collect::<Vec<_>>(),
            documented.keys().collect::<Vec<_>>(),
            "docs/configuration.md and the code disagree about the sections"
        );
        for (section, keys) in &every {
            let mut keys = keys.clone();
            let mut written = documented[section].clone();
            keys.sort();
            written.sort();
            assert_eq!(
                keys, written,
                "docs/configuration.md and the code disagree about [{section}]"
            );
        }
    }

    #[test]
    fn connection_strings_are_read() {
        let sqlite = |value| DatabaseUrl::parse(value).unwrap();
        assert_eq!(
            sqlite("sqlite:///meshview-core.db"),
            DatabaseUrl::Sqlite("meshview-core.db".into())
        );
        assert_eq!(
            sqlite("sqlite+aiosqlite:////var/lib/core/core.db?mode=ro"),
            DatabaseUrl::Sqlite("/var/lib/core/core.db".into())
        );
        assert!(DatabaseUrl::parse("sqlite://core.db").is_err());
        assert!(DatabaseUrl::parse("sqlite:///:memory:").is_err());
        let postgres = |value| match DatabaseUrl::parse(value).unwrap() {
            DatabaseUrl::Postgres(url) => url,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            postgres("postgresql+asyncpg://u:p@h:5432/db"),
            "postgresql://u:p@h:5432/db"
        );
        assert_eq!(postgres("postgres://u@h/db"), "postgresql://u@h/db");
        assert_eq!(
            postgres("postgresql://u:p@h/db?ssl=require&application_name=mv"),
            "postgresql://u:p@h/db?sslmode=require&application_name=mv"
        );
        assert!(DatabaseUrl::parse("postgresql://").is_err());
        // Never the password where it could be logged.
        let url = DatabaseUrl::parse("postgresql://u:secret@h/db").unwrap();
        assert_eq!(url.to_string(), "postgresql://u@h/db");
        assert!(!format!("{url:?}").contains("secret"));
        assert!(DatabaseUrl::parse("core.db").is_err());
    }
}
