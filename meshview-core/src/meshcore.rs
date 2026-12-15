// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! MeshCore's packets, read as the firmware reads them.
//!
//! Everything here follows the stock firmware, and says where: what an
//! observer's software adds around a packet differs from one to the next, the
//! packet itself does not. A packet that the firmware would refuse is refused
//! here too.

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, KeyInit};
use ed25519_dalek::{Signature, VerifyingKey};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::fmt;

/// The largest packet on the air (`MAX_TRANS_UNIT`).
pub const MAX_PACKET: usize = 255;

/// The longest path, in bytes (`MAX_PATH_SIZE`).
pub const MAX_PATH: usize = 64;

/// The largest payload (`MAX_PACKET_PAYLOAD`).
pub const MAX_PAYLOAD: usize = 184;

/// The bytes of a public key, and of a signature.
pub const PUBLIC_KEY_SIZE: usize = 32;
const SIGNATURE_SIZE: usize = 64;

/// How much of an advert's data its signature covers, and the firmware reads
/// (`MAX_ADVERT_DATA_SIZE`).
const MAX_ADVERT_DATA: usize = 32;

/// The bytes of a group message's MAC (`CIPHER_MAC_SIZE`), and of an AES block.
const MAC_SIZE: usize = 2;
const BLOCK: usize = 16;

/// How a packet travels: the two low bits of its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Flooded, with transport codes.
    TransportFlood = 0,
    /// Flooded: every repeater adds its hash to the path.
    Flood = 1,
    /// Along a path given: every repeater takes itself off its front.
    Direct = 2,
    /// Along a path given, with transport codes.
    TransportDirect = 3,
}

impl Route {
    pub fn from_bits(bits: u8) -> Self {
        match bits & 0x03 {
            0 => Self::TransportFlood,
            1 => Self::Flood,
            2 => Self::Direct,
            _ => Self::TransportDirect,
        }
    }

    /// Whether it carries transport codes.
    pub fn has_transport_codes(self) -> bool {
        matches!(self, Self::TransportFlood | Self::TransportDirect)
    }

    /// Whether its path is the way it came, rather than the way it is to go.
    pub fn is_flood(self) -> bool {
        matches!(self, Self::TransportFlood | Self::Flood)
    }
}

/// What a packet carries: bits 2 to 5 of its header.
pub mod payload_type {
    pub const REQ: u8 = 0x00;
    pub const RESPONSE: u8 = 0x01;
    pub const TXT_MSG: u8 = 0x02;
    pub const ACK: u8 = 0x03;
    pub const ADVERT: u8 = 0x04;
    pub const GRP_TXT: u8 = 0x05;
    pub const GRP_DATA: u8 = 0x06;
    pub const ANON_REQ: u8 = 0x07;
    pub const PATH: u8 = 0x08;
    pub const TRACE: u8 = 0x09;
    pub const MULTIPART: u8 = 0x0A;
    pub const CONTROL: u8 = 0x0B;
    pub const RAW_CUSTOM: u8 = 0x0F;
}

/// A payload type's name, as the firmware calls it (`PAYLOAD_TYPE_*`).
pub fn payload_type_name(code: u8) -> &'static str {
    match code {
        payload_type::REQ => "REQ",
        payload_type::RESPONSE => "RESPONSE",
        payload_type::TXT_MSG => "TXT_MSG",
        payload_type::ACK => "ACK",
        payload_type::ADVERT => "ADVERT",
        payload_type::GRP_TXT => "GRP_TXT",
        payload_type::GRP_DATA => "GRP_DATA",
        payload_type::ANON_REQ => "ANON_REQ",
        payload_type::PATH => "PATH",
        payload_type::TRACE => "TRACE",
        payload_type::MULTIPART => "MULTIPART",
        payload_type::CONTROL => "CONTROL",
        payload_type::RAW_CUSTOM => "RAW_CUSTOM",
        _ => "UNKNOWN",
    }
}

/// A payload type's code, from its name or its number.
pub fn payload_type_code(text: &str) -> Option<u8> {
    let text = text.trim();
    if let Ok(code) = text.parse::<u8>() {
        return (code <= 0x0F).then_some(code);
    }
    (0..=0x0F).find(|&code| payload_type_name(code).eq_ignore_ascii_case(text))
}

