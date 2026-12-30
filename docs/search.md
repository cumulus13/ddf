# `ddf search`

Find *anything* in your compose project, in the images on your machine and on Docker Hub — read-only,
never touches your files or creates backups.

```bash
ddf search -i ubuntu            # everything based on / named ubuntu
ddf search -i alpine --project  # only what this project uses (service image + Dockerfile FROM)
ddf search -i ubuntu:22.04      # name:tag (tag is a prefix)
ddf search -i                   # every base image in use, with EOL warnings
ddf search -e DB_HOST -p 5432   # several searches at once
ddf search redis                # bare words = free-text search
```

## What can be searched

| Flag | Searches | Notes |
|------|----------|-------|
| `-i, --image [TERM]` | service `image:`, Dockerfile `FROM`, local images, Docker Hub | term optional (project only) |
| `-e, --env TERM` | `environment` + `env_file` | secret values masked (`••••`) |
| `-v, --volume TERM` | service volumes (short/long) + named volumes | |
| `-n, --network TERM` | `networks`, `network_mode`, defined networks | |
| `-p, --port TERM` | `8080`, `53/udp` (host *or* container side), or text | bind address badge |
| `-l, --label TERM` | `labels` (map/list), `deploy.labels` | |
| `-m, --command TERM` | `command`, `entrypoint`, `healthcheck.test` | |
| `-d, --dockerfile TERM` | Dockerfile instructions with `file:line` | `--instr RUN,COPY` filter |
| `-s, --service TERM` | service name, `container_name`, `hostname` | |
| `-t, --text TERM` | any value of the effective service config | `ddf search word` is the same |

*Effective* means `extends` resolved and `${VAR}` interpolated, across all `include`d files.

## Images: how matching works

```mermaid
flowchart TD
    Q["-i ubuntu"] --> P["Project"]
    Q --> L["Local Docker"]
    Q --> H["Docker Hub"]
    P --> P1["service image:"]
    P --> P2["Dockerfile FROM<br/>ARG resolved, build.args applied"]
    P2 --> R{"stage role"}
    R -->|ends in final image| RT["runtime"]
    R -->|only builds artifacts| BD["builder"]
    L --> L1["name/tag matches"]
    L --> L2["derived images<br/>(shared layer prefix, base label)"]
    H --> H1["docker search<br/>(official, stars)"]
    P1 & P2 & L1 & L2 & H1 --> E["EOL badge 🪦 / ⏳"]
```

* `ubuntu` matches the repository name (`ubuntu`, `myorg/ubuntu-base`), **and** tag words:
  `python:3.12-alpine` and `node:20-alpine3.19` are found by `alpine` (marked *matched in tag*).
* `ubuntu:22` matches tags that start with `22`.
* `*`/`?` make a glob (`node*`), `--exact` requires the whole name, `--regex` a regular expression.
* Dockerfiles: `ARG` defaults before the first `FROM` are expanded (`${VAR}`, `${VAR:-x}`, ...), compose
  `build.args` override them, `--platform=` and `AS` are handled, stage references are not reported as
  external images, `scratch` is skipped. `build.target` decides which stage is *runtime*.
* Local images: besides name matches, an image is listed as *derived from X* when its layers start with
  X's layers (or its `org.opencontainers.image.base.name` label matches).

## End-of-life hints

A built-in table (ubuntu, debian, alpine, node, python, php, centos, postgres, mysql) marks images whose
release is out of support (`🪦 EOL 2023-05-31`) or ends within 90 days (`⏳`). It is **static and best
effort** — verify at <https://endoflife.date> before acting. Unknown releases get no badge.

## Sources and degradation

| Flag | Effect |
|------|--------|
| *(none)* | project + local Docker + Docker Hub |
| `--project` / `--local` / `--hub` | only those |
| `--offline` | never runs `docker` |

If Docker is not installed, the daemon is down or Hub times out (20 s), the project results are still
printed and a `⚠️` line says what failed. No compose file is needed for `--local`/`--hub`.

## Secrets

Keys containing `PASSWORD`, `PASSWD`, `SECRET`, `TOKEN`, `API_KEY`, `APIKEY`, `PRIVATE`, `CREDENTIAL`,
`ACCESS_KEY` are shown as `KEY=••••`, and their values are **not searched**. `--reveal` disables this.

## Output and exit codes

Grouped by kind and source, match highlighted, service and `file:line` shown, summary at the end.
`--json` prints an array of `{category, source, service, text, location, badges, note}`.

| Exit | Meaning |
|------|---------|
| 0 | at least one result |
| 1 | no results |
| 2 | error (bad option, invalid regex, unreadable `-c` file) |

## Other options

`-c FILE` compose file/dir, `--config FILE`, `--color auto|always|never`, `--limit N` (Hub, default 25),
`--official`, `--case`, `--instr LIST`. `ddf search --help` lists everything.
