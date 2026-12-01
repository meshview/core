# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

# The versions this build rests on, written down once, here, because this is the
# only place the build itself can read, which is what lets the obvious thing
# work:
#
#   podman build -t meshview-core .
#
# Both name a minor line rather than a patch, so fixes arrive without a commit.
ARG ALPINE_VERSION=3.24
ARG RUST_VERSION=1

# Which of the two stages below the binary comes from. Declared out here because
# global scope is the only one a FROM can read.
ARG BINARY_SOURCE=builder

# --- the binary, compiled here -----------------------------------------------

FROM docker.io/library/rust:${RUST_VERSION}-alpine${ALPINE_VERSION} AS builder

# gcc and musl-dev come with the base image, and they are all libsqlite3-sys
# needs to compile SQLite itself.
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY .cargo ./.cargo
COPY meshview-core ./meshview-core

# No target is named: this image's own is a musl one, whichever architecture it
# runs on, so the same file works on x86_64 and aarch64 alike.
#
# The caches are what make a second build quick. They also mean the binary is
# produced inside a mount that does not survive the step, hence copying it out
# before the shell exits.
#
# What ships is one file that brings its own libc. A dynamically linked
# executable names an interpreter to load it, so finding one would mean the
# ground had moved — a patched compiler, a different base image — and that is
# worth hearing about here rather than in production.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    set -eux; \
    cargo build --release --locked; \
    install -D target/release/meshview-core /out/meshview-core; \
    if readelf -l /out/meshview-core | grep -q INTERP; then \
        echo "meshview-core is not statically linked" >&2; \
        exit 1; \
    fi

# --- the binary, built somewhere better --------------------------------------

# CI compiles with a proper cargo cache and publishes the binary as an artifact;
# repeating that work inside a container image would be slower and would prove
# nothing. Point the build at what it already made, under dist/:
#
#   podman build --build-arg BINARY_SOURCE=prebuilt -t meshview-core .
#
# Only the stage that gets used is assembled, so dist/ need not exist for an
# ordinary build from source. The name carries the architecture in the build's
# own vocabulary, which is what lets one multi-platform build pick each binary
# out of the same directory.
FROM scratch AS prebuilt
ARG TARGETARCH
COPY dist/meshview-core-${TARGETARCH} /out/meshview-core

# --- whichever of those two it was -------------------------------------------

# COPY --from takes no variables, so the choice cannot be made where the copying
# happens. A stage whose only job is to have a fixed name resolves it.
FROM ${BINARY_SOURCE} AS binary

# --- the image that ships ----------------------------------------------------

FROM docker.io/library/alpine:${ALPINE_VERSION}

LABEL org.opencontainers.image.title="Meshview Core" \
      org.opencontainers.image.description="Real-time monitoring and diagnostics for MeshCore mesh networks" \
      org.opencontainers.image.source="https://github.com/meshview/core" \
      org.opencontainers.image.licenses="AGPL-3.0-or-later"

# The mode is set rather than inherited because a binary that has travelled
# through a CI artifact arrives without its executable bit: zip does not carry
# permissions.
COPY --from=binary --chmod=0755 /out/meshview-core /usr/local/bin/meshview-core

# Never root. 10001 rather than 1000, which is the first user of most systems,
# so that the files it writes on a mounted volume belong to nobody in particular;
# and the same as Meshview's image. /data is where the database lives, and the
# working directory; the configuration goes in /etc/meshview-core, read only and
# apart from the data, where Meshview Core looks for config.toml when none is
# named. Owned by root: nothing is ever written there.
RUN addgroup -g 10001 meshview \
 && adduser -D -H -G meshview -u 10001 meshview \
 && mkdir -p /data /etc/meshview-core \
 && chown meshview:meshview /data

# The database is the default one, meshview-core.db in the working directory:
# /data.
# It is not set in the environment, which would win over a connection_string in
# the configuration file and quietly open another database than the one named.

# No VOLUME for /data. It would look like protection for the database while
# actually creating an unnamed volume that goes away with the next container;
# where the state lives is the operator's decision to make and to name.
#
# No HEALTHCHECK either: /livez and /readyz are there to be asked, but how often
# and what a failure sets in motion belong to whoever runs the container.
EXPOSE 8082

# By number: a name cannot be checked to be anything but root, so Kubernetes'
# runAsNonRoot would refuse to start the container.
USER 10001:10001
WORKDIR /data
ENTRYPOINT ["/usr/local/bin/meshview-core"]
CMD ["run"]