impl Route {
    /// Its name, as the firmware calls it (`ROUTE_TYPE_*`).
    pub fn name(self) -> &'static str {
        match self {
            Self::TransportFlood => "TRANSPORT_FLOOD",
            Self::Flood => "FLOOD",
            Self::Direct => "DIRECT",
            Self::TransportDirect => "TRANSPORT_DIRECT",
        }
    }
}

/// A node type's name, as the firmware calls it (`ADV_TYPE_*`).
pub fn node_type_name(code: u8) -> &'static str {
    match code {
        node_type::CHAT => "chat",
        node_type::REPEATER => "repeater",
        node_type::ROOM => "room",
        node_type::SENSOR => "sensor",
        _ => "none",
    }
}

/// What the plain part of a payload says, whatever its type, as far as it can
/// be read without keys: who it is for and from, by the first byte of their
/// keys, where the firmware puts them in the clear.
#[derive(Debug, Clone, PartialEq)]
pub enum Clear {
    /// REQ, RESPONSE, TXT_MSG and PATH: the hashes of the recipient and the
    /// sender (`PAYLOAD_VER_1`: one byte each).
    Direct { dest: u8, src: u8 },
    /// ANON_REQ: the recipient's hash, and the sender's whole public key.
    Anonymous {
        dest: u8,
        sender: [u8; PUBLIC_KEY_SIZE],
    },
    /// ACK: the checksum of what it acknowledges.
    Ack { crc: u32 },
    /// GRP_TXT and GRP_DATA: the channel's hash.
    Group { channel: u8 },
    /// TRACE: its tag, flags, and the hashes of the route to follow; the
    /// signal of each hop so far travels in the packet's path.
    Trace {
        tag: u32,
        flags: u8,
        hashes: Vec<Vec<u8>>,
    },
    /// CONTROL: a node discovery request, sent to the nodes in range only
    /// (zero hop) by a companion or a repeater asking who is around.
    DiscoverRequest {
        /// The node types asked for, a bit for each (`1 << type`).
        types: u8,
        /// The answers are to carry only the first 8 bytes of each key.
        prefix_only: bool,
        /// The number the answers repeat, to be told apart from others'.
        tag: u32,
        /// Only nodes whose settings changed since this time are to answer,
        /// in seconds since the epoch; 0, or missing, is any.
        since: u32,
    },
    /// CONTROL: a node's answer to a discovery request, zero hop as well.
    DiscoverResponse {
        node_type: u8,
        /// The signal the request was heard with, in quarters of a dB.
        snr: i8,
        tag: u32,
        /// The node's whole public key, or its first 8 bytes.
        key: Vec<u8>,
    },
    /// CONTROL of a kind not understood: its first byte.
    Control { kind: u8 },
    /// Nothing in the clear, or not understood.
    Opaque,
}

/// The kinds of CONTROL payload, the upper four bits of its first byte
/// (`CTL_TYPE_*` in the firmware's examples/simple_repeater/MyMesh.cpp).
pub mod control {
    pub const DISCOVER_REQ: u8 = 0x80;
    pub const DISCOVER_RESP: u8 = 0x90;
}

/// The plain part of a payload of type `code`.
pub fn clear(code: u8, payload: &[u8]) -> Clear {
    match code {
        payload_type::REQ | payload_type::RESPONSE | payload_type::TXT_MSG | payload_type::PATH
            if payload.len() >= 2 =>
        {
            Clear::Direct {
                dest: payload[0],
                src: payload[1],
            }
        }
        payload_type::ANON_REQ if payload.len() > PUBLIC_KEY_SIZE => Clear::Anonymous {
            dest: payload[0],
            sender: payload[1..=PUBLIC_KEY_SIZE].try_into().unwrap(),
        },
        payload_type::ACK if payload.len() >= 4 => Clear::Ack {
            crc: u32::from_le_bytes(payload[..4].try_into().unwrap()),
        },
        payload_type::GRP_TXT | payload_type::GRP_DATA if !payload.is_empty() => Clear::Group {
            channel: payload[0],
        },
        payload_type::TRACE if payload.len() >= 9 => {
            let flags = payload[8];
            let size = 1usize << (flags & 0x03);
            Clear::Trace {
                tag: u32::from_le_bytes(payload[..4].try_into().unwrap()),
                flags,
                hashes: payload[9..].chunks(size).map(<[u8]>::to_vec).collect(),
            }
        }
        payload_type::CONTROL if !payload.is_empty() => discovery(payload),
        _ => Clear::Opaque,
    }
}

