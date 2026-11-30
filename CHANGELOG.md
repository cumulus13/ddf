# Changelog

## 1.0.0 — 2026-11-30
Rust rewrite of the Python DDF 0.37.12. See [docs/migration.md](docs/migration.md).

### Added
Atomic writes + backups, `--backups/--restore`, content-hash parse cache (file/Redis), `--json`, `--color`,
`--config`, `--completions`, `--copy-dockerfile-to`, token-authenticated server, exit code 2 on conflicts,
GitHub CI/CD.

### Changed
One implementation per feature; legacy multi-letter flags normalised to long options.

### Removed
memcached backend, system tray, `.sha256` marker files, built-in Windows default path.
