# Configuration

## Search order for `ddf.ini`

```mermaid
flowchart LR
    A["--config FILE"] --> B["$DDF_CONFIG"] --> C["./ddf.ini"] --> D["config dir<br/>(~/.config/ddf/ddf.ini)"] --> E["next to the executable"]
    E --> F["built-in defaults"]
```

The first existing file wins. **Environment variables override the file**, command-line flags override both.

## Commands

```bash
ddf config init            # write a starter ddf.ini to the config dir (detects ./docker-compose.yml)
ddf config init --force    # overwrite (old file kept as ddf.ini.bak); honours --config FILE as target
ddf config path            # search order: ✅ active / ⚪ shadowed / · missing, plus data/cache dirs
ddf config show            # effective settings after platform sections + environment (secrets masked)
```

Default config location: Windows `%APPDATA%\ddf\ddf.ini`, Linux `~/.config/ddf/ddf.ini`,
macOS `~/.config/ddf/ddf.ini`. (A compose service literally named `config` still works:
the shortcut only applies when it is followed by `init`, `path` or `show`.)

## Platform sections

`[name.windows]`, `[name.linux]`, `[name.macos]` and `[name.unix]` (linux + macOS) override `[name]` on that
platform only; other platforms' sections are ignored. Empty values do not override. Order of precedence:
`[name]` < `[name.unix]` < `[name.<os>]`. One `ddf.ini` can therefore be shared by a Windows laptop, a
Linux server and a Mac:

```ini
[docker-compose.windows]
file = C:\PROJECTS\docker-compose.yml
[docker-compose.linux]
file = ~/projects/docker-compose.yml
[editor.windows]
names = subl, notepad++
[editor.unix]
names = nvim, nano
```

## Path rules (everywhere: ini, environment, `-c`, `-sd`, compose files)

* Surrounding quotes are removed; `~`, `%VAR%`, `$VAR` and `${VAR}` are expanded (unknown variables stay as written).
* On Windows `/` and `\` are both accepted and doubled backslashes collapse (`C:\\PROJECTS\\x` = `C:\PROJECTS\x`);
  UNC paths (`\\server\share`) are kept.
* **Relative paths in `ddf.ini` are relative to the ini file's directory**; relative paths on the command line
  are relative to the current directory; build contexts and Dockerfiles are relative to the compose file (or
  `root_path` when it exists).
* `-c` / `file =` may point to a **directory**: the compose file inside is used.
* Windows `\\?\` verbatim prefixes are stripped before paths are shown or passed to editors.
* Typo tolerance: `file = file = C:\x` is read as `C:\x`.

## `ddf.ini`

```ini
[docker-compose]
file = ~/projects/docker-compose.yml   ; default compose file
root_path = ~/projects                 ; base for relative build contexts
bin =                                  ; compose command, e.g. docker compose (empty = detect)

[shell]                                ; for -x
names =                                ; shells tried before fish, zsh, bash, sh
user =                                 ; default container user

[editor]
names = code, nvim, nano               ; tried in order

[backup]
directory = ~/.local/share/ddf/backups
keep = 20                              ; per compose file

[cache]
backend = file                         ; none | file | redis   (memcached is no longer supported)
enabled = true
ttl = 3600                             ; seconds, empty = forever
directory = ~/.cache/ddf
redis_host = 127.0.0.1
redis_port = 6379
redis_db = 0

[server]
active = false                         ; auto-start + auto-forward editing commands
host = 127.0.0.1
port = 9876

[notify]
desktop = true
growl = true
growl_host = 127.0.0.1
growl_port = 23053

[docker]                               ; exported to child processes as DOCKER_* variables
host =
tls_verify =
cert_path =
api_version =
```

> **Never put passwords or tokens in `ddf.ini`.** Use the environment (below).

## Environment variables

| Variable | Effect |
|---|---|
| `DDF_CONFIG` | path of `ddf.ini` |
| `DDF_COMPOSE_FILE`, `DDF_ROOT_PATH` | compose file / build root |
| `DDF_BACKUP_DIR` | backup directory |
| `DDF_CACHE` | `none`, `file`, `redis` |
| `REDIS_HOST`, `REDIS_PORT`, `REDIS_PASSWORD`, `REDIS_DB` | Redis cache |
| `DDF_SERVER_TOKEN` | shared secret for server mode |
| `DDF_HOME` | relocate data/config/cache dirs (useful for tests) |
| `DDF_LOG_LEVEL` | `DEBUG`…`FATAL` (default `CRITICAL`) |
| `DDF_SHOW_LOG` | also print log records to stderr |
| `DDF_LOG_FILE` | append log records to a file |
| `DDF_DEBUG` | same as `--debug` |
| `NO_COLOR`, `FORCE_COLOR`, `COLORTERM`, `TERM` | color detection |

Log levels: `DEBUG`(10) `INFO`(20) `SUCCESS`(22) `NOTICE`(25) `WARNING`(30) `ERROR`(40) `CRITICAL`(50)
`ALERT`(55) `EMERGENCY`(60) `FATAL`(65).


## 👤 Author

[Hadi Cahyadi](mailto:cumulus13@gmail.com)


[![Buy Me a Coffee](https://www.buymeacoffee.com/assets/img/custom_images/orange_img.png)](https://www.buymeacoffee.com/cumulus13)

[![Donate via Ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/cumulus13)

[Support me on Patreon](https://www.patreon.com/cumulus13)
