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

## Limitation

Saving re-serializes the YAML file that was changed, so **comments and custom formatting in that file are
not preserved** (a backup of the original is always made first).
