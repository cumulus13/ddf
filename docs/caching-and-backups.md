# Caching and backups

## Rule of thumb

* **Reads** may use the parse cache.
* **Mutations always re-read the file from disk** (`ComposeFile::load_fresh`) — a stale cache can never cause
  lost edits.

## Cache lookup

```mermaid
flowchart TD
    A[read compose file bytes] --> H[key = doc:SHA-256 of bytes]
    H --> B{cache enabled?}
    B -- no --> P[parse YAML]
    B -- yes --> G{get key}
    G -- "hit, not expired" --> V[use JSON → YAML value]
    G -- "miss / expired / corrupt" --> P
    P --> S[store JSON + exp]
    S --> V
```

The key is a content hash, so an edited file can never hit an old entry; `save()` additionally invalidates
all `doc:` entries. Backends: `file` (default, one JSON per key; expiry inside the envelope), `redis`
(feature `redis-cache`; errors degrade to "cache disabled", never to failure), `none`.
`--cache-flush` clears the active backend.

## Backup lifecycle

```mermaid
stateDiagram-v2
    [*] --> Mutating: edit / rename / duplicate / remove / set-dockerfile / new
    Mutating --> BackupCreated: 💾 copy to backup dir (UTC timestamp, operation, context)
    BackupCreated --> Written: atomic write (temp file + rename)
    Written --> Pruned: keep newest N per file
    Pruned --> [*]
    [*] --> Restoring: --restore
    Restoring --> SafetyBackup: current file backed up first
    SafetyBackup --> Replaced
    Replaced --> [*]
```

Backup names are `<file>.<operation>[.<context>].<YYYYmmdd_HHMMSS>.backup` (UTC), e.g.
`docker-compose.yml.rename-service.api_-_backend.20261130_072501.backup`; list them with `ddf --backups`.
Atomic writes mean a crash or full disk never leaves a half-written compose file.

## 👤 Author

[Hadi Cahyadi](mailto:cumulus13@gmail.com)


[![Buy Me a Coffee](https://www.buymeacoffee.com/assets/img/custom_images/orange_img.png)](https://www.buymeacoffee.com/cumulus13)

[![Donate via Ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/cumulus13)

[Support me on Patreon](https://www.patreon.com/cumulus13)
