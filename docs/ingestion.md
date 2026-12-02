# Ingestion

The ingester (`run` or `ingest`) subscribes to the configured MQTT topics, reads
what MeshCore observers publish there, and stores it. This page is the contract:
what an observer has to send for Meshview Core to take it, and what becomes of
it.

The contract is tied to the stock MeshCore firmware, not to any program that
publishes. Observers run different software, and each wraps a packet in its own
fields; Meshview Core takes as little of that as it can: which observer it is,
from the topic, and the packet exactly as it was on the air. Everything else
about the packet is read from those bytes, the way the firmware reads them.
There are no exceptions for any one publisher.

## The connection

| | |
|---|---|
| Protocol | `[mqtt] protocol`: with `auto`, the default, MQTT 5 is tried first and MQTT 3.1.1 after, and whichever the broker takes first is kept for good. Some brokers refuse MQTT 5 outright; `5` or `3.1.1` speak only that one. |
| Transport | `tcp`, or `websocket` for a broker reached through a web server, as many MeshCore ones are; either over TLS (`[mqtt] tls`). |
| Addresses | When the broker's name has several addresses, the connection goes to whichever answers first, IPv6 or IPv4, so that a broken route to one does not keep the ingester out. |
| Client id | `meshview-core-<random>`, new on every start, so two ingesters never throw each other off |
| Session | clean: every connection subscribes again |
| QoS | 0, at most once |
| Keep-alive | 60 seconds |
| Largest message | 64 KiB, far beyond any real one. Under MQTT 5 the broker is told, and drops a larger message instead of sending it. |
| Reconnecting | 1 second after losing the broker, twice as long after each failure in a row, up to a minute; back to 1 second once a connection has lasted a minute. For ever. |

Two tasks share the work. One does nothing but keep the connection and take
messages off it; the other reads and stores them, one at a time, from a queue
of up to 10,000. Kept apart, a slow write never stops the connection from
answering the broker's keep-alives. If the queue fills, because the database
cannot keep up, new messages are dropped and how many is logged.

Every 10,000 messages the ingester logs how many it has processed and at what
rate.

## Topics

```text
<prefix>/<region>/<observer public key>/<leaf>
meshcore/GAL/5851088257110EB7BA81912AD1752030FBA8A6AC5FFDA63893BD96398E91E1BD/packets
```

The topic is read from its end: the last part is the leaf, the one before it
the observer's public key, 64 hexadecimal characters, and the one before that
the region, up to 32 characters. Whatever comes first is the operator's
business, and is what `[mqtt] topics` subscribes to.

| Leaf | Taken |
|---|---|
| `packets` | A packet the observer heard. |
| `status` | What the observer says of itself. |
| `raw` | No: it repeats what `packets` has. |
| anything else | No. |

The observer is the key in the topic. It gets a node of its own the first time
it is heard from, with no name or position until its own advert is heard; what
it says of itself in its status is kept apart, as an observer's.

A message has to be a JSON object, no larger than 8 KiB, on a topic no longer
than 256 bytes. Anything else is skipped.

## Packets

```json
{
  "raw": "1100F3C14F...",
  "SNR": "11.25",
  "RSSI": "-97",
  "score": "1000"
}
```

| Field | | |
|---|---|---|
| `raw` | required | The packet as it was on the air, in hexadecimal: the bytes of the firmware's `Packet::writeTo` (`src/Packet.cpp`). |
| `SNR` | optional | In dB, from -40 to 40. |
| `RSSI` | optional | In dBm, from -200 to 0. |
| `score` | optional | The firmware's packet score times 1000, from 0 to 1000. |
| `direction` | optional | `tx` marks a packet the observer sent rather than heard, which is skipped. |

The signal is what the firmware's receive log has (`src/Dispatcher.cpp`). Each
field may come as a number or as text; one that is not a number, or is out of
range, is stored as unknown, and the packet is stored all the same. Any other
field, such as `hash`, `route`, `len` or the observer's own timestamp, is not
read: it is all in `raw`, and when the observer says it again it may say it
wrong.

### Read from the bytes

A packet is read as the firmware reads it, and refused where the firmware
refuses it: longer than 255 bytes, a path hash size of 4 bytes (reserved), a
path longer than 64 bytes, no payload, or a payload longer than 184 bytes.

