// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! MeshCore reactions, as its apps send them: MeshCore has no reaction
//! packet, and they send a short text that names the message reacted to by
//! a hash of it. Read in both forms in use:
//!
//! - MeshCore One's, `@[sender]emoji` (or, before its 1.4.1, the emoji
//!   first) and the hash on a line of its own: the first 40 bits of the
//!   SHA-256 of the message's body and its sender's clock, in Crockford's
//!   Base32. See its `docs/Reactions.md`, `ReactionParser.swift` and
//!   `parseChannelMessage`.
//! - meshcore-open's, `r:hhhh:ii`: the low 16 bits of a string hash of the
//!   sender's clock in decimal, the sender's name and the first five UTF-16
//!   units of the text, and the emoji by its place in its table, below.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unicode_segmentation::UnicodeSegmentation;

/// A reaction: its emoji, and how it names the message it answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reaction {
    /// MeshCore One's: to a message by whom, and its hash.
    MeshCoreOne {
        emoji: String,
        to: String,
        hash: String,
    },
    /// meshcore-open's, by its own hash.
    Open { emoji: String, hash: String },
}

impl Reaction {
    /// As the API gives it: a MeshCore One's with its `hash` and whom it
    /// answers, a meshcore-open's with its `open_hash`.
    pub fn to_json(&self) -> Value {
        match self {
            Self::MeshCoreOne { emoji, to, hash } => {
                json!({"emoji": emoji, "to": to, "hash": hash})
            }
            Self::Open { emoji, hash } => json!({"emoji": emoji, "open_hash": hash}),
        }
    }
}

/// The body of a message as MeshCore One reads it, which its hash and a
/// reaction are made of: what follows the first colon of the whole text,
/// `sender: body`, without the spaces and tabs around it. The name the
/// message was sent under is put back first, since it is split at its first
/// colon and space here.
pub fn body(sender: Option<&str>, text: &str) -> String {
    let whole = match sender {
        Some(sender) => format!("{sender}: {text}"),
        None => text.to_string(),
    };
    // Swift's split leaves out what is empty, before it counts the split it
    // was asked for: colons at the start are skipped, and the split is at
    // the first one after them. With nothing after it, there is no sender,
    // and the whole text is the body as it is.
    match whole.trim_start_matches(':').split_once(':') {
        Some((_, body)) if !body.is_empty() => body.trim_matches(is_space).to_string(),
        _ => whole,
    }
}

