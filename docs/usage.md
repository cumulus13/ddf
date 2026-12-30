# Usage reference

```
ddf [OPTIONS] [SERVICE]
```

`SERVICE` is an exact name, a glob (`web*`, `?b`, `[ab]*`) or a substring. An exact name always wins over
substring matches. If several services match, you get a numbered list to choose from. A purely numeric
`SERVICE` is treated as a port search (`ddf 8080` ≡ `ddf -f 8080`).

## Options

| Option | Legacy | Meaning |
|---|---|---|
| `-c, --file FILE` | | Compose file (default: `$DDF_COMPOSE_FILE`, `ddf.ini`, then discovery of `docker-compose.y(a)ml` / `compose.y(a)ml` upward from the cwd) |
| `--config FILE` | | Path to `ddf.ini` |
| `-l, --list` | | List ports of the selected service(s) |
| `-d, --detail` | | Show the service (highlighted YAML, or JSON with `--json`) |
| `-f, --find PORT` | | Services using PORT (`8080`, `53/udp`) |
| `-p, --port PORT` | | Is host PORT used? |
| `-D, --device` | | `devices:` of services |
| `--volumes` | `-vol` | `volumes:` of services |
| `-V, --VOLUMES` | | top-level `volumes:` |
| `-P, --list-port` | | ports of all (or filtered) services; `-a` includes services without ports |
| `-L, --list-service-name` | | service names |
| `--hostname` | `-hn` | hostname / container_name table |
| `-F, --filter X` | | regex ∪ glob ∪ substring filter; repeat or comma-separate |
| `-r, --dockerfile` | | show the Dockerfile |
| `-e, --edit-dockerfile` | | edit the Dockerfile |
| `--set-dockerfile PATH` | `-sd` | point `build.dockerfile` at PATH (expands `build: ./dir`) |
| `--entrypoint` / `--edit-entrypoint` | `-en` / `-ed` | show / edit the ENTRYPOINT script |
| `--read-file F` / `--edit-file F` | `-rf` / `-ef` | show / edit a file COPY'd into the image |
| `-g, --logs` | | **smart logs** ([details](logs.md)): `-t N`/`all`, `-w` follow, `--since`, `--level L`, `--grep RE`, `--logs-file F|-`, `--json` |
| `-x, --exec` | | **from `dss`:** open an interactive shell in the service's container (`fish`, `zsh`, `bash`, `sh` in turn) |
| `-s, --shell SH` | | extra shell(s) for `-x`, tried first (repeat or comma-separate) |
| `-u, --user U` | | user inside the container for `-x` |
| `-b, --composer-bin CMD` | | compose command (`docker compose`, `docker-compose`); default: detected |
| `--status` | | with `-L`: 🟢 running / 🔴 stopped per service (one `compose ps` call) |
| `-E, --edit-service` | | edit the service definition |
| `-n, --new` | | create a service named SERVICE |
| `--duplicate-service NEW` | `-dd` | duplicate |
| `--rename-service NEW` | `-rn` | rename + update references |
| `--remove-service` | `-rm` | remove (warns about dependents, asks to confirm) |
| `--copy-service` / `--copy-dockerfile` | `-cs` / `-cd` | copy to clipboard |
| `--copy-dockerfile-to TARGET` | | **new:** clone the Dockerfile into another service's build dir |
| `--theme T` | | `fruity` (default), `monokai`, `plain` |
| `--no-line-numbers` | `-nl` | hide line numbers |
| `--detach` | `-dt` | open terminal editors in a separate window |
| `--json` | | JSON output for `-L`, `-P`, `-d`, scan |
| `--backups`, `--restore` | | list / restore backups |
| `--cache-flush` | | clear the parse cache |
| `--server-mode`, `--health-check`, `--stop-server` | `-hc` | see [server mode](server-mode.md) |
| `--color auto\|always\|never` | | color control (also honours `NO_COLOR`, `FORCE_COLOR`) |
| `--debug` | | verbose log to stderr 🐞 |
| `--completions SHELL` | | print a completion script |
| `-v, --version` | | version |

Flags can be combined; actions run in a fixed order (devices, volumes, VOLUMES, hostnames, port checks, find,
ports, detail, set-dockerfile, read, edit, service ops, backups). `--set-dockerfile X -e` therefore edits the
*new* Dockerfile.

## Shell into a container (`-x`)

```console
$ ddf web -x            # fish → zsh → bash → sh, first one that exists
$ ddf db -x -u postgres -s ash
$ ddf -L --status       # 🟢/🔴 for every service
```

Logic taken from the `dss` script, with three fixes: the next shell is tried only when the shell is *missing*
(exit 126/127) - a normal `exit 3` ends the session instead of opening another shell; `-s` shells are tried
first; status is one `compose ps` call, not one process per service. `docker compose` (v2) is detected
automatically with `docker-compose` as fallback. The `[docker]` settings of `ddf.ini` are exported to Docker.
A mistyped name suggests close matches (`Did you mean: db?`).

## Search (`ddf search`)

```bash
ddf search -i ubuntu        # images based on / named ubuntu: project, Dockerfile FROM, local, Docker Hub
ddf search -e DB_HOST -p 5432
```
Separate sub-command with its own options; see [search.md](search.md) (`ddf search --help`).

## Config commands

`ddf config init [--force]`, `ddf config path`, `ddf config show` — see [configuration](configuration.md).
`-c` accepts a file **or a directory** containing a compose file.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | error (message printed as `❌ Error: …`) |
| 2 | scan finished and **found duplicate host ports** |
| 130 | cancelled by the user |

## JSON

```bash
ddf --json                 # [{"service":"web","other":"api","port":"8080","protocol":"tcp",...}]
ddf --json -L              # ["web","api","db"]
ddf --json -P -a           # [{"service":"web","image":"nginx","ports":["8080:80"]}, ...]
```

## Port syntax understood

`80`, `8080:80`, `127.0.0.1:8080:80`, `[::1]:8080:80`, `8000-8010:8000-8010`, `53:53/udp`, long syntax
(`target`/`published`/`host_ip`/`protocol`). Variables (`${PORT}`) cannot be resolved and are skipped, not
guessed. Two mappings conflict when protocol matches, host ranges overlap and their IPs overlap (a wildcard IP
overlaps everything).
