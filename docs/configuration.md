# Configuration

Meshview Core is configured with a TOML file, environment variables, or both.
Every key has a default, so no file at all is a valid configuration as long as
the environment supplies what the role needs (an ingester needs a broker).

## Where it is read from

| How | File | If the file is missing |
|---|---|---|
| `--config <file>` | that file | error |
| `MESHVIEW_CORE_CONFIG=<file>` | that file | error |
| neither | `./config.toml`, or else `/etc/meshview-core/config.toml` | defaults and environment only |

Without a file named, the working directory comes first and the system's place
second: the first of the two that exists is read, and the log says which.

The file is only ever read, never written, so it can live somewhere Meshview
Core cannot write to: on a read-only mount, owned by root, while the database
directory is the one place the process writes.

## The format

TOML: strings in quotes, booleans as `true`/`false`, numbers bare, lists in
brackets. [sample.config.toml](../sample.config.toml) has every key. The
sections and keys are Meshview's wherever they mean the same thing.

Anything Meshview Core does not know is an error, whether it is a section or a
key, and so is a value of the wrong type:

```text
Error: in config.toml or the environment

Caused by:
    unknown field `pasword`, expected one of `server`, `port`, `transport`, ...
    in `mqtt`
```

## Environment variables

Any key can be set from the environment, and the environment wins over the
file. The name is built from the section and the key:

```text
MESHVIEW_CORE_<SECTION>__<KEY>
```

- `MESHVIEW_CORE_` is the prefix, with one underscore at its end.
- Between the section and the key go **two** underscores. Sections and keys have
  underscores of their own (`connection_string`), and two is what tells where
  one ends and the other begins.
- Case does not matter: everything is lowercased.
- A variable with the prefix but no double underscore, such as
  `MESHVIEW_CORE_CONFIG`, is not a configuration key and is left alone.
  Meshview's own variables, `MESHVIEW_…`, are left alone too, so both can run
  side by side.
- One with a section or key that does not exist is an error, as it would be in
  the file.
- The channels, a list of tables, can only be set in the file.
- At start, the names of the variables that set keys are logged, without their
  values, and the database is logged with where its connection string came
  from: the file, a variable, or the default.

```sh
MESHVIEW_CORE_DATABASE__CONNECTION_STRING=sqlite:////data/meshview-core.db
MESHVIEW_CORE_MQTT__SERVER=mqtt.example.org
MESHVIEW_CORE_MQTT__TRANSPORT=websocket
MESHVIEW_CORE_MQTT__TLS=true
MESHVIEW_CORE_MQTT__TOPICS='["meshcore/#"]'
```

A value from the environment is read as the type of the key it sets, so that a
password made of digits is still a string:

| Key type | Accepted |
|---|---|
| string | anything, as it is |
| boolean | `true`, `false`, `yes`, `no`, `on`, `off`, `1`, `0`, in any case |
| whole number | a TOML integer: `8883`, `0x22b3` |
| number | a TOML number: `43`, `-8.5` |
| list | a TOML list: `["a", "b"]` |

## Database connection strings

| Value | Database |
|---|---|
| `sqlite:///meshview-core.db` | `meshview-core.db`, relative to the working directory |
| `sqlite:////var/lib/meshview-core/meshview-core.db` | `/var/lib/meshview-core/meshview-core.db` |
| `postgresql://core:secret@db.example:5432/core` | the `core` database on that PostgreSQL server |

Three slashes and then the path: a relative path leaves three, an absolute one,
starting with its own slash, makes four. A query string (`?mode=ro`) is ignored.
`sqlite://core.db`, with two, is refused rather than guessed at.

PostgreSQL takes `postgresql://` or `postgres://`. The server, the role and the
database are yours to create: Meshview Core creates its tables in the database
it is given, in the schema the role works in (`public` unless its search path
says otherwise), and adds the `pg_trgm` extension, which the owner of a
database can do since PostgreSQL 13. The query string goes to the driver as it
is, so `sslmode=require` and the like work; `ssl=` is taken as `sslmode=`. The
password never reaches the log.

PostgreSQL is in every published build. One compiled with
`--no-default-features` leaves it out, about 2 MB smaller, and refuses a
PostgreSQL connection string saying so.

## Reference

### `[server]`

Where the web server, and the probes, listen. Every role listens.

