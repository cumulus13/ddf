# Changelog

## 1.0.11 — 2026-12-31

### Added
- `ddf search`: read-only search across the project, local Docker and Docker Hub. `-i` images (service
  `image:`, Dockerfile `FROM` with ARG/`build.args`/multi-stage runtime-vs-builder, local images incl.
  derived ones, `docker search`), `-e` env (+`env_file`, secrets masked), `-v`, `-n`, `-p`, `-l`, `-m`,
  `-d` (+`--instr`), `-s`, `-t`/bare words. `--project/--local/--hub/--offline`, `--exact`, `--regex`,
  `--case`, `--official`, `--limit`, `--reveal`, `--json`. Exit 0/1/2. Static EOL badges for common base
  images. See `docs/search.md`.

## 1.0.10 — 2026-12-13

### Added
- `-g/--logs`: container logs (`compose logs`), a file or stdin, classified by structure and colored with
  emoji: JSON/logfmt levels, level token in the level position, stack traces and continuation lines, HTTP
  status, exit codes/OOM, lifecycle, install/build progress (never an error), suspects. Options `-t`, `-w`,
  `--since`, `--level`, `--grep`, `--logs-file`, `--json`; summary with counts. See `docs/logs.md`.

## 1.0.9 — 2026-12-12

### Added
- Logic of the `dss` script: `-x/--exec` opens a shell in a service's container with fallback
  `fish → zsh → bash → sh`; `-s` extra shells, `-u` user, `-b` compose command (auto-detects
  `docker compose` / `docker-compose`); `-L --status` shows running/stopped (single `compose ps`).
- `[docker]` settings are now exported to Docker child processes; new `[docker-compose] bin`, `[shell] names|user`.
- "Did you mean" suggestions when a service name is not found.

## 1.0.8 — 2026-12-09

### Added
- **Integrity guard on every edit.** Before anything is written, the result is compared with the
  original: text outside `services:` (anchors, `x-*` fields, volumes, ...), every top-level key, and
  every service not named by the operation must be unchanged (parsed value *and* raw text). Any
  difference aborts with "Safety check failed" and the file is left untouched.
- A failed backup now aborts the write (previously it only printed a warning and wrote anyway).
- Tests: 8 unusual YAML shapes x 4 operations, and a 3000-service file.

## 1.0.8 — 2026-12-09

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