/// A CONTROL payload, as the firmware's `onControlDataRecv` reads it: at
/// least 6 bytes for either kind of discovery; a request's `since` is optional.
fn discovery(payload: &[u8]) -> Clear {
    let kind = payload[0] & 0xF0;
    let tag = |p: &[u8]| u32::from_le_bytes(p[2..6].try_into().unwrap());
    match kind {
        control::DISCOVER_REQ if payload.len() >= 6 => Clear::DiscoverRequest {
            types: payload[1],
            prefix_only: payload[0] & 1 != 0,
            tag: tag(payload),
            since: payload
                .get(6..10)
                .map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap())),
        },
        // The key is cut at 8 bytes, a prefix, or at 32, the whole key.
        control::DISCOVER_RESP if payload.len() >= 6 + 8 => Clear::DiscoverResponse {
            node_type: payload[0] & 0x0F,
            snr: payload[1] as i8,
            tag: tag(payload),
            key: payload[6..payload.len().min(6 + PUBLIC_KEY_SIZE)].to_vec(),
        },
        _ => Clear::Control { kind: payload[0] },
    }
}

/// Why bytes are not a packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invalid {
    TooLong(usize),
    Truncated,
    /// A path's hash size of 4, which the firmware keeps for the future.
    ReservedHashSize,
    PathTooLong(usize),
    NoPayload,
    PayloadTooLong(usize),
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong(len) => write!(f, "{len} bytes, more than a packet can be"),
            Self::Truncated => write!(f, "cut short before its path"),
            Self::ReservedHashSize => write!(f, "a path hash size the firmware reserves"),
            Self::PathTooLong(len) => write!(f, "a path of {len} bytes"),
            Self::NoPayload => write!(f, "no payload"),
            Self::PayloadTooLong(len) => write!(f, "a payload of {len} bytes"),
        }
    }
}

impl std::error::Error for Invalid {}

/// A packet, split into its parts (`Packet::readFrom`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet<'a> {
    pub header: u8,
    pub transport_codes: Option<[u16; 2]>,
    /// The path's length byte as it came: the hash size in its two high bits,
    /// the number of hashes in the rest.
    pub path_len: u8,
    pub path: &'a [u8],
    pub payload: &'a [u8],
}

impl<'a> Packet<'a> {
    /// Reads a packet as the firmware does, refusing what it refuses.
    pub fn parse(raw: &'a [u8]) -> Result<Self, Invalid> {
        if raw.len() > MAX_PACKET {
            return Err(Invalid::TooLong(raw.len()));
        }
        let header = *raw.first().ok_or(Invalid::Truncated)?;
        let mut i = 1;
        let transport_codes = if Route::from_bits(header).has_transport_codes() {
            let codes = raw.get(i..i + 4).ok_or(Invalid::Truncated)?;
            i += 4;
            Some([
                u16::from_le_bytes([codes[0], codes[1]]),
                u16::from_le_bytes([codes[2], codes[3]]),
            ])
        } else {
            None
        };
        let path_len = *raw.get(i).ok_or(Invalid::Truncated)?;
        i += 1;
        let hash_size = usize::from(path_len >> 6) + 1;
        if hash_size == 4 {
            return Err(Invalid::ReservedHashSize);
        }
        let path_bytes = usize::from(path_len & 63) * hash_size;
        if path_bytes > MAX_PATH {
            return Err(Invalid::PathTooLong(path_bytes));
        }
        let path = raw.get(i..i + path_bytes).ok_or(Invalid::Truncated)?;
        i += path_bytes;
        let payload = &raw[i.min(raw.len())..];
        if payload.is_empty() {
            return Err(Invalid::NoPayload);
        }
        if payload.len() > MAX_PAYLOAD {
            return Err(Invalid::PayloadTooLong(payload.len()));
        }
        Ok(Self {
            header,
            transport_codes,
            path_len,
            path,
            payload,
        })
    }