| Key | Type | Default | Description |
|---|---|---|---|
| `bind` | string | `"*"` | Address to listen on. `*` means every interface. |
| `port` | whole number | `8082` | Port to listen on: next to Meshview's 8081, so that both can run on one machine as they come. |

### `[site]`

What the web pages show and how, also given to them, and to anyone, by
`/api/v1/config`. The pages are rendered when the server starts: a change shows
once it is restarted.

| Key | Type | Default | Description |
|---|---|---|---|
| `domain` | string | `""` | The address Meshview Core is reached at, such as `mesh.example.org` (HTTPS is assumed unless it starts with `http://`). Link previews take their pictures from it, `/static/og.png` and, for a node, `/static/og-node.png`; without it, the same pictures from the project's website. It does not configure binding or TLS. |
| `title` | string | `""` | Site title, in the browser title bar, headers and link previews. |
| `message` | string | `""` | Tagline, shown in the footer and used as the page description, link previews included. |
| `announcement` | string | `""` | Banner at the top of every page. Visitors can dismiss it; it shows again when the text changes. |
| `map` | boolean | `true` | Show the Map link. Pages and API routes stay available either way. |
| `everything` | boolean | `true` | Show the Traffic link. |
| `nodes` | boolean | `true` | Show the Nodes link. |
| `chat` | boolean | `true` | Show the Chat link. |
| `graphs` | boolean | `true` | Show the Mesh Graphs link. |
| `stats` | boolean | `true` | Show the Stats link. |
| `top` | boolean | `true` | Show the Top nodes link. |
| `api` | boolean | `true` | Show the API documentation link. |
| `contact_name` | string | `""` | Who runs this site, a person or a group, for those who use its data. Shown, with the next two, at the head of the API reference, `/api/docs`, and in its document's `info.contact`; the reference also asks whoever uses the API to credit the site as its source. Each is optional; none shown while all three are empty. |
| `contact_email` | string | `""` | An email address to reach them at. One without an `@` is not shown. |
| `contact_url` | string | `""` | A web address to reach them at, `http://` or `https://`: a page, a chat group, a profile. Any other is not shown. |
| `map_top_left_lat` | number | `75.0` | Map bounds: latitude of the top left corner. |
| `map_top_left_lon` | number | `-180.0` | Map bounds: longitude of the top left corner. |
| `map_bottom_right_lat` | number | `-60.0` | Map bounds: latitude of the bottom right corner. |
| `map_bottom_right_lon` | number | `180.0` | Map bounds: longitude of the bottom right corner. |
| `map_tile_url` | string | `""` | Tile server URL template. Empty means OpenStreetMap. |
| `map_tile_attribution` | string | `""` | Attribution for a custom tile server. |
| `map_tile_max_zoom` | whole number | `19` | Highest zoom level the tiles have. |
| `map_tile_name` | string | `""` | Name of the tile layer in the layer picker. |
| `map_interval` | whole number | `3` | Seconds between map refreshes. Zero or less disables polling. |
| `firehose_interval` | whole number | `3` | Seconds between firehose refreshes. Zero or less disables polling. |
| `map_kiosk_lock` | boolean | `false` | The map's kiosk mode (`/map?kiosk`) without its full screen button, so that nothing on the screen leaves it: for a kiosk proper. |

### `[mqtt]`

The broker the observers publish to. Needed by `run` and `ingest`.

Observers publish to topics of the form `<prefix>/<region>/<key>/<what>`, as
`meshcore/GAL/58510882…/packets`: the region is taken from the topic, the
observer is the public key in it, and `packets` and `status` are read.

| Key | Type | Default | Description |
|---|---|---|---|
| `server` | string | `""` | Broker host name or address. **Required** to ingest. |
| `port` | whole number | `1883`, `8883` with `tls`; `80`, `443` with `tls` over a WebSocket | Broker port. |
| `transport` | string | `"tcp"` | `tcp`, or `websocket` for a broker reached through a web server, as many MeshCore ones are. |
| `protocol` | string | `"auto"` | `auto` tries MQTT 5 and then 3.1.1, and keeps whichever the broker takes; `5` or `3.1.1` speak only that one. |
| `path` | string | `"/"` | The WebSocket's path on the server. |
| `topics` | list of strings | `["meshcore/#"]` | Topics to subscribe to; `/#` includes everything below. |
| `username` | string | `""` | User name, if the broker asks for one. |
| `password` | string | `""` | Password for that user. |
| `tls` | boolean | `false` | Connect over TLS (`wss://` over a WebSocket). |
| `tls_ca_file` | string | `""` | PEM file of CA certificates to trust instead of the public roots built into Meshview Core, for a broker with its own CA. |
| `tls_client_cert` | string | `""` | PEM client certificate, for a broker that asks for one. Needs `tls_client_key`. |
| `tls_client_key` | string | `""` | PEM private key of that certificate. Needs `tls_client_cert`. |