/// Foundation's `whitespaces`: the tab and the spaces of category Zs, which
/// are Unicode's white space but the line breaks and other control
/// characters.
fn is_space(c: char) -> bool {
    c == '\t' || (c.is_whitespace() && !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'))
}

/// Crockford's Base32 alphabet, in lower case.
const CROCKFORD: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

/// MeshCore One's hash of a message: the first five bytes of the SHA-256 of
/// its body and the time the sender's clock gave it, four bytes
/// little-endian, in eight characters of Crockford's Base32.
pub fn mc1_hash(body: &str, sent_ts: i64) -> Option<String> {
    let sent_ts = u32::try_from(sent_ts).ok()?;
    let digest = Sha256::new()
        .chain_update(body.as_bytes())
        .chain_update(sent_ts.to_le_bytes())
        .finalize();
    let bits = digest[..5]
        .iter()
        .fold(0u64, |bits, byte| bits << 8 | u64::from(*byte));
    Some(
        (0..8)
            .map(|i| char::from(CROCKFORD[(bits >> (35 - 5 * i) & 31) as usize]))
            .collect(),
    )
}

/// The Dart VM's string hash, as meshcore-open uses it: one at a time over
/// UTF-16 units, kept to 30 bits, never 0.
fn dart_hash(input: &str) -> u32 {
    let mut hash: u32 = 0;
    for unit in input.encode_utf16() {
        hash = hash.wrapping_add(u32::from(unit));
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash = hash.wrapping_add(hash << 15);
    hash &= 0x3fff_ffff;
    hash.max(1)
}

/// meshcore-open's hash of a message, in four hexadecimal digits: of its
/// sender's clock in decimal, its sender's name and the first five UTF-16
/// units of its text.
pub fn open_hash(sent_ts: i64, sender: Option<&str>, text: &str) -> Option<String> {
    let sent_ts = u32::try_from(sent_ts).ok()?;
    let first: Vec<u16> = text.encode_utf16().take(5).collect();
    let input = format!(
        "{sent_ts}{}{}",
        sender.unwrap_or_default(),
        String::from_utf16_lossy(&first)
    );
    Some(format!("{:04x}", dart_hash(&input) & 0xffff))
}

/// A hash as MeshCore One reads it: eight of Crockford's, either case, its
/// look-alikes, O for 0 and I or L for 1, taken for what they stand for;
/// none if it is not one.
fn read_hash(text: &str) -> Option<String> {
    if text.chars().count() != 8 {
        return None;
    }
    text.chars()
        .map(|c| match c.to_ascii_lowercase() {
            'o' => Some('0'),
            'i' | 'l' => Some('1'),
            'u' => None,
            c if c.is_ascii_alphanumeric() => Some(c),
            _ => None,
        })
        .collect()
}

/// Whether a text is one emoji: one grapheme, an emoji by its first scalar,
/// or a keycap or symbol made one by what follows it. Not a digit, a hash
/// sign or a letter alone.
pub fn is_emoji(text: &str) -> bool {
    if text.graphemes(true).count() != 1 {
        return false;
    }
    let mut scalars = text.chars();
    let Some(first) = scalars.next() else {
        return false;
    };
    let more = scalars.next().is_some();
    let code = u32::from(first);
    if code > 0x238c {
        return !first.is_alphanumeric();
    }
    more && (first.is_ascii_digit()
        || matches!(first, '#' | '*' | '©' | '®' | '‼' | '⁉' | '™' | 'ℹ')
        || (0x2194..=0x21aa).contains(&code)
        || (0x231a..=0x231b).contains(&code)
        || code == 0x2328)
}

/// What a reaction says, if a message's body is one.
pub fn parse(body: &str) -> Option<Reaction> {
    if let Some(open) = parse_open(body) {
        return Some(open);
    }
    let (head, hash) = body.rsplit_once('\n')?;
    let hash = read_hash(hash)?;
    let (emoji, to) = match head.split_once("@[")? {
        ("", rest) => {
            let (to, emoji) = rest.split_once(']')?;
            (emoji, to)
        }
        (emoji, rest) => (emoji, rest.strip_suffix(']')?),
    };
    (!to.is_empty() && is_emoji(emoji)).then(|| Reaction::MeshCoreOne {
        emoji: emoji.to_string(),
        to: to.to_string(),
        hash,
    })
}

/// meshcore-open's form: `r:hhhh:ii`.
fn parse_open(body: &str) -> Option<Reaction> {
    let rest = body.strip_prefix("r:")?;
    let (hash, index) = rest.split_once(':')?;
    let lower_hex = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    if hash.len() != 4 || index.len() != 2 || !lower_hex(hash) || !lower_hex(index) {
        return None;
    }
    let emoji = OPEN_EMOJIS.get(usize::from_str_radix(index, 16).ok()?)?;
    Some(Reaction::Open {
        emoji: (*emoji).to_string(),
        hash: hash.to_string(),
    })
}

/// meshcore-open's reaction emojis, by the place its reactions name them by:
/// the lists of its emoji picker in order (quick, smileys, gestures, hearts,
/// objects). From zjs81/meshcore-open's `lib/widgets/emoji_picker.dart`,
/// MIT, Copyright (c) 2025 zjs81.
const OPEN_EMOJIS: [&str; 184] = [
    "👍",
    "❤️",
    "😂",
    "🎉",
    "👏",
    "🔥",
    "😀",
    "😃",
    "😄",
    "😁",
    "😅",
    "😂",
    "🤣",
    "😊",
    "😇",
    "🙂",
    "🙃",
    "😉",
    "😌",
    "😍",
    "🥰",
    "😘",
    "😗",
    "😙",
    "😚",
    "😋",
    "😛",
    "😝",
    "😜",
    "🤪",
    "🤨",
    "🧐",
    "🤓",
    "😎",
    "🥸",
    "🤩",
    "🥳",
    "😏",
    "😒",
    "😞",
    "😔",
    "😟",
    "😕",
    "🙁",
    "😣",
    "😖",
    "😫",
    "😩",
    "🥺",
    "😢",
    "😭",
    "😤",
    "😠",
    "😡",
    "🤬",
    "🤯",
    "😳",
    "🥵",
    "🥶",
    "😱",
    "😨",
    "😰",
    "😥",
    "😓",
    "🤗",
    "🤔",
    "🤭",
    "🤫",
    "🤥",
    "😶",
    "👍",
    "👎",
    "👊",
    "✊",
    "🤛",
    "🤜",
    "🤞",
    "✌️",
    "🤟",
    "🤘",
    "👌",
    "🤌",
    "🤏",
    "👈",
    "👉",
    "👆",
    "👇",
    "☝️",
    "👋",
    "🤚",
    "🖐️",
    "✋",
    "🖖",
    "👏",
    "🙌",
    "👐",
    "🤲",
    "🤝",
    "🙏",
    "✍️",
    "💅",
    "🤳",
    "💪",
    "❤️",
    "🧡",
    "💛",
    "💚",
    "💙",
    "💜",
    "🖤",
    "🤍",
    "🤎",
    "💔",
    "❤️‍🔥",
    "❤️‍🩹",
    "💕",
    "💞",
    "💓",
    "💗",
    "💖",
    "💘",
    "💝",
    "💟",
    "💌",
    "💢",
    "💥",
    "💫",
    "💦",
    "💨",
    "🕳️",
    "💬",
    "👁️‍🗨️",
    "🗨️",
    "🗯️",
    "💭",
    "🎉",
    "🎊",
    "🎈",
    "🎁",
    "🎀",
    "🪅",
    "🪆",
    "🏆",
    "🥇",
    "🥈",
    "🥉",
    "⚽",
    "⚾",
    "🥎",
    "🏀",
    "🏐",
    "🏈",
    "🏉",
    "🎾",
    "🥏",
    "🎳",
    "🏏",
    "🏑",
    "🏒",
    "🥍",
    "🏓",
    "🏸",
    "🥊",
    "🥋",
    "🥅",
    "⛳",
    "🔥",
    "⭐",
    "🌟",
    "✨",
    "⚡",
    "💡",
    "🔦",
    "🏮",
    "🪔",
    "📱",
    "💻",
    "⌚",
    "📷",
    "📺",
    "📻",
    "🎵",
    "🎶",
    "🚀",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mc1_hashes_are_meshcore_ones() {
        // The vectors MeshCore One's format is published with.
        assert_eq!(
            mc1_hash("Hello", 1_704_067_200).as_deref(),
            Some("b45pc4ek")
        );
        assert_eq!(
            mc1_hash("Hello world", 1_704_067_200).as_deref(),
            Some("7a6r3xy1")
        );
        assert_eq!(
            mc1_hash("café 👍 ok", 1_760_000_000).as_deref(),
            Some("8b5qzwf6")
        );
        assert_eq!(
            mc1_hash("", i64::from(u32::MAX)).as_deref(),
            Some("npah66y0")
        );
        assert_eq!(mc1_hash("Hello", -1), None);
        // Heard on #galicia, with the reactions that named them.
        let hash = |sender, text, sent_ts| mc1_hash(&body(Some(sender), text), sent_ts);
        assert_eq!(
            hash("🇪🇸EA1IXE", "Boas noites", 1796937717).as_deref(),
            Some("0akn6w70")
        );
        // Sent with a space at the end, which the body leaves out.
        assert_eq!(
            hash("1MQ_Qth🛖", "Boas noites ", 1796937672).as_deref(),
            Some("zqza4fxk")
        );
    }

    #[test]
    fn open_hashes_are_meshcore_opens() {
        // Heard on Public: r:242b:00 from Miguel🇵🇹C4/M, a 👍 to this.
        assert_eq!(
            open_hash(
                1796327221,
                Some("Aguia3🇵🇹 C8"),
                "@[Miguel🇵🇹C4/M] Boa noite "
            )
            .as_deref(),
            Some("242b")
        );
        assert_eq!(
            parse("r:242b:00"),
            Some(Reaction::Open {
                emoji: "👍".into(),
                hash: "242b".into()
            })
        );
    }

    #[test]
    fn the_body_is_meshcore_ones() {
        assert_eq!(body(Some("Ana"), " \thola\u{a0} "), "hola");
        // Line breaks stay.
        assert_eq!(body(Some("Ana"), "hola\n"), "hola\n");
        // A colon in the name: the body starts after the first.
        assert_eq!(body(Some("EA1:X"), "hola"), "X: hola");
        // No sender, no colon, or one only at an end: the text as it is.
        assert_eq!(body(None, " hola "), " hola ");
        assert_eq!(body(None, "Ana:hola "), "hola");
        assert_eq!(body(None, ":hola "), ":hola ");
        assert_eq!(body(None, "Ana:"), "Ana:");
        assert_eq!(body(None, ":"), ":");
        // MeshCore One's own cases, in SyncCoordinatorMessageHandlerTests.
        assert_eq!(body(None, ": some text"), ": some text");
        assert_eq!(body(None, "NodeName:"), "NodeName:");
        assert_eq!(body(None, "  NodeName  :  hello there  "), "hello there");
        // Colons at the start are skipped: the split is at the next one.
        assert_eq!(body(None, ": son las 10:30"), "30");
        assert_eq!(body(None, "::Ana: hola"), "hola");
        // Colons together after a sender: the body starts at the second.
        assert_eq!(body(None, "Ana:: hola"), ": hola");
        // A body of spaces only is empty.
        assert_eq!(body(Some("Ana"), " "), "");
    }

    #[test]
    fn reactions_are_read_either_way() {
        let reacted = Some(Reaction::MeshCoreOne {
            emoji: "💤".into(),
            to: "🇪🇸EA1IXE".into(),
            hash: "0akn6w70".into(),
        });
        assert_eq!(parse("@[🇪🇸EA1IXE]💤\n0akn6w70"), reacted);
        assert_eq!(parse("💤@[🇪🇸EA1IXE]\n0akn6w70"), reacted);
        // In upper case, or with an O for a 0.
        assert_eq!(parse("@[🇪🇸EA1IXE]💤\nOAKN6W7O"), reacted);
        assert_eq!(
            parse("@[Ana]1️⃣\nb45pc4ek").map(|r| r.to_json()),
            Some(json!({"emoji": "1️⃣", "to": "Ana", "hash": "b45pc4ek"}))
        );
    }

    #[test]
    fn messages_are_not_reactions() {
        for text in [
            "Boas noites",
            "hola, ¿qué tal?",
            "@[Solo probando] hola Óscar!!",
            "@[Solo probando]ok\nabcdefgh",
            "@[Solo probando]1\nabcdefgh",
            "@[Solo probando]👍👍\nabcdefgh",
            "@[Solo probando]👍\nabcdefg",
            "@[Solo probando]👍\nabcdefgu",
            "@[Solo probando]👍 abcdefgh",
            "@[]👍\nabcdefgh",
            "@[Solo probando]\nabcdefgh",
            "@[Solo probando]👍 hola\nabcdefgh",
            "r:242b:ff",
            "r:242B:00",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn emojis_are_told_from_text() {
        // A watch is an emoji with its variation selector, not without.
        for emoji in ["👍", "❤️", "👍🏽", "👨‍👩‍👧", "🇪🇸", "1️⃣", "©️", "⌚\u{fe0f}"]
        {
            assert!(is_emoji(emoji), "{emoji}");
        }
        for text in ["a", "1", "#", "©", "⌚", "日", "ok", "👍👍", ""] {
            assert!(!is_emoji(text), "{text}");
        }
        assert_eq!(OPEN_EMOJIS.len(), 184);
    }
}