| What | From |
|---|---|
| Route | The header's two low bits: transport flood, flood, direct, transport direct. |
| Payload type and version | The header's next four bits and its two high bits. |
| Transport codes | The four bytes after the header, on the two transport routes. |
| Path | The path length byte: its two high bits are the size of each hop's hash, minus one, and the rest the number of hops. On a flood, the hops it went through; on a direct packet, those still to go; on a trace, the signal of each hop so far. |
| Identity | The firmware's packet hash (`Packet::calculatePacketHash`, `src/Packet.cpp`): the first 8 bytes of a SHA-256 of the payload type, the path length on a trace, and the payload. The same packet heard by several observers, or by one along several paths, has the same hash. As a signed 64-bit number, it is the packet's id; shown, its hexadecimal. |

Times are Meshview Core's own, in microseconds since the epoch, taken as each
message arrives: an observer's clock may be off, or not set at all.

### Copies

A packet is stored once, the first time any observer hears it. Each time an
observer hears it, it is a sighting: the observer, the time, the path it came
along and the signal.

Some observers publish the same message twice, a fraction of a second apart.
The same bytes from the same observer with the same signal within 5 seconds are
taken as one message published twice, and the second is skipped. A packet
heard again over the air is a second transmission, which cannot come sooner than
the first takes on the air, and comes with a signal of its own: that is a
sighting.

What a packet says is taken from its first copy only: later copies say the
same, and an advert's later copies would look like the same advert played
again.

## What a packet says

| Type | Taken |
|---|---|
| `ADVERT` | The node's name, type and position, when its signature holds and it is newer than the last one taken. |
| `GRP_TXT` | The message, when a channel read can open it. |
| Every flood | Its path's links, and the hops that relayed it. |
| Every packet | Counted in its hour, for the stats. |

Nothing else is read beyond what travels in the clear, which the pages and the
API show as they are asked: who a direct packet is for and from, by the first
byte of their keys, a trace's route, an acknowledgement's checksum, a node
discovery's request or answer.

### Who sent it

Most MeshCore packets do not say who sent them, or say it by a single byte, the
first of the sender's key, which many nodes share in any mesh of some size. This
is what each type carries, as the firmware builds it (`src/Packet.h`,
`src/Mesh.cpp`):

| Type | What it is | Who sent it |
|---|---|---|
| `ADVERT` | A node announcing itself | Its whole key, **proven** by its signature over the key, the timestamp and the data. |
| `ANON_REQ` | A request from a node the destination may not know yet, such as a login to a repeater or a room server | The sender's whole key and the first byte of the destination's. Not proven: only the destination can check the MAC, so the key is what the packet says. |
| `CONTROL` | Node discovery | A request: nobody, only a tag and the node types asked for. An answer: the whole key of the node answering, or its first 8 bytes when only those were asked for; unsigned. |
| `REQ`, `RESPONSE`, `TXT_MSG`, `PATH` | A request and its answer, a direct message, a path returned | The first byte of the destination's key and of the sender's; the rest is encrypted. |
| `GRP_TXT`, `GRP_DATA` | A channel's message or data | Nobody: the first byte of the channel's key. A message read starts with a name, which is only what its text says: anybody with the key can write any. |
| `ACK`, `MULTIPART` | An acknowledgement, or several | Nobody: a checksum of the message acknowledged, which matches it to its message without naming anybody. |
| `TRACE` | A route traced, with the signal of each hop | Not who sent it: the hops of the route, by a few bytes of their keys. |
| `RAW_CUSTOM` | An application's own bytes | Nobody that can be told. |

Whatever the type, the observer that heard a packet is known by its whole key,
from the topic it publishes on, and each hop of a flood's path is a prefix of
the key of the repeater that relayed it.

So only an advert is put down to a node: it is what the node's page lists as
sent by it, and what the map draws travelling from its sender. Any other packet
is shown, with what it says in the clear, as sent by nobody in particular. A
key that comes without a signature, as in an `ANON_REQ` or a discovery's
answer, is shown as the packet gives it, and never made a node, as anybody can
write somebody else's.

### Adverts

An advert is the only packet that proves who sent it. Its Ed25519 signature,
over the node's key, its timestamp and its data, has to hold, as the firmware
checks it. One that does not is stored as a packet and nothing more.

Then, as the firmware does (`src/helpers/BaseChatMesh.cpp`), its timestamp has
to be later than that of the last advert taken from the node: otherwise it is
taken as one played again, and the node keeps what it had. The timestamp is the
node's clock, often wrong, so it is kept for this rule only and never shown as
a date.

