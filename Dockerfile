# syntax=docker/dockerfile:1.10

FROM rust:1-bookworm AS builder
# hadolint ignore=DL3008
RUN apt-get update && apt-get install -y --no-install-recommends cmake && rm -rf /var/lib/apt/lists/*
WORKDIR /app

COPY Cargo.toml Cargo.lock CHANGELOG.md ./
COPY crates ./crates

RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=cargo-git,target=/usr/local/cargo/git \
    --mount=type=cache,id=cargo-target,target=/app/target \
    mkdir -p /data \
    && cargo build --release --locked --bin ironscribe \
    && cp /app/target/release/ironscribe /app/ironscribe

FROM gcr.io/distroless/cc-debian12:nonroot
WORKDIR /app

COPY --from=builder --chown=65532:65532 /data /data
COPY --from=builder /app/ironscribe /usr/local/bin/ironscribe

ENV RUST_LOG=info
ENV DATABASE_BACKEND=sqlite
ENV DATABASE_URL=sqlite:///data/ironscribe.db?mode=rwc

USER nonroot:nonroot
VOLUME ["/data"]
EXPOSE 8080

ENTRYPOINT ["/usr/local/bin/ironscribe"]
