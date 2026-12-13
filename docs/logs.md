# Smart logs (`-g`)

```console
$ ddf web -g                    # last 100 lines of 'web', classified and colored
$ ddf -g -w --level warn        # follow everything, hide below WARN
$ ddf db -g -t 500 --grep timeout --since 1h
$ ddf -g --logs-file app.log    # or:  kubectl logs x | ddf -g --logs-file -
$ ddf web -g --json             # one JSON object per line (container, level, kind, time, message)
```

DDF does **not** look for the word "error". A line is judged by its *structure*, from the most to the least
reliable signal; the first layer that decides wins:

```mermaid
flowchart TD
    L[log line] --> A[strip ANSI, \r rewrites, compose prefix]
    A --> J{JSON object?}
    J -- yes --> JL[level / severity / lvl, pino 10-60, syslog numbers]
    J -- no --> T[split timestamp]
    T --> P{level token in the level position?}
    P -- yes --> PL["ERROR, [error], ERROR:root:, E1213, &lt;3&gt;, npm ERR!, LOG:, redis * # -"]
    P -- no --> F{logfmt key=value?}
    F -- yes --> FL[level=...]
    F -- no --> S{semantics}
    S --> S1[stack trace / exception line]
    S --> S2[HTTP access log: 5xx error, 4xx warn]
    S --> S3[exited with code N, OOM, segfault]
    S --> S4[install / build progress: never an error]
    S --> S5[start / stop lifecycle]
    S --> S6[strong failure phrase: suspect]
    S --> S7[indented line after WARN+ entry: continuation]
    S --> N[unclassified: printed plainly]
```

## Why "error" in a message is not an error

| Line | Result |
|---|---|
| `Installing error-ex@1.3.2` | 📦 install progress |
| `Collecting py-error==1.0` / `Setting up libssl-dev` | 📦 install progress |
| `Successfully installed error-handler-1.0` | ✅ success |
| `10.0.0.1 "GET /error.log HTTP/1.1" 200 12` | 🌐 200, info |
| `level=info msg="no errors found"` | ℹ️ INF (the `level` field decides) |
| `{"level":"info","msg":"error handler registered"}` | ℹ️ INF |
| `0 errors, 0 warnings`, `ErrorBoundary rendered` | plain |
| `2026-12-13 05:06:01 ERROR [main] c.f.Bar - boom` | ❌ ERR |
| `10.0.0.1 "POST /api HTTP/1.1" 502 12` | 🌐 502, error |
| `npm WARN deprecated error-ex` | ⚠️ WRN |

A level word counts only **in the level position**: right after the timestamp and a few metadata tokens
(`[main]`, `[pid 1]`, `c.f.Bar -`). The first ordinary word ends the search.

## Emoji and colors

| | |
|---|---|
| 🔥 FTL `panic`, OOM | ❌ ERR | ⚠️ WRN | 📢 NTC | ℹ️ INF | 🐞 DBG | 🔬 TRC |
| 🌐 HTTP (status colored: 2xx green, 3xx cyan, 4xx yellow, 5xx red) | 🚀 start | 🛑 stop | 📦 install | ✅ success | 💥 exit/crash | 🟠 suspect |

* **Suspect** (🟠): the line looks like a failure (`...: connection refused`, `: permission denied`,
  `command not found`) but has no level marker. DDF shows it, but does not claim it is an ERROR; it counts as WARN
  for `--level`.
* **Continuation** (`↳`): stack frames, `Caused by:`, `... 12 more`, `DETAIL:`/`HINT:` and indented lines after a
  WARN+ entry take the level of their entry and are shown or hidden with it (`--level`, `--grep`).
* Containers get a stable color each; URLs, `key=value`, IPs and durations/sizes are highlighted.

## Limits (honest)

Heuristics, not a parser for every program. Unusual formats stay *unclassified* (plain) rather than being
guessed wrong; a custom app format with a level in an unusual place is not recognised until it is added.
Send a sample line and it becomes a test. A real error that has no level marker and does not match a strong
failure phrase is printed plainly.

`--grep` matches single lines (continuations follow their entry). `--level` treats unclassified lines as INFO.
