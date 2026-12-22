# API

The API documents itself: every endpoint, its parameters and its answers are
in the reference Meshview Core serves, generated from the code that answers, so
it cannot disagree with it. This page is a map of it, and of what holds for all
of it.

| Address | |
|---|---|
| `/api/docs` | The reference, as a page to read and try calls from. |
| `/api/openapi.json` | The OpenAPI document behind it, for clients and code generators. |

Both are in the visitor's language, as the pages are: the one chosen in the
preferences, else the first the browser asks for that there is a translation
of the reference for (`es`), else English. `/api/openapi.json?lang=en` (or
`es`) asks for one; a language there is no translation for gets English.

The reference opens asking whoever uses the data to credit the site as its
source, by its `title` and `domain`, and, when `contact_name`,
`contact_email` or `contact_url` are set, tells who runs it: in `info.contact`
of the document too, for a program to read. See the
[configuration](configuration.md#site).

Only a process that serves the web has the API: `run` and `serve`. An `ingest`
answers the probes alone (see [Deployment](deployment.md#probes)).

## Conventions

- Everything is read only, and answered as JSON, errors too:
  `{"error": "..."}`, with 400 for a parameter that is not valid, 404 for
  something that is not there, 500 for a failure on the server's side, and 503
  while the database is not ready yet.
- No token or key is needed: whoever reaches the server can ask. A reverse
  proxy in front of it may ask for more.
- Times ending in `_us` are microseconds since the Unix epoch, as this server
  received or recorded them, never an observer's or a node's clock. A node's
  own clock, where it is given, is `_ts`, in seconds, and is often wrong.
- A node is its public key, 64 hexadecimal characters; a packet, its hash, 16.
  Either is taken in any case, and answered in lower case for keys and in upper
  case for packet ids.
- A hop of a path is a prefix of a key, one to three bytes. It names a node
  only when the prefix is of two or three bytes and no other known node has
  it: a byte is shared by too many nodes in any mesh of some size. Where an
  answer names a node from a hop, it is on those terms, and says so.
- An empty filter (`?type=`) is no filter.
- Answers over 1 KiB are compressed when the client accepts it.
- The stats, the mesh's links and the top nodes are worked out at most once a
  minute: the same question within the minute gets the same answer.

## Versions

The API is served under a version, `/api/v1/...`. A version's addresses and the
shape of its answers do not change once published; anything that would break a
client goes into the next version instead, served beside it. Adding a field to
an answer, or a new endpoint, is not a break, and clients should ignore fields
they do not know.

`/health` and `/version` stay outside any version, as do the probes `/livez` and
`/readyz`.

## What there is

Under `/api/v1`, by the groups the reference shows them in:

| Group | Endpoints |
|---|---|
| Meta | `/config`, the site's configuration, as the pages read it; `/lang`, the pages' translations; and, outside the version, `/version` and `/health`. |
| Nodes | `/nodes`, the list, filtered, sorted and paged, and `/nodes/facets`, what it can be filtered by; `/nodes/{key}`, one node; its `stats` (an observer's battery, noise, airtime and errors), `packet_counts`, `checks` (what its owner could fix), `coverage` (predicted, from its position), `neighbours` and `reach` (who hears it, and whom it hears, from the paths); and `/links`, every link of the mesh. |
| Packets | `/packets`, the latest, by type, observer or sender, paged; `/packets/{id}`, one, with every sighting and its path; `/packets/count`; `/traces/{id}`, a trace whole, every hop of it heard, from any of its packets. |
| Messages | `/messages`, the group channels' messages, by channel and searched in their text and senders' names; `/messages/channels`. |
| Stats | `/stats/summary`, `/stats/packets`, `/stats/messages`, `/stats/observers`, `/stats/paths`, `/stats/top`, and `/snapshots/daily`, the figures recorded each day, which outlive the data they come from. |

What a packet says, as far as it can be read, is its `decoded`: an advert
whole, with whether its signature holds; a channel message when its channel is
read; and, of the rest, what travels in the clear (who a direct packet is for
and from, by the first byte of their keys, a trace's route and signal, an
acknowledgement's checksum, a node discovery's request or answer). See
[Ingestion](ingestion.md#what-a-packet-says) for how far each is trusted.

## Examples

```sh
curl 'http://localhost:8082/api/v1/packets?type=ADVERT&limit=5'
curl 'http://localhost:8082/api/v1/nodes/c14fe2c5c76e6f880e7e007fdc260b9a1091a8d777a17aac98d9a2e66eafcc8e'
curl 'http://localhost:8082/api/v1/stats/top?type=repeater'
curl 'http://localhost:8082/version'
```

`/version` says which Meshview answers, with `flavor` set to `core`, and which
mesh network it reads, with `network` set to `meshcore`: Meshview answers
`rust` and `meshtastic`. A client that only needs to know the network, such as
a map of every instance, reads `network`.
