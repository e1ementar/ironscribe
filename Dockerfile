# syntax=docker/dockerfile:1.10

FROM rust:1.88-bookworm AS builder
WORKDIR /app

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN mkdir -p /data && cargo build --release --locked --bin ironscribe

FROM gcr.io/distroless/cc-debian12:nonroot
WORKDIR /app

COPY --from=builder --chown=65532:65532 /data /data
COPY --from=builder /app/target/release/ironscribe /usr/local/bin/ironscribe

ENV RUST_LOG=info
ENV DATABASE_BACKEND=sqlite
ENV DATABASE_URL=sqlite:///data/ironscribe.db?mode=rwc

USER nonroot:nonroot
VOLUME ["/data"]
EXPOSE 8080

ENTRYPOINT ["/usr/local/bin/ironscribe"]
