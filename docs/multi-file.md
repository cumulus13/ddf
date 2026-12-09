# Multi-file projects

```
projects/
├── docker-compose.yml        include: [hadi/compose.yml]
├── logging.yml               services: syslog
└── hadi/compose.yml          include: [../logging.yml]   services: hadi
```

`ddf -c projects/docker-compose.yml -L` lists `hadi` **and** `syslog`, annotated with the file they come from.

## What is understood

| Feature | Behavior |
|---|---|
| `include: - path.yml` | relative to the *including* file; nested includes and cycles are handled |
| `include: - [a.yml, b.yml]`, `- path: [..]` | list and long syntax; `project_directory` sets the base for build contexts |
| directory include | `- ./dir` uses the compose file inside |
| remote includes (`git@`, `https://`, `oci://`) | **not followed**; a warning is printed |
| missing / broken included file | warning on stderr, the rest still loads |
| same service in two files | first one wins, warning |
| top-level `volumes`, `networks`, `configs`, `secrets` | merged across files |
| `extends: base` / `{file, service}` | resolved for ports, devices, volumes and hostnames (`-P`, scan, `-f`, ...) |
| `${VAR}`, `${VAR:-d}`, `${VAR-d}`, `${VAR:+x}`, `${VAR+x}`, `${VAR:?e}`, `$$` | process environment over the root's `.env` |
| anchors, `<<` merge, `x-*` fields, null services (`build:`) | supported |

```mermaid
flowchart TD
    R[root compose file] --> L{include?}
    L -- yes --> C[resolve path relative to this file<br/>interpolate ${VAR}]
    C --> K{exists, not seen, depth ≤ 16}
    K -- yes --> R2[load child] --> L
    K -- no --> W[warning]
    R --> M[merged services + origins]
    R2 --> M
    M --> E[effective services:<br/>extends + interpolation]
    E --> P[ports / scan / listings]
    M --> D[detail / edit / dockerfile]
```

## Where changes are written

Every service remembers its origin file. `-E`, `-sd`, `-dd`, `-rm` modify **that** file (with a backup).
`-rn` renames the service in its file and updates `depends_on`/`links`/`volumes_from` in *all* files of the
project. New services (`-n`) are added to the root file. Names must be unique across the whole project.

Relative build contexts of an included service are resolved against its own file (or `project_directory`).

## Editing preserves your YAML

DDF never re-serializes a file it edits. Every change (`-E`, `-n`, `-rn`, `-dd`, `-rm`, `-sd`) is a
**text edit of the affected service block only**; the rest of the file is kept byte-for-byte:

- anchors (`&x`), aliases (`*x`) and merge keys (`<<: *x`), including `x-*` extension fields
- comments, quoting style, blank lines, key order, CRLF line endings and a UTF-8 BOM
- `include:` and `extends:` entries

Every edit is re-parsed and **integrity-checked** before it is written: text outside `services:`, all top-level keys and every service not named by the operation must be unchanged, otherwise DDF aborts with "Safety check failed" and writes nothing. Invalid results abort too; invalid results abort and leave the file unchanged
(a backup is made first as well). `-E` shows the service exactly as written (aliases included).
`-dd` copies the text, so aliases stay aliases (a service's own anchor is not duplicated), and `-rn`
also updates `depends_on`, `links`, `volumes_from`, `network_mode`/`ipc`/`pid: service:x` and
same-file `extends`.

## Limitations

- A `services:` section or a service written in flow style (`web: {image: x}` is fine to read, but
  `-sd` and `-E` refuse to modify values written as `{...}` or `*alias` and tell you to edit by hand).
- `-sd` on a service whose `build` comes only from a `<<:` merge is refused rather than guessed.
