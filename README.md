<p align="center"><img src="assets/logo.png" width="120" alt="ddf logo"></p>

# 🐳 DDF — Enhanced Docker Compose Tools

[![CI](https://github.com/cumulus13/ddf/actions/workflows/ci.yml/badge.svg)](https://github.com/cumulus13/ddf/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![MSRV](https://img.shields.io/badge/MSRV-1.75-orange)

`ddf` inspects, lints and edits Docker Compose files from the terminal — duplicate host-port detection,
service/port/volume/device listings, Dockerfile & entrypoint viewing/editing, and **safe** structural edits
(rename, duplicate, remove, create) with automatic backups.

This is a ground-up **Rust rewrite** of the Python tool by Hadi Cahyadi (v0.37.12): same features, colors and
emoji, but one implementation per feature, atomic file writes, backups before every change, a proper parse
cache and a tested core. See [docs/migration.md](docs/migration.md) for what changed.

## Highlights

| | |
|---|---|
| 🚨 **Port conflict scan** | Understands `IP:host:container/proto`, ranges, `[::1]`, long syntax. Exit code **2** when conflicts exist (CI friendly). |
| 🔎 **Inspect** | `-d` details with syntax highlighting, `-P` ports, `-vol`, `-V`, `-D`, `-hn`, `-F` filters, `--json`. |
| 🔎 **Search** | `ddf search -i ubuntu` finds images (compose, Dockerfile `FROM`, local, Docker Hub) plus env, ports, volumes, labels, Dockerfile lines; EOL warnings. [docs/search.md](docs/search.md) |
| 📜 **Smart logs** | `ddf web -g` colors and tags logs by *structure* (JSON/logfmt, level position, stack traces, HTTP status), not by the word "error". [docs/logs.md](docs/logs.md) |
| 🐚 **Container shell** | `ddf web -x` opens fish/zsh/bash/sh in the container (`-u`, `-s`); `-L --status` shows 🟢/🔴. Logic of the `dss` script. |
| 🧩 **Multi-file projects** | `include:` (nested), `extends:`, `.env` and `${VAR:-default}` are resolved; edits go to the file that defines the service. |
| 📝 **Edit safely** | `-E` service YAML in your editor with validation + re-open on error; **anchors, aliases, `<<` merges, comments and formatting are preserved byte-for-byte**; Dockerfile, entrypoint, any COPY'd file. |
| 🛟 **Backups** | Timestamped backup before *every* write, retention, `--backups`, `--restore`. |
| ⚡ **Cache** | SHA-256 keyed parse cache (file or optional Redis) — never used for mutations. |
| 🖥️ **Server mode** | Headless loopback server for hotkeys/IDEs with token auth and desktop/Growl notifications. |
| 🎨 **Same look** | Rich-style colors and emoji, truecolor/256/16/no-color auto-detection, `NO_COLOR`, `--color`. |

## Install

```bash
cargo install --path .            # from a checkout
cargo install --path . --features redis-cache
```

Pre-built binaries (Linux/macOS/Windows) are attached to each [GitHub release](../../releases).

## Quick start

```bash
ddf                       # scan for duplicate host ports
ddf web -d                # show service 'web' (highlighted YAML)
ddf -f 8080               # which services use 8080?   (also: ddf 8080, ddf -f 53/udp)
ddf -P -F 'db*,cache'     # list ports of matching services
ddf api -E                # edit the service definition
ddf api -rn backend       # rename (depends_on/links/network_mode are updated)
ddf api -dd api2          # duplicate (placed right after the original)
ddf api -e                # edit its Dockerfile      (-r: show, -en: entrypoint, -ed: edit it)
ddf --backups             # list backups;  ddf --restore  to roll back
ddf config init           # create ddf.ini (platform sections: [x.windows]/[x.linux]/[x.macos])
ddf config show           # effective configuration;  ddf config path = search order
```

Full reference: **[docs/usage.md](docs/usage.md)**.

## Documentation

| Document | Contents |
|---|---|
| [docs/search.md](docs/search.md) | `ddf search`: flags, image matching, EOL, exit codes |
| [docs/logs.md](docs/logs.md) | smart log classification, flowchart, limits |
| [docs/multi-file.md](docs/multi-file.md) | `include`, `extends`, interpolation, where edits are written |
| [docs/usage.md](docs/usage.md) | Every option, examples, exit codes, JSON output |
| [docs/architecture.md](docs/architecture.md) | Module map, dispatch, edit flow, editor strategies (mermaid) |
| [docs/configuration.md](docs/configuration.md) | `ddf.ini`, environment variables, search order |
| [docs/server-mode.md](docs/server-mode.md) | Protocol, security, sequence diagrams |
| [docs/caching-and-backups.md](docs/caching-and-backups.md) | Cache lookup, backup lifecycle |
| [docs/migration.md](docs/migration.md) | Python → Rust flag map and behavior changes |
| [docs/development.md](docs/development.md) | Building, testing, CI/CD pipeline, releasing |
| [CONTRIBUTING.md](CONTRIBUTING.md) · [SECURITY.md](SECURITY.md) · [CHANGELOG.md](CHANGELOG.md) | |

## Shell completions

```bash
ddf --completions bash > /etc/bash_completion.d/ddf
ddf --completions zsh  > "${fpath[1]}/_ddf"
ddf --completions fish > ~/.config/fish/completions/ddf.fish
```

## License

MIT © Hadi Cahyadi. Rust rewrite released under the same license.

## 👤 Author

[Hadi Cahyadi](mailto:cumulus13@gmail.com)


[![Buy Me a Coffee](https://www.buymeacoffee.com/assets/img/custom_images/orange_img.png)](https://www.buymeacoffee.com/cumulus13)

[![Donate via Ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/cumulus13)

[Support me on Patreon](https://www.patreon.com/cumulus13)
