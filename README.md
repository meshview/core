<div align="center">

<img src="meshview-core/assets/static/meshview-icon.svg" alt="Meshview Core" width="128" height="128">

# Meshview Core

**Real-time monitoring and diagnostics for [MeshCore](https://meshcore.co.uk/) mesh networks**

*A live map of the mesh, the packets it carries and the paths they take.*

[![CI](https://img.shields.io/github/actions/workflow/status/meshview/core/ci.yml?branch=master&style=for-the-badge&label=CI&logo=githubactions&logoColor=white)](https://github.com/meshview/core/actions/workflows/ci.yml)
[![License: AGPL v3](https://img.shields.io/badge/license-AGPL--3.0-245ea8?style=for-the-badge)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-single%20static%20binary-e66100?style=for-the-badge&logo=rust&logoColor=white)](#running-it)
[![SQLite · PostgreSQL](https://img.shields.io/badge/SQLite%20%C2%B7%20PostgreSQL-4169e1?style=for-the-badge&logo=postgresql&logoColor=white)](docs/configuration.md#database-connection-strings)

[Documentation](docs/README.md) · [Running it](#running-it) · [Configuration](docs/configuration.md)

</div>

---

Meshview Core reads a MeshCore mesh network from the observers that publish it
to an MQTT broker, stores it in a database and serves an API, and soon web
pages, over it: the nodes, the packets they send, the paths those packets take,
and the channels anybody may read.

It is the sibling of [Meshview](https://github.com/meshview/meshview), which
does the same for Meshtastic, and shares its look, its tooling and the way it
is run.

What ships is a single binary, statically linked and bringing its own libc, with
everything it serves inside it.

## Status

Early. What there is:

- Ingestion from any MQTT broker MeshCore observers publish to, MQTT 5 or
  3.1.1, over TCP or a WebSocket, plain or over TLS.
- Packets read as the MeshCore firmware reads them, whatever software the
  observer runs: only the packet as it was on the air and the observer's key
  are needed, and the signal it heard it with is kept when it gives it.
- Nodes from their adverts, only when the signature holds and the advert is
  newer than the last one taken; channel messages from Public, the channels
  configured and the hashtag channels found by name.
- SQLite or PostgreSQL, the daily cleanup, consistent backups, the probes, the
  health report and the API reference.

The pages come next, one by one.

## Running it

```sh
cp sample.config.toml config.toml   # and set [mqtt] to your broker
meshview-core                       # ingests and serves on http://localhost:8082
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

## License

AGPL-3.0-or-later, as Meshview. See [LICENSE](LICENSE).
