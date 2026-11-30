# Contributing

1. Fork, branch from `master`.
2. `cargo fmt --all && cargo clippy --all-targets --all-features -- -D warnings && cargo test`.
3. Add tests with behavior changes (pure helpers preferred; see `docs/development.md`).
4. Keep one implementation per feature — extend `options.rs` + `commands.rs` rather than adding parallel paths.
5. Update `docs/` and `CHANGELOG.md`; never commit secrets or personal paths.

Commit style: short imperative subject. Be kind in reviews.
