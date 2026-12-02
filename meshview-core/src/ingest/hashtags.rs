// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! Finding hashtag channels by name.
//!
//! A hashtag channel's key is made from its name, so anybody who knows the
//! name can read it: that is what a hashtag channel is for. Trying names is
//! what a person does in the app, done with a list: the names here, those in
//! the operator's file, and those people mention in the channels already read.
//! A channel with a key of its own is beyond this, as it should be.
//!
//! The keys are worked out once, and kept by the byte a packet names its
//! channel with, so a message is only tried against the names that could read
//! it: one in 256.

use crate::meshcore::{self, ChannelSecret, GroupText};
use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use tracing::info;

/// Names to try on any mesh: the usual channels of the apps and the
/// communities, in the languages of the meshes Meshview Core is run on first.
/// A community's own are better in the operator's file.
const BUILT_IN: &[&str] = &[
    "test",
    "testing",
    "ping",
    "pong",
    "bot",
    "bots",
    "echo",
    "general",
    "chat",
    "random",
    "offtopic",
    "off-topic",
    "local",
    "mesh",
    "meshcore",
    "lora",
    "radio",
    "ham",
    "hamradio",
    "news",
    "weather",
    "wx",
    "alerts",
    "alert",
    "emergency",
    "emergencies",
    "sos",
    "help",
    "info",
    "status",
    "admin",
    "dev",
    "repeaters",
    "repeater",
    "nodes",
    "map",
    "trace",
    "telemetry",
    "sensors",
    "public",
    "europe",
    "eu",
    "spain",
    "espana",
    "es",
    "portugal",
    "pt",
    "pruebas",
    "prueba",
    "ayuda",
    "emergencias",
    "noticias",
    "tiempo",
    "meteo",
    "repetidores",
    "nodos",
    "probas",
    "proba",
    "axuda",
    "tempo",
    "testes",
    "teste",
    "ajuda",
    "emergencia",
    "galicia",
    "asturias",
    "madrid",
    "catalunya",
    "euskadi",
    "andalucia",
    "valencia",
    "aragon",
    "castilla",
    "leon",
    "cantabria",
    "navarra",
    "murcia",
    "extremadura",
    "canarias",
    "baleares",
    "rioja",
    // Galicia's cities and provinces.
    "galiza",
    "coruna",
    "acoruna",
    "corunha",
    "santiago",
    "compostela",
    "ferrol",
    "lugo",
    "ourense",
    "pontevedra",
    "vigo",
    // Portugal's: its districts and regions, with and without their accents.
    "lisboa",
    "porto",
    "aveiro",
    "beja",
    "braga",
    "braganca",
    "bragança",
    "castelo-branco",
    "coimbra",
    "evora",
    "évora",
    "faro",
    "guarda",
    "leiria",
    "portalegre",
    "santarem",
    "santarém",
    "setubal",
    "setúbal",
    "viana",
    "viana-do-castelo",
    "vila-real",
    "viseu",
    "gaia",
    "minho",
    "alentejo",
    "algarve",
    "madeira",
    "acores",
    "açores",
    "norte",
    "sul",
];

/// How many names are learnt from the messages at most, so that a channel
/// full of made-up hashtags cannot make the list grow without end.
const MAX_LEARNT: usize = 10_000;

/// The longest name tried, without its `#`.
const MAX_NAME: usize = 32;

/// The names not yet found, by the channel byte their keys give.
pub struct Hashtags {
    by_hash: HashMap<u8, Vec<(String, ChannelSecret)>>,
    known: HashSet<String>,
    learnt: usize,
}

impl Hashtags {
    /// The built-in names, and those of `file`, one per line, with or without
    /// their `#`.
    pub fn new(file: Option<&str>) -> Result<Self> {
        let mut hashtags = Self {
            by_hash: HashMap::new(),
            known: HashSet::new(),
            learnt: 0,
        };
        for name in BUILT_IN {
            hashtags.add(name);
        }
        if let Some(file) = file {
            let text = std::fs::read_to_string(file)
                .with_context(|| format!("[ingest] hashtag_wordlist: reading {file}"))?;
            let before = hashtags.len();
            for line in text.lines() {
                hashtags.add(line);
            }
            info!("{} hashtag names read from {file}", hashtags.len() - before);
        }
        Ok(hashtags)
    }

    /// How many names there are to try.
    pub fn len(&self) -> usize {
        self.by_hash.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Adds a name to try, as `#name`, lowercase, as the apps make them.
    fn add(&mut self, name: &str) -> bool {
        let Some(name) = hashtag_name(name) else {
            return false;
        };
        if !self.known.insert(name.clone()) {
            return false;
        }
        let secret = ChannelSecret::hashtag(&name);
        self.by_hash
            .entry(secret.hash())
            .or_default()
            .push((name, secret));
        true
    }

    /// The first name whose key reads this group message, and the message.
    pub fn read(&self, payload: &[u8]) -> Option<(String, ChannelSecret, GroupText)> {
        let hash = meshcore::group_channel_hash(payload)?;
        self.by_hash.get(&hash)?.iter().find_map(|(name, secret)| {
            meshcore::group_text(payload, secret).map(|text| (name.clone(), secret.clone(), text))
        })
    }

    /// Stops trying a name, now that its channel is read as any other.
    pub fn found(&mut self, name: &str) {
        for names in self.by_hash.values_mut() {
            names.retain(|(other, _)| other != name);
        }
    }

    /// Learns the hashtags a message mentions.
    pub fn learn(&mut self, text: &str) {
        for word in text.split(|c: char| c.is_whitespace() || ",.;:!?()[]{}\"'".contains(c)) {
            if self.learnt >= MAX_LEARNT {
                return;
            }
            if let Some(name) = word.strip_prefix('#')
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
                && self.add(name)
            {
                self.learnt += 1;
            }
        }
    }
}

/// A hashtag channel's name as the apps make it, `#name` in lowercase, from
/// one with or without its `#`; `None` when it cannot be one: empty, longer
/// than [`MAX_NAME`], or with spaces.
pub fn hashtag_name(name: &str) -> Option<String> {
    let name = name.trim().trim_start_matches('#').to_lowercase();
    if name.is_empty()
        || name.chars().count() > MAX_NAME
        || name.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    Some(format!("#{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_kept_as_the_apps_make_them() {
        let mut hashtags = Hashtags::new(None).unwrap();
        let before = hashtags.len();
        assert!(!hashtags.add("#Test"));
        assert!(hashtags.add("#Marin"));
        assert!(hashtags.known.contains("#marin"));
        assert!(!hashtags.add("two words"));
        assert_eq!(hashtags.len(), before + 1);
        assert_eq!(hashtag_name(" Marin ").as_deref(), Some("#marin"));
        assert_eq!(hashtag_name("#").as_deref(), None);
    }

    #[test]
    fn no_name_is_built_in_twice() {
        let names: HashSet<_> = BUILT_IN.iter().collect();
        assert_eq!(names.len(), BUILT_IN.len());
        assert_eq!(Hashtags::new(None).unwrap().len(), BUILT_IN.len());
    }

    #[test]
    fn hashtags_mentioned_are_learnt() {
        let mut hashtags = Hashtags::new(None).unwrap();
        hashtags.learn("pasaos por #Marin, y por #test! #no#valid");
        assert!(hashtags.known.contains("#marin"));
        assert!(!hashtags.known.contains("#no#valid"));
        assert_eq!(hashtags.learnt, 1);
    }
}
