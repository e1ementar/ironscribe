# Contributing to Ironscribe

Pull requests, bug reports, and rulebook edge-case fixes are welcome.

## Development setup

1. Install a current stable Rust toolchain (MSRV 1.88, edition 2024).
2. Clone the repository and run the offline test suite:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```

3. To run PostgreSQL integration tests locally, start the Postgres 19 container and pass `TEST_POSTGRES_URL`:

```bash
docker compose --profile postgres up -d postgres
TEST_POSTGRES_URL=postgres://ironscribe:ironscribe@127.0.0.1:5432/ironscribe \
  cargo test -p dnd-storage --locked -- --nocapture
```

## Pull request guidelines

- Keep `#![forbid(unsafe_code)]` intact across all workspace crates.
- Never place real tokens, `.env` files, or local SQLite databases in commits or test fixtures.
- Add unit tests for every rule change, dice edge case, storage migration, or parser fix.
- If you edit landing copy or `CHANGELOG.md`, regenerate the static site and verify it:

```bash
python3 scripts/build-site.py
python3 scripts/build-site.py --check
```

## Licensing

By contributing, you agree that your contributions will be dual-licensed under `MIT OR Apache-2.0`, matching the rest of the repository. Any D&D 5e rules content must come strictly from CC-BY-4.0 SRD 5.1 or SRD 5.2 (see [ATTRIBUTION.md](ATTRIBUTION.md)).
