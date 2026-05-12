# syntax=docker/dockerfile:1.6
# Multi-stage build for rpow2-farm.
# Build stage uses official rust image with cargo cache.

FROM rust:1.82-slim-bookworm AS builder
WORKDIR /build

RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config \
    libssl-dev \
    ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# Cache deps separately from sources for fast rebuilds.
COPY Cargo.toml Cargo.lock* ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && \
    cargo build --release && rm -rf src target/release/deps/rpow2_farm*

COPY src ./src
RUN cargo build --release && \
    strip target/release/rpow2-farm

# ---- runtime stage ----
FROM debian:bookworm-slim
WORKDIR /app

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    && rm -rf /var/lib/apt/lists/* && \
    useradd --system --uid 10001 --create-home --home-dir /home/farm farm

COPY --from=builder /build/target/release/rpow2-farm /usr/local/bin/rpow2-farm

USER farm
WORKDIR /app

# Mount config.toml + state.json from host.
VOLUME ["/app/state.json", "/app/config.toml", "/app/logs"]

ENV RUST_LOG=info

# Default to no-dashboard inside Docker (no TTY).
ENTRYPOINT ["/usr/local/bin/rpow2-farm"]
CMD ["--config", "/app/config.toml", "run", "--no-dashboard"]