From an advert taken: the node's type (companion, repeater, room server or
sensor), its name, trimmed, without control characters and up to 100
characters, and its position, unless it has none or says 0,0, which is what a
node without one sends. Every advert whose signature holds, taken or not, is
recorded as sent by its node.

A node is never made from anything else: not from a path, whose hops are a few
bytes of a key, and not from a packet that names a key without a signature,
such as an answer to a node discovery.

### Channel messages

A group message names its channel by one byte, the first of a SHA-256 of the
channel's key, and is opened with each channel that has that byte until one
opens it: its MAC has to hold, as the firmware checks it. Only plain text is
taken. The text before its first `": "` is the name it was sent under, which is
only what the text says, since anybody with the key can write any name; the
sender's clock is kept as it came.

The channels read are Public, always; those in the configuration (see
[`[[channel]]`](configuration.md#channel) and
[`[ingest] hashtags`](configuration.md#ingest)); and, with `[ingest]
discover_hashtags`, the hashtag channels found by name. A hashtag channel's key
is made from its name, so anybody who knows the name can read it. The names
tried are a built-in list, those in `[ingest] hashtag_wordlist`, and the
hashtags people mention in the messages already read, up to 10,000 learnt; a
name has up to 32 characters, without spaces. The keys are worked out once and
kept by their channel byte, so a message is only tried against the names that
could read it. A channel found is read from then on as any other, and stays
found after a restart. A channel with a key of its own cannot be found this way,
as it should be.

A message is never read again later: a channel added or found reads what comes
after.

A channel's `hidden` column in the database keeps its messages out of every
page and answer, which then show it as a channel not read.

## Status

```json
{
  "status": "online",
  "origin": "Observer Pastoriza",
  "model": "Heltec V3",
  "firmware_version": "v1.16.0",
  "client_version": "meshcoretomqtt/1.0.8.0",
  "radio": "869.618,62.5,8,8",
  "repeat": "on",
  "lat": 42.4,
  "lon": -8.8,
  "stats": {"uptime_secs": 3075547, "battery_mv": 4174, "noise_floor": -108}
}
```

All of it is optional, and all of it is the observer's word.

| Field | |
|---|---|
| `status` | `offline` marks the observer offline, until its next status. |
| `origin` | Its name. |
| `model`, `firmware_version`, `client_version` | As they come. |
| `radio` | Frequency in MHz, bandwidth in kHz, spreading factor and coding rate, separated by commas; taken when all four are possible. |
| `repeat` | `on` or `off`: whether it repeats as well. |
| `lat`, `lon` | Its position, unless it is impossible or 0,0. |
| `stats` | Its figures: see below. |

Text is cleaned as names are. An observer's region is the one in the topic of
its latest message.

`stats` are kept every `[ingest] observer_stats_minutes`, 5 by default, as
observers send them every few seconds: `uptime_secs`, `battery_mv`,
`noise_floor`, `tx_air_secs`, `rx_air_secs`, `recv_errors`, `errors` and
`queue_len`, and up to 32 other numbers as they come. A restart, seen as the
uptime going down, is kept whenever it comes.

## How far it is trusted

| | |
|---|---|
| Proven | An advert's author, name, type and position, by its signature; a channel message's text, by its MAC. |
| Seen | That a packet was heard, and along which path: unsigned, but the more observers hear it, the more it holds. A hop is a node only when its prefix, of two or three bytes, is no other known node's: a byte is shared by many nodes in any mesh of some size. |
| Said | Everything an observer says: the signal and its status. Checked to be possible, and shown as its word. |

Every text that comes from the mesh or an observer is escaped wherever it is
shown.

## Counted as it comes

Some figures are counted as packets are heard, by the hour, so that the pages
read hours rather than every packet, however big the mesh:

| Table | Counts |
|---|---|
| `packet_hour` | Packets first heard and sightings, by type and route. |
| `path_hour` | Floods heard, by their path's hash size and hops. |
| `link_hour` | Every two hops one after the other in a flood's path, an advert's signer before its first hop and the observer after its last: packets each way, each once however many observers heard it, and the signal of the last link. Not two hops of one byte each, which name nobody. |
| `node_hour` | The floods each hop of two or three bytes relayed, each once, and of each node's adverts, how many and how many observers heard each. |

A hop is stored as its bytes, and taken as a node when a page is asked for, so
it counts for its node as soon as the node is known.

## Daily jobs

The writer runs two daily jobs, the cleanup and the snapshot, at the times the
configuration sets: see [`[cleanup]`](configuration.md#cleanup) and
[`[snapshot]`](configuration.md#snapshot).
