# Migrating from the Python version

## Flags

clap supports only single-character short options, so the legacy multi-letter single-dash flags are
**rewritten to long options before parsing** — your old command lines keep working.

| Python | Rust (long) |
|---|---|
| `-vol` `-hn` `-hc` | `--volumes` `--hostname` `--health-check` |
| `-sd X` `-dd X` `-rn X` | `--set-dockerfile X` `--duplicate-service X` `--rename-service X` |
| `-cs` `-cd` | `--copy-service` `--copy-dockerfile` |
| `-en` `-ed` `-ef F` `-rf F` | `--entrypoint` `--edit-entrypoint` `--edit-file F` `--read-file F` |
| `-rm` `-dt` `-nl` | `--remove-service` `--detach` `--no-line-numbers` |

`-sd=value` is accepted too.

## Behavior changes

| Area | Python | Rust |
|---|---|---|
| Duplicate ports found | exit 0 | exit **2** (CI friendly) |
| Writes | in place | atomic, with backup first |
| `-sd X -e` | editor opened twice | set first, then edit the new file |
| `build: ./dir` + `-sd` | broke | expanded to `context`/`dockerfile` |
| Missing `dockerfile:` key | error | defaults to `Dockerfile` |
| Editor | killed on timeout | never killed; invalid YAML re-opens the editor |
| Rename | key only | also `depends_on`, `links`, `network_mode`, `extends`… |
| Remove | silent | warns about dependents, confirms |
| Cache backends | file, Redis, memcached | file, Redis (memcached dropped); keyed by content hash |
| `.sha256` marker files | created next to the compose file | gone (hash in cache key) |
| System tray | optional | not included |
| Windows default root `c:\PROJECTS` | built in | dropped; use config |
| Secrets in `ddf.ini` | plaintext Redis password | use `REDIS_PASSWORD` |

> The sample `ddf.ini` shipped with the Python project contained a plaintext Redis password and internal IPs.
> **Treat that password as leaked and rotate it.**

## Added

`--json`, `--backups`/`--restore`, `--cache-flush`, `--color`, `--config`, `--completions`,
`--copy-dockerfile-to`, glob + regex + substring `-F`, shell completions, server token auth.