    pub fn route(&self) -> Route {
        Route::from_bits(self.header)
    }

    pub fn payload_type(&self) -> u8 {
        (self.header >> 2) & 0x0F
    }

    pub fn payload_version(&self) -> u8 {
        self.header >> 6
    }

    /// The bytes of each hash in the path: 1, 2 or 3.
    pub fn path_hash_size(&self) -> usize {
        usize::from(self.path_len >> 6) + 1
    }

    /// How many hashes the path has.
    pub fn hops(&self) -> usize {
        usize::from(self.path_len & 63)
    }

    /// The firmware's hash of the packet (`Packet::calculatePacketHash`): the
    /// first eight bytes of a SHA-256 of its type and payload, and for a trace,
    /// of its path length too. Neither the header's route nor the path go in,
    /// so every copy of a flood has the same.
    pub fn hash(&self) -> [u8; 8] {
        let mut sha = Sha256::new();
        sha.update([self.payload_type()]);
        if self.payload_type() == payload_type::TRACE {
            // `path_len` is a 16-bit number in the firmware's packet.
            sha.update(u16::from(self.path_len).to_le_bytes());
        }
        sha.update(self.payload);
        let digest = sha.finalize();
        let mut hash = [0; 8];
        hash.copy_from_slice(&digest[..8]);
        hash
    }

    /// The hash as the database keeps it: a signed 64-bit number.
    pub fn id(&self) -> i64 {
        i64::from_be_bytes(self.hash())
    }
}

/// What a node is, as its advert says.
pub mod node_type {
    pub const CHAT: u8 = 1;
    pub const REPEATER: u8 = 2;
    pub const ROOM: u8 = 3;
    pub const SENSOR: u8 = 4;
}

/// An advert whose signature holds.
#[derive(Debug, Clone, PartialEq)]
pub struct Advert {
    pub public_key: [u8; PUBLIC_KEY_SIZE],
    /// The node's own clock, often wrong.
    pub timestamp: u32,
    pub node_type: u8,
    /// Degrees, when the advert has a position.
    pub position: Option<(f64, f64)>,
    pub name: Option<String>,
}

/// Why an advert was not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BadAdvert {
    Truncated,
    BadKey,
    BadSignature,
}

impl fmt::Display for BadAdvert {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => write!(f, "an advert cut short"),
            Self::BadKey => write!(f, "an advert with a key that is not one"),
            Self::BadSignature => write!(f, "an advert whose signature does not hold"),
        }
    }
}

/// Reads an advert's payload and checks its signature (`Mesh::onRecvPacket`):
/// the key, the timestamp and at most the first 32 bytes of its data, which
/// is all the firmware reads of it.
pub fn advert(payload: &[u8]) -> Result<Advert, BadAdvert> {
    let header = PUBLIC_KEY_SIZE + 4 + SIGNATURE_SIZE;
    if payload.len() < header {
        return Err(BadAdvert::Truncated);
    }
    let public_key: [u8; PUBLIC_KEY_SIZE] = payload[..PUBLIC_KEY_SIZE].try_into().unwrap();
    let timestamp_bytes = &payload[PUBLIC_KEY_SIZE..PUBLIC_KEY_SIZE + 4];
    let signature: [u8; SIGNATURE_SIZE] = payload[PUBLIC_KEY_SIZE + 4..header].try_into().unwrap();
    let data = &payload[header..];
    let data = &data[..data.len().min(MAX_ADVERT_DATA)];

    let key = VerifyingKey::from_bytes(&public_key).map_err(|_| BadAdvert::BadKey)?;
    let mut message = Vec::with_capacity(PUBLIC_KEY_SIZE + 4 + data.len());
    message.extend_from_slice(&public_key);
    message.extend_from_slice(timestamp_bytes);
    message.extend_from_slice(data);
    key.verify_strict(&message, &Signature::from_bytes(&signature))
        .map_err(|_| BadAdvert::BadSignature)?;

    let timestamp = u32::from_le_bytes(timestamp_bytes.try_into().unwrap());
    let (node_type, position, name) = advert_data(data).ok_or(BadAdvert::Truncated)?;
    Ok(Advert {
        public_key,
        timestamp,
        node_type,
        position,
        name,
    })
}

