# Development

Meshview Core is Meshview's sibling for MeshCore, and is built the way
Meshview is: the same layout, the same tools, the same conventions. What is
learnt in one is meant to be carried to the other.

## Layout

A Cargo workspace of one crate, `meshview-core`, laid out as Meshview's is, so
that a crate can be added beside it when it is worth it.

| Path | What it is |
|---|---|
| `meshview-core/src/meshcore.rs` | MeshCore's packets, read as the firmware reads them: the header, the path, the hash, adverts and their signatures, channel messages, and what other packets carry in the clear. Written from the [firmware](https://github.com/meshcore-dev/MeshCore)'s source, which is the reference for anything about the protocol. |
| `meshview-core/src/config.rs` | The configuration: TOML, environment variables, defaults. |
| `meshview-core/src/db/` | The database. `mod.rs` is what holds for either, and the pool that is one or the other; `sqlite/` and `postgres/` everything that knows which, each with its queries; `write.rs` the SQL the ingester and the jobs write, once for both. |
| `meshview-core/migrations/sqlite/`, `meshview-core/migrations/postgres/` | The migrations of each database, compiled into the binary. |
| `meshview-core/src/ingest/` | MQTT ingestion: the connection (`mod.rs`, through the lora-mqtt crate), storing a message (`store.rs`), and finding hashtag channels (`hashtags.rs`). |
| `meshview-core/src/coverage.rs` | Predicted coverage: where a node is heard, sampled around it with the ITM. |
| `meshview-core/src/web/` | HTTP: the pages (`pages.rs`), the API router, its reference (`reference.rs`) and the probes (`health.rs`). `web/api/` has the API's endpoints, its errors and its parameter parsing. |
| `meshview-core/src/jobs.rs` | The daily cleanup and snapshot, and their schedule. |
| `meshview-core/src/app.rs` | The roles, starting and stopping a process, and `backup`. |
| `meshview-core/templates/` | The web pages' templates, Tera 2. See [The web pages](#the-web-pages). |
| `meshview-core/assets/` | What the web side serves and is built into the binary: the pages' files under `static/`, the translation catalogs under `lang/`, and the API reference's introduction (`api/intro.md`) and translations (`api-lang/`). |
| `meshview-core/tests/` | Integration tests. `common/` has what they share, among it a small mesh of signed adverts and encrypted channel messages (`mesh.rs`). |

## Building and testing

```sh
git config core.hooksPath .githooks   # once per clone
cargo build
cargo test --workspace
```

The pre-commit hook refuses a commit that is not formatted (`cargo fmt --all`)
or that clippy warns about (`cargo clippy --workspace --all-targets
--all-features -- -D warnings`), the same two checks CI runs. Tests are left to
CI so that committing stays quick.

Nothing needs installing beyond Rust: SQLite is compiled in.

PostgreSQL is the `postgres` feature, on by default; `cargo build
--no-default-features` leaves it out, and the checks should pass that way too.
Its tests need a server, named in `MESHVIEW_CORE_TEST_POSTGRES`, where the role
can create databases: each test makes one of its own, sorting text by language
through ICU where the server has it, and drops it. Without the variable they
pass doing nothing.

```sh
MESHVIEW_CORE_TEST_POSTGRES=postgresql://postgres@127.0.0.1:5432/postgres cargo test --workspace
```

What the integration tests cover:

| Test | |
|---|---|
| `schema.rs` | Building a database's schema, and refusing one migrated by a newer build or by another program. |
| `ingest.rs` | A small mesh fed to the store, an observer's every kind of message among it, and the rows it leaves: packets and sightings, duplicates, adverts taken or not, channel messages and hashtags found, statuses, and what is counted by the hour. |
| `http.rs` | Routes per role, probes and the reference. |
| `api.rs` | The API endpoints, against what the small mesh left: what they answer, and their errors. |
| `shutdown.rs` | Closing the database leaves no `-wal` or `-shm` behind. |
| `lifecycle.rs` | Whole processes, `run` and `ingest`, started against an unreachable broker and stopped. |
| `jobs.rs` | The daily cleanup and snapshot, the record of their runs, and `backup` copying a database that is being written. |
| `postgres_schema.rs` | As `schema.rs`, on PostgreSQL. |
| `postgres_ingest.rs` | The same messages stored in SQLite and in PostgreSQL leave the same rows. |
| `postgres_jobs.rs` | The daily jobs do the same on either. |
| `postgres_api.rs` | Every endpoint answers the same on either, from the same rows. |

The protocol's own tests, in `meshcore.rs`, read packets as the firmware writes
them, and some heard on a real mesh.

## MeshCore

Anything about the protocol is checked against the firmware's source, never
against another program that reads it: packet formats, routes, path hashes,
adverts, payload types, defaults. Its `dev` branch is where it moves, and
`main` gets its releases. Where Meshview Core and the firmware disagree, the
firmware is right. Cite the file a fact comes from in the comment that relies
on it.

`web/api/default_names.txt`, the names the firmware gives a node until it is
named, which the node checks look for, is taken from the firmware too, and says
from which commit.

## Database migrations

Migrations live in `meshview-core/migrations/sqlite/` and
`meshview-core/migrations/postgres/`, numbered, and are applied by the writer on
start. Each step is in both, under the same number, written for each, and a
test fails when the two lists disagree.

