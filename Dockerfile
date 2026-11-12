# Release build for the production host: Ubuntu 22.04, glibc 2.35. The binary links glibc dynamically
# and everything else (OpenSSL, zlib-ng, mimalloc) statically. By default it is a
# profile-guided build (scripts/pgo.sh): an instrumented build serves a training workload
# inside the build container first. PGO=0 builds without it. The web console is included
# (FEATURES=console): build it into console/dist first, as scripts/build-release.sh does;
# FEATURES= builds without it.
#   scripts/build-console.sh && docker buildx build --output type=local,dest=dist .
#   docker buildx build --build-arg PGO=0 --build-arg FEATURES= --output type=local,dest=dist .
FROM ubuntu:22.04 AS build
ARG RUST_VERSION=1.99.1
RUN apt-get update \
 && apt-get install -y --no-install-recommends build-essential cmake perl curl ca-certificates \
    openssl patch \
 && rm -rf /var/lib/apt/lists/*
RUN curl -sSf https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain "$RUST_VERSION" \
 && /root/.cargo/bin/rustup component add llvm-tools
ENV PATH=/root/.cargo/bin:$PATH
WORKDIR /src
COPY Cargo.toml Cargo.lock build.rs ./
COPY scripts/pgo.sh scripts/pgo-train.sh scripts/prepare-vendor.sh scripts/
COPY src src
# The console's sources and, when built, console/dist, which build.rs embeds with the feature.
COPY console console
# Pingora with conduit's patches, wired in through [patch.crates-io] in Cargo.toml.
COPY vendor vendor
RUN bash scripts/prepare-vendor.sh
ARG PGO=1
ARG FEATURES=console
RUN --mount=type=cache,target=/root/.cargo/registry \
    --mount=type=cache,target=/src/target \
    if [ "$PGO" = 1 ]; then \
      CONDUIT_FEATURES="$FEATURES" scripts/pgo.sh --out /conduit; \
    else \
      cargo build --release --locked ${FEATURES:+--features "$FEATURES"} \
        && cp target/release/conduit /conduit; \
    fi \
 && /conduit --version

FROM scratch
COPY --from=build /conduit /conduit