/// What an advert's data says: the node's type, position and name.
type AdvertData = (u8, Option<(f64, f64)>, Option<String>);

/// An advert's data (`AdvertDataParser`): flags, then a position, two
/// features and a name, each only when its flag says so.
fn advert_data(data: &[u8]) -> Option<AdvertData> {
    const LATLON: u8 = 0x10;
    const FEAT1: u8 = 0x20;
    const FEAT2: u8 = 0x40;
    const NAME: u8 = 0x80;

    let flags = *data.first()?;
    let mut i = 1;
    let mut position = None;
    if flags & LATLON != 0 {
        let lat = i32::from_le_bytes(data.get(i..i + 4)?.try_into().ok()?);
        let lon = i32::from_le_bytes(data.get(i + 4..i + 8)?.try_into().ok()?);
        i += 8;
        // 0,0 is what a node with no position set sends.
        if (lat, lon) != (0, 0) {
            position = Some((f64::from(lat) / 1e6, f64::from(lon) / 1e6));
        }
    }
    if flags & FEAT1 != 0 {
        i += 2;
    }
    if flags & FEAT2 != 0 {
        i += 2;
    }
    if data.len() < i {
        return None;
    }
    let name = (flags & NAME != 0)
        .then(|| c_string(&data[i..]))
        .filter(|name| !name.is_empty());
    Some((flags & 0x0F, position, name))
}

/// Text as the firmware reads it: up to the first zero byte, and here, with
/// what is not UTF-8 replaced. A character cut in half at the end is dropped:
/// firmware before 1.17 cut long advert names by bytes, and newer firmware
/// sends the same name without the half character.
fn c_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let text = &bytes[..end];
    String::from_utf8_lossy(&text[..text.len() - cut_tail(text)]).into_owned()
}

/// How many bytes at the end are the start of a character with the rest
/// missing.
fn cut_tail(text: &[u8]) -> usize {
    for back in 1..=text.len().min(3) {
        let byte = text[text.len() - back];
        if byte & 0xC0 != 0x80 {
            let needed = match byte {
                0xC0..=0xDF => 2,
                0xE0..=0xEF => 3,
                0xF0..=0xF7 => 4,
                _ => return 0,
            };
            return if needed > back { back } else { 0 };
        }
    }
    0
}

/// A group channel's secret, as the firmware keeps it.
#[derive(Clone, PartialEq, Eq)]
pub struct ChannelSecret {
    /// 16 or 32 bytes, padded with zeros to 32 for the MAC.
    secret: [u8; PUBLIC_KEY_SIZE],
    len: usize,
}

impl fmt::Debug for ChannelSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ChannelSecret({} bytes, hash {:02x})",
            self.len,
            self.hash()
        )
    }
}

impl ChannelSecret {
    /// A secret of 16 or 32 bytes, the only lengths the firmware takes
    /// (`BaseChatMesh::addChannel`).
    pub fn new(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 16 && bytes.len() != 32 {
            return None;
        }
        let mut secret = [0; PUBLIC_KEY_SIZE];
        secret[..bytes.len()].copy_from_slice(bytes);
        Some(Self {
            secret,
            len: bytes.len(),
        })
    }

    /// A hashtag channel's: the first 16 bytes of a SHA-256 of its name.
    pub fn hashtag(name: &str) -> Self {
        let digest = Sha256::digest(name.as_bytes());
        Self::new(&digest[..16]).expect("16 bytes")
    }

    /// Public's, which every node knows.
    pub fn public() -> Self {
        Self::new(&PUBLIC_CHANNEL_KEY).expect("16 bytes")
    }

    /// The secret itself.
    pub fn bytes(&self) -> &[u8] {
        &self.secret[..self.len]
    }

    /// The byte a packet names its channel by: the first of a SHA-256 of the
    /// secret.
    pub fn hash(&self) -> u8 {
        Sha256::digest(self.bytes())[0]
    }