What they promise is **from one release to the next**:

- A migration that has been released is never edited, nor removed: any release
  brings the database of any earlier one up to date, from 1.0.0 on.
- Between releases there is no such promise. `master` may add migrations, edit
  them or join them, and a database that followed it then needs putting right
  by hand, or going back to a backup. The program goes by the migrations'
  numbers, so it does not notice one edited after it was applied. Run releases
  on a database that matters.
- A release has one migration at most: those added since the last one are
  joined into it before tagging.

They should only add to the schema, so that web servers of the previous version
keep working while an update rolls out (see
[Deployment](deployment.md#updating)).

What the pages read over long periods is counted as packets come, by the hour,
in tables of its own, rather than worked out from every packet when a page is
asked for: Meshview Core is meant for meshes far bigger than the ones it is
tried on, and nothing a page asks for should grow with the traffic of the
period it covers. A new figure of that kind is a new counter, fed by the
ingester and pruned by the cleanup.

## The API reference

The reference is written where the API is: each endpoint's doc comment is its
title (the first line) and description, its `#[utoipa::path]` has the
parameters and answers, and the doc comments of the answers' fields describe
them. What holds for the whole API, the reference's front page, is
`meshview-core/assets/api/intro.md`. All of it is Markdown, for Scalar to
render.

The reference is translated into the languages of `assets/api-lang/`, one JSON
catalog each from the English text to its translation, piece by piece: a
paragraph, a heading or an item of a list, its lines joined by spaces. A test
fails while a catalog lacks a piece, or has one there no longer is, so any
change to the reference's text has to be followed by its catalogs:

```sh
cargo test -p meshview-core --lib reference
```

prints, for each catalog, what is missing as JSON with empty translations, to
fill in and add, and what is stale, to remove. A piece is its whole paragraph,
so changing a word of it makes the paragraph missing and its old translation
stale: translate it anew rather than only renaming the key.

## The web pages

The pages are Tera 2 templates under `meshview-core/templates/`, and the files
they use, scripts, styles, icons and the bundled libraries, under
`meshview-core/assets/static/`; all of it is built into the binary, and every
page is rendered once, at start. They are Meshview's, carried over and adapted:
where a page shows the same thing as one of Meshview's, it keeps its order and
its words, and what only MeshCore has comes after. The node page's link preview
is filled in as the page is answered, as Meshview's is, since the apps that show
one do not run scripts.

Core's look is Meshview's but for its default accent, tile, and its icons and
link previews in it, so that the two are told apart at a glance.

Templates translate their strings with the `tr` filter, `{{ "Text" | tr }}`,
from the `ui` section of the catalogs under `meshview-core/assets/lang/`, keyed
by the English text and kept sorted; the scripts use `MeshI18n.t`, from the same
catalogs. A new language is a new `<code>.json` there with every string of
`en.json`, another in `assets/api-lang/` for the reference, and its own name in
`native_name` (`src/web/api/lang.rs`); the preferences list it by itself. Dates
and numbers are written by the browser: in `MeshI18n.locale`, never
`MeshI18n.language`, as Chrome lacks Galician, and through `MeshI18n.named` when
they carry words, as months, days or "ago" do. A test fails while a `tr` string
is missing from a catalog's `ui`, English included, and another renders every
page in every language, so a template Tera cannot render fails the build.
Strings only a script uses are not seen by the first: add them by hand.

The bundled libraries live in folders named after their version
(`vendor/leaflet-1.9.4/`), which is what lets them be cached for good: a new
version is a new folder, never new contents in an old one.

## CI

Every push to `master` and every pull request runs, in `.github/workflows/ci.yml`,
unless it only changes documentation (the READMEs and `docs/`, but for
`docs/configuration.md`, which a test checks against the code):

| Job | |
|---|---|
| Format, lint and test | `cargo fmt --check`, clippy with warnings as errors, with every feature and without PostgreSQL, and `cargo test --workspace --locked` against a PostgreSQL 18 service, so that its tests run too. |
| Static binary | For `amd64` and `arm64`, musl, checked to have no dynamic loader. |
| Container image | Built from those binaries, started, asked `/readyz`, `/api/openapi.json` and `/health`, stopped, and checked to have left nothing but `meshview-core.db` in `/data`. Published to GHCR on a push. |
| Release page | Only for a tag: see below. |

The x86_64 binary is built for the base x86-64 instruction set
(`.cargo/config.toml`), C included, so that it runs on CPUs without AVX.

## The container image

`Containerfile` (and `Dockerfile`, a link to it, for the tools that only look
for that name) has two ways to get the binary. By default it compiles it, which is
what `podman build -t meshview-core .` does. CI already has the binaries, so it
passes `--build-arg BINARY_SOURCE=prebuilt` and puts them under `dist/` as
`meshview-core-amd64` and `meshview-core-arm64`, and the build only copies them
in.

## Releases

A release is a tag named exactly the version in `Cargo.toml`, with no `v`
(`1.0.0`):

```sh
git tag 1.0.0
git push origin 1.0.0
```

CI refuses a tag that does not match `Cargo.toml`, and then publishes the image
tagged with the version and as `latest`, and a release page with the binaries as
tarballs, `meshview-core-<version>-<arch>.tar.gz`, and their checksums. The page
starts with the message of the commit tagged; the release notes, what changed
since the last one drawn from its commits, are then written there.
