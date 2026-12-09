# Changelog

## 1.0.8 — 2026-12-09

### Added
- **Integrity guard on every edit.** Before anything is written, the result is compared with the
  original: text outside `services:` (anchors, `x-*` fields, volumes, ...), every top-level key, and
  every service not named by the operation must be unchanged (parsed value *and* raw text). Any
  difference aborts with "Safety check failed" and the file is left untouched.
- A failed backup now aborts the write (previously it only printed a warning and wrote anyway).
- Tests: 8 unusual YAML shapes x 4 operations, and a 3000-service file.
### Fixed
- **Critical:** editing a compose file no longer expands YAML anchors, aliases or merge keys, and no
  longer drops comments or formatting. All mutations are format-preserving text edits of the touched
  service block (new `yamltext` module); results are re-validated before writing.
- `-dd` / copy-service use the raw text of the service.

## 1.0.7 — 2026-12-03
### Added
Multi-file projects: `include:` (short, list and long syntax, nested, cycle-safe), `extends:` (same file or
another file), `.env` + `${VAR}` interpolation (`:-`, `-`, `:+`, `+`, `?`, `$$`). All commands see services from
included files; edits, rename (with references in other files), duplicate, remove and `-sd` are written to the
file that defines the service; `-L`/`-d` show which file a service comes from. See
[docs/multi-file.md](docs/multi-file.md).
### Fixed
Services defined in included files were not detected (`ddf -d hadi` matched `hadiocr-*` instead).
The "Select service number" prompt now re-asks, accepts a name or unique fragment, and `q`/Enter cancels.

## 1.0.6 — 2026-12-01
### Added
`ddf config init|path|show`; platform sections (`[docker-compose.windows]` …); path expansion (`~`, `%VAR%`,
`$VAR`, quotes, mixed/doubled separators, UNC); `-c`/`file=` may be a directory; relative ini paths anchor to
the ini file; `\\?\` prefix stripping.
### Fixed
`-r`/syntax output added an extra newline per line when the background padding filled the terminal width.
`file = file = path` in ddf.ini no longer breaks path lookup. Missing-file errors now show the absolute path.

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