    /// Checks the MAC and decrypts (`Utils::MACThenDecrypt`): a two-byte
    /// HMAC-SHA256 under the whole secret, then AES-128 in ECB under its first
    /// 16 bytes. `None` when the MAC does not hold.
    pub fn open(&self, mac_and_data: &[u8]) -> Option<Vec<u8>> {
        if mac_and_data.len() <= MAC_SIZE {
            return None;
        }
        let (mac, data) = mac_and_data.split_at(MAC_SIZE);
        if !data.len().is_multiple_of(BLOCK) {
            return None;
        }
        let mut hmac =
            <Hmac<Sha256> as KeyInit>::new_from_slice(&self.secret).expect("any key length");
        hmac.update(data);
        if hmac.finalize().into_bytes()[..MAC_SIZE] != *mac {
            return None;
        }
        let cipher = Aes128::new_from_slice(&self.secret[..16]).expect("16 bytes");
        let mut plain = data.to_vec();
        for block in plain.as_chunks_mut::<BLOCK>().0 {
            cipher.decrypt_block(block.into());
        }
        Some(plain)
    }
}

/// Public's key.
pub const PUBLIC_CHANNEL_KEY: [u8; 16] = [
    0x8b, 0x33, 0x87, 0xe9, 0xc5, 0xcd, 0xea, 0x6a, 0xc9, 0xe5, 0xed, 0xba, 0xa1, 0x15, 0xcd, 0x72,
];

/// A message of a group channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupText {
    /// The sender's clock.
    pub timestamp: u32,
    /// What the text says before its first `": "`, as the apps write it. Only
    /// what it says: anybody with the key can write any name.
    pub sender: Option<String>,
    pub text: String,
}

/// The channel byte of a group message's payload.
pub fn group_channel_hash(payload: &[u8]) -> Option<u8> {
    payload.first().copied()
}

/// Reads a group text's payload with a channel's secret, as the firmware does
/// (`Mesh::onRecvPacket`, `BaseChatMesh::onGroupDataRecv`): the MAC has to
/// hold, and only plain text is taken.
pub fn group_text(payload: &[u8], secret: &ChannelSecret) -> Option<GroupText> {
    let (&channel, mac_and_data) = payload.split_first()?;
    if channel != secret.hash() || mac_and_data.len() <= MAC_SIZE {
        return None;
    }
    let plain = secret.open(mac_and_data)?;
    if plain.len() < 5 || plain[4] >> 2 != 0 {
        return None;
    }
    let timestamp = u32::from_le_bytes(plain[..4].try_into().unwrap());
    let whole = c_string(&plain[5..]);
    let (sender, text) = match whole.split_once(": ") {
        Some((sender, text)) if !sender.is_empty() => (Some(sender.to_string()), text.to_string()),
        _ => (None, whole),
    };
    Some(GroupText {
        timestamp,
        sender,
        text,
    })
}

