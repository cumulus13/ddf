# Server mode

Terminal editors need a terminal. When `ddf` is launched from a hotkey, IDE task or remote tool there may be
none. Server mode runs a small background process that executes editing commands for you.

```mermaid
sequenceDiagram
    participant C as ddf (client)
    participant S as ddf --server-mode
    participant W as child: ddf --detach
    participant N as Notifier
    C->>S: health? (127.0.0.1:9876)
    alt not running and [server] active=true
        C->>S: spawn `ddf --server-mode`, wait ≤ 5 s
    end
    C->>S: {"token":…,"cmd":"run","args":[…],"cwd":…}
    S->>S: constant-time token check
    S->>W: spawn, env DDF_NO_FORWARD=1, cwd
    W-->>S: exit code + last output line
    S->>N: desktop / Growl notification
    S-->>C: {"ok":true,"code":0,"message":…}
```

* **Forwarded commands:** `-e -E -ed -ef -n -rm -rn -dd -cs -cd -sd` (everything that edits or mutates).
  Read-only commands always run locally.
* `ddf --health-check` (`-hc`), `ddf --stop-server`.
* `DDF_NO_FORWARD=1` prevents a child from forwarding again (no loops).

## Protocol

One JSON object per line, one request/response per TCP connection, max 64 KiB:

```json
{"token":"…","cmd":"run|health|shutdown","args":["-E","web"],"cwd":"/proj"}
{"ok":true,"code":0,"message":"…"}
```

## Security model

* Binds to **loopback only** by default. Do not expose the port.
* Set `DDF_SERVER_TOKEN`; `ddf` warns at start-up when none is configured, because without it **any local
  process can make the server run ddf commands** as your user.
* `run` executes only `ddf` itself (the current executable) with the supplied arguments — no shell, no
  arbitrary commands.

## Notifications

| Platform | Mechanism |
|---|---|
| Linux | `notify-send` |
| macOS | `osascript` |
| Windows | PowerShell toast |
| Anywhere | Growl/GNTP over TCP (`[notify] growl = true`, on by default) |
