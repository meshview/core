<div align="center">

<img src="meshview-core/assets/static/meshview-icon.svg" alt="Meshview Core" width="128" height="128">

# Meshview Core

**Real-time monitoring and diagnostics for [MeshCore](https://meshcore.co.uk/) mesh networks**

*A live map of the mesh, the packets it carries and the paths they take.*

[![CI](https://img.shields.io/github/actions/workflow/status/meshview/core/ci.yml?branch=master&style=for-the-badge&label=CI&logo=githubactions&logoColor=white)](https://github.com/meshview/core/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/meshview/core?style=for-the-badge&label=version&color=a14a2c)](https://github.com/meshview/core/releases/latest)
[![License: AGPL v3](https://img.shields.io/badge/license-AGPL--3.0-a14a2c?style=for-the-badge)](LICENSE)
<br>
[![Rust](https://img.shields.io/badge/Rust-single%20static%20binary-e66100?style=for-the-badge&logo=rust&logoColor=white)](#running-it)
[![SQLite · PostgreSQL](https://img.shields.io/badge/SQLite%20%C2%B7%20PostgreSQL-4169e1?style=for-the-badge&logo=postgresql&logoColor=white)](docs/configuration.md#database-connection-strings)
[![MeshCore over MQTT](https://img.shields.io/badge/MeshCore-MQTT-0f766e?style=for-the-badge)](docs/ingestion.md)
[![Container image](https://img.shields.io/badge/container-ghcr.io-2496ed?style=for-the-badge&logo=docker&logoColor=white)](https://github.com/meshview/core/pkgs/container/core)

[Website](https://meshview.github.io/core/) · [Documentation](docs/README.md) · [Running it](#running-it) · [Configuration](docs/configuration.md) · [API](docs/api.md)

<img src="https://meshview.github.io/shots/core-en-dashboard.webp" alt="Meshview Core's home page: the live map with the links between the nodes, and the latest packets under it" width="860">

</div>

---

Meshview Core reads a MeshCore mesh network from the observers that publish it
to an MQTT broker, stores it in a database, and serves web pages and an API over
it: the nodes, the packets they send, the paths those packets take, and the
channels anybody may read.

It is the sibling of [Meshview](https://github.com/meshview/meshview), which
does the same for Meshtastic, and shares its look, its tooling and the way it
is run.

What ships is a single binary, statically linked and bringing its own libc, with
everything it serves inside it.

## What it does

- **Map**: every node with a position, coloured by type, the links between
  them, and the live traffic beside it, with a node explorer to search and
  inspect them.
- **Traffic**: every packet as it is heard, with what can be read of it, and
  each one's page: who heard it, along which path, with what signal, on a map.
- **Nodes**: the list, filtered and sorted, and each node's page: its adverts,
  charts of what it sent and, for an observer, what it heard and its health,
  what its owner could fix in how it is set up, its contact to share as a QR,
  and its predicted coverage.
- **Radio**: a node's neighbours, from the paths that show it, and who hears
  its adverts, how far and how well.
- **Chat**: the messages of Public, the channels configured and the hashtag
  channels found by name, searched in their text and their senders.
- **Mesh graphs**, **top nodes** (who relays the most, and how far each one's
  adverts reach) and **stats**, hour by hour and, kept for good, day by day.

Underneath:

- Ingestion from any MQTT broker MeshCore observers publish to, MQTT 5 or
  3.1.1, over TCP or a WebSocket, plain or over TLS.
- Packets read as the MeshCore firmware reads them, whatever software the
  observer runs: only the packet as it was on the air and the observer's key
  are needed (see [Ingestion](docs/ingestion.md)).
- Only what can be checked is believed: nodes from their adverts when the
  signature holds, channel messages when their MAC does, and a hop of a path
  as a node only when its prefix names no other.
- Built for meshes far bigger than the ones it is tried on: what the pages show
  over long periods is counted as packets come, by the hour.
- SQLite or PostgreSQL, the daily cleanup and snapshot, consistent backups, the
  probes, the health report, and an API documented by itself, in English,
  Spanish, Galician and Portuguese, as the pages are.

## Running it

Download the binary for your machine from the
[latest release](https://github.com/meshview/core/releases/latest), and
[sample.config.toml](sample.config.toml) with it:

```sh
cp sample.config.toml config.toml   # and set [mqtt] to your broker
./meshview-core                     # ingests and serves on http://localhost:8082
```

Or with the container image, configured from the environment:

```sh
podman run -d --name meshview-core -p 8082:8082 -v meshview-core-data:/data \
  -e MESHVIEW_CORE_MQTT__SERVER=mqtt.example.org \
  ghcr.io/meshview/core
```

One binary, four roles: `run` (the default) ingests and serves; `ingest` and
`serve` split that, so one ingester can feed several web servers; `migrate`
brings the database up to date and exits. And `meshview-core backup <file>`
copies the database, consistently, for a scheduler to run.

## Documentation

- [Configuration](docs/configuration.md): the file, environment variables, and
  every key.
- [Ingestion](docs/ingestion.md): what observers have to publish, and what
  becomes of it.
- [Deployment](docs/deployment.md): roles, PostgreSQL, HTTPS, backups, the
  container image and Kubernetes.
- [API](docs/api.md): the reference, and what holds for all of it.
- [Development](docs/development.md): building, testing and releasing.

## License

AGPL-3.0-or-later, as Meshview. See [LICENSE](LICENSE).
