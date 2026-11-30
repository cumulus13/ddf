# Configuration

## Search order for `ddf.ini`

```mermaid
flowchart LR
    A["--config FILE"] --> B["$DDF_CONFIG"] --> C["./ddf.ini"] --> D["config dir<br/>(~/.config/ddf/ddf.ini)"] --> E["next to the executable"]
    E --> F["built-in defaults"]
```

The first existing file wins. **Environment variables override the file**, command-line flags override both.

## `ddf.ini`

```ini
[docker-compose]
file = ~/projects/docker-compose.yml   ; default compose file
root_path = ~/projects                 ; base for relative build contexts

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