/// Bytes from hexadecimal, in either case.
pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Bytes as lowercase hexadecimal.
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        from_hex(text).unwrap()
    }

    // Heard on Mesh Galicia's broker on 2026-12-01: a flood with a 2-byte
    // path of one hop, and the hash its observer computed.
    const FLOOD: &str = "0241C14F3CADC63938AA2BF74CD3976B6DE3BC9D";

    #[test]
    fn a_character_cut_at_the_end_is_dropped() {
        // An advert name of firmware 1.16, cut at 23 bytes in the middle of
        // "\u{1F4E1}" (F0 9F 93 A1).
        assert_eq!(
            c_string(b"CO_SANTIAGO_LUX_OBSR\xF0\x9F\x93"),
            "CO_SANTIAGO_LUX_OBSR"
        );
        assert_eq!(c_string(b"ab\xF0\x9F\x93\xA1\0junk"), "ab\u{1F4E1}");
        // Bad bytes elsewhere are still shown as such.
        assert_eq!(c_string(b"a\xFFb\xF0\x9F"), "a\u{FFFD}b");
        assert_eq!(c_string(b"a\x93\x93"), "a\u{FFFD}\u{FFFD}");
        assert_eq!(c_string(b"\xC3\xA9"), "\u{e9}");
    }

    #[test]
    fn a_packet_is_split_as_the_firmware_splits_it() {
        let raw = hex(FLOOD);
        let packet = Packet::parse(&raw).unwrap();
        assert_eq!(packet.route(), Route::Direct);
        assert_eq!(packet.payload_type(), payload_type::REQ);
        assert_eq!(packet.path_hash_size(), 2);
        assert_eq!(packet.hops(), 1);
        assert_eq!(packet.path, &hex("C14F")[..]);
        assert_eq!(packet.payload, &raw[4..]);
    }

    #[test]
    fn the_same_packet_by_another_path_has_the_same_hash() {
        let one_hop = hex("0241C14F3CADC63938AA2BF74CD3976B6DE3BC9D");
        let direct = hex("02403CADC63938AA2BF74CD3976B6DE3BC9D");
        let a = Packet::parse(&one_hop).unwrap();
        let b = Packet::parse(&direct).unwrap();
        assert_eq!(b.hops(), 0);
        assert_eq!(a.hash(), b.hash());
    }

    #[test]
    fn what_the_firmware_refuses_is_refused() {
        // Hash size 4, reserved.
        assert_eq!(
            Packet::parse(&hex("01C0AA")),
            Err(Invalid::ReservedHashSize)
        );
        // A path longer than its packet.
        assert_eq!(Packet::parse(&hex("0103AABB")), Err(Invalid::Truncated));
        // Nothing after the path.
        assert_eq!(Packet::parse(&hex("0101AA")), Err(Invalid::NoPayload));
        // 63 hops of 2 bytes, beyond the 64 a path can have.
        assert_eq!(Packet::parse(&hex("017F")), Err(Invalid::PathTooLong(126)));
        assert_eq!(Packet::parse(&[]), Err(Invalid::Truncated));
        assert!(Packet::parse(&[0x01; 300]).is_err());
        // Transport codes take four bytes before the path.
        let raw = hex("001234000000AA");
        let transport = Packet::parse(&raw).unwrap();
        assert_eq!(transport.transport_codes, Some([0x3412, 0x0000]));
        assert_eq!(transport.payload, &[0xAA]);
    }

    #[test]
    fn a_trace_hashes_its_path_length_too() {
        let a = hex("2602AABB00112233");
        let b = hex("2603AABBCC00112233");
        let (a, b) = (Packet::parse(&a).unwrap(), Packet::parse(&b).unwrap());
        assert_eq!(a.payload_type(), payload_type::TRACE);
        assert_ne!(a.hash(), b.hash());
    }

    #[test]
    fn hashtag_channels_are_keyed_by_their_name() {
        let ping = ChannelSecret::hashtag("#ping");
        let digest = Sha256::digest(b"#ping");
        assert_eq!(ping.bytes(), &digest[..16]);
        assert_eq!(
            ChannelSecret::public().hash(),
            Sha256::digest(PUBLIC_CHANNEL_KEY)[0]
        );
        assert!(ChannelSecret::new(&[0; 20]).is_none());
        assert!(ChannelSecret::new(&[0; 32]).is_some());
    }

    #[test]
    fn types_are_named_as_the_firmware_names_them() {
        assert_eq!(payload_type_name(payload_type::GRP_TXT), "GRP_TXT");
        assert_eq!(payload_type_code("grp_txt"), Some(payload_type::GRP_TXT));
        assert_eq!(payload_type_code("4"), Some(payload_type::ADVERT));
        assert_eq!(payload_type_code("16"), None);
        assert_eq!(payload_type_code("nothing"), None);
        assert_eq!(Route::from_bits(1).name(), "FLOOD");
        assert_eq!(node_type_name(node_type::REPEATER), "repeater");
    }

    #[test]
    fn what_travels_in_the_clear_is_read() {
        assert_eq!(
            clear(payload_type::TXT_MSG, &[0xab, 0xcd, 1, 2, 3]),
            Clear::Direct {
                dest: 0xab,
                src: 0xcd
            }
        );
        assert_eq!(
            clear(payload_type::ACK, &[1, 0, 0, 0]),
            Clear::Ack { crc: 1 }
        );
        assert_eq!(
            clear(payload_type::GRP_TXT, &[0x11, 0, 0]),
            Clear::Group { channel: 0x11 }
        );
        let trace = [1, 0, 0, 0, 2, 0, 0, 0, 1, 0xaa, 0xbb, 0xcc, 0xdd];
        assert_eq!(
            clear(payload_type::TRACE, &trace),
            Clear::Trace {
                tag: 1,
                flags: 1,
                hashes: vec![vec![0xaa, 0xbb], vec![0xcc, 0xdd]]
            }
        );
        assert_eq!(clear(payload_type::REQ, &[0xab]), Clear::Opaque);
    }

    #[test]
    fn a_discovery_heard_on_mesh_gal_is_read() {
        // An app asking for repeaters, as observed on 2026-12-01, and the
        // answer of the repeater Pastoriza two seconds later.
        let request = from_hex("2E008004354B3688").unwrap();
        let request = Packet::parse(&request).unwrap();
        assert_eq!(request.payload_type(), payload_type::CONTROL);
        assert_eq!(request.route(), Route::Direct);
        assert_eq!(
            clear(request.payload_type(), request.payload),
            Clear::DiscoverRequest {
                types: 1 << node_type::REPEATER,
                prefix_only: false,
                tag: 0x8836_4b35,
                since: 0
            }
        );
        let response = from_hex(concat!(
            "2E00922E354B3688",
            "C14FE2C5C76E6F880E7E007FDC260B9A1091A8D777A17AAC98D9A2E66EAFCC8E"
        ))
        .unwrap();
        let response = Packet::parse(&response).unwrap();
        let Clear::DiscoverResponse {
            node_type,
            snr,
            tag,
            key,
        } = clear(response.payload_type(), response.payload)
        else {
            panic!("not an answer")
        };
        assert_eq!(node_type, node_type::REPEATER);
        assert_eq!(f64::from(snr) / 4.0, 11.5);
        assert_eq!(tag, 0x8836_4b35);
        assert_eq!(to_hex(&key)[..8], *"c14fe2c5");
    }

    #[test]
    fn a_discovery_is_read_as_the_firmware_writes_it() {
        // sendNodeDiscoverReq: repeaters asked for, a tag, since 0.
        let request = [0x80, 1 << node_type::REPEATER, 4, 3, 2, 1, 0, 0, 0, 0];
        assert_eq!(
            clear(payload_type::CONTROL, &request),
            Clear::DiscoverRequest {
                types: 1 << node_type::REPEATER,
                prefix_only: false,
                tag: 0x0102_0304,
                since: 0
            }
        );
        // From an app, without its since and with prefix_only.
        assert_eq!(
            clear(payload_type::CONTROL, &[0x81, 0x1e, 1, 0, 0, 0]),
            Clear::DiscoverRequest {
                types: 0x1e,
                prefix_only: true,
                tag: 1,
                since: 0
            }
        );
        // A repeater's answer: heard at -6.25 dB, its whole key.
        let mut response = vec![0x90 | node_type::REPEATER, (-25i8) as u8, 4, 3, 2, 1];
        response.extend([0xaa; PUBLIC_KEY_SIZE]);
        assert_eq!(
            clear(payload_type::CONTROL, &response),
            Clear::DiscoverResponse {
                node_type: node_type::REPEATER,
                snr: -25,
                tag: 0x0102_0304,
                key: vec![0xaa; PUBLIC_KEY_SIZE]
            }
        );
        // Asked for a prefix only.
        response.truncate(6 + 8);
        let Clear::DiscoverResponse { key, .. } = clear(payload_type::CONTROL, &response) else {
            panic!("not an answer")
        };
        assert_eq!(key, vec![0xaa; 8]);
        // Too short, or of a kind not known.
        assert_eq!(
            clear(payload_type::CONTROL, &[0x80, 4]),
            Clear::Control { kind: 0x80 }
        );
        assert_eq!(
            clear(payload_type::CONTROL, &[0xa0, 1, 2]),
            Clear::Control { kind: 0xa0 }
        );
    }

    #[test]
    fn hex_both_ways() {
        assert_eq!(from_hex("0aFf"), Some(vec![0x0a, 0xff]));
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
        assert_eq!(to_hex(&[0x0a, 0xff]), "0aff");
    }
}