### `[ingest]`

What is kept of what arrives.

| Key | Type | Default | Description |
|---|---|---|---|
| `observer_stats_minutes` | whole number | `5` | Minutes between the statistics kept for each observer (battery, noise floor, airtime, errors), from the status observers send every few seconds. `0` keeps every one. A restart, seen as the uptime going down, is kept whatever this says. |
| `hashtags` | list of strings | `[]` | Hashtag channels to read, by name, with or without their `#`, such as `["#marin", "#csi"]`: each the same as a [`[[channel]]`](#channel) with only its name, in one line for many. Names are taken in lowercase, as the apps make them. |
| `discover_hashtags` | boolean | `true` | Find hashtag channels by trying names. A hashtag channel's key is made from its name, so anybody who knows the name can read it; this tries a built-in list, the file below, and the hashtags people mention in the channels already read. A channel found is read from then on as any other. |
| `hashtag_wordlist` | string | `""` | A file of more hashtag names to try, one per line, with or without their `#`. |

### `[[channel]]`

The group channels to read besides Public, which is always read. One table for
each; what they say is shown on the site. Hashtag channels alone are shorter in
[`[ingest] hashtags`](#ingest).

| Key | Type | Default | Description |
|---|---|---|---|
| `name` | string | | The channel's name. One starting with `#` is a hashtag channel, whose key is made from its name. |
| `key` | string | | Its key, as the apps share it: 16 or 32 bytes, in base64 or hex. Not needed for a hashtag channel. Many communities make a channel private and publish its key: it is read as any other. |

```toml
[[channel]]
name = "#test"

[[channel]]
name = "Our community"
key = "izOH6cXN6mrJ5e26oRXNcg=="
```

### `[database]`

| Key | Type | Default | Description |
|---|---|---|---|
| `connection_string` | string | `"sqlite:///meshview-core.db"` | The database, SQLite or PostgreSQL. See [connection strings](#database-connection-strings). |

### `[cleanup]`

The daily cleanup, run by the writer (`run` or `ingest`). It deletes the
packets first heard before the cutoff, with their sightings and messages, the
links and counts of the hours before it, and the observers' statistics. It
keeps the nodes, the advert each node's name and position were last taken
from, the observers, the channels and the daily snapshots.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | boolean | `false` | Delete old data daily. |
| `days_to_keep` | whole number | `14` | How many days of data to keep. |
| `hour` | whole number | `2` | Hour of the daily cleanup, [local time](#local-time) (0 to 23). |
| `minute` | whole number | `0` | Minute of the daily cleanup (0 to 59). |
| `vacuum` | boolean | `false` | Run SQLite's `VACUUM` after cleaning up, giving the space freed back to the filesystem. |

### `[snapshot]`

The daily snapshot, run by the writer (`run` or `ingest`): the figures of the
previous UTC day, from 00:00 to the next midnight, recorded once it is over.
They are what the stats show beyond the days kept, as cleanup never deletes
them. A day the writer was not running at that time has no snapshot.

| Key | Type | Default | Description |
|---|---|---|---|
| `hour` | whole number | `1` | Hour of the daily snapshot, [local time](#local-time) (0 to 23). |
| `minute` | whole number | `0` | Minute of the daily snapshot (0 to 59). |

### Local time

The daily cleanup runs at a time of day in the local time zone: the `TZ`
environment variable (`TZ=Europe/Madrid`), or the system's time zone, or UTC
when there is neither, which is the case in the container image unless `TZ` is
set. The time zone database is built in, so `TZ` works even where the system
has none installed. Daylight saving time is followed.

### `[logging]`

Everything is logged to standard output, for the process's supervisor (systemd,
the container runtime) to collect. How much is logged is controlled with
`RUST_LOG`, as in `RUST_LOG=debug` or `RUST_LOG=meshview_core::ingest=debug`;
the default is `info`.

| Key | Type | Default | Description |
|---|---|---|---|
| `access_log` | boolean | `false` | Log every HTTP request, with its answer's status and how long it took, under `meshview_core::access`. |
