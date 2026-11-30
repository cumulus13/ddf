# Architecture

## Layers

```mermaid
flowchart TB
    subgraph Bin["bin: ddf"]
        main["main.rs<br/>error → ❌ + exit code"] --> cli["cli.rs (clap)<br/>legacy flag normalisation"]
    end
    cli --> app
    subgraph Lib["lib: ddf"]
        app["app.rs<br/>wiring + server forwarding"] --> opts["options.rs<br/>Options → ordered Action plan"]
        app --> cmds["commands.rs<br/>App::run executes actions"]
        app --> server["server.rs"]
        cmds --> select["select.rs"]
        cmds --> compose["compose.rs<br/>ComposeFile + mutations"]
        cmds --> ports["ports.rs"]
        cmds --> dockerfile["dockerfile.rs"]
        cmds --> editor["editor.rs"]
        compose --> backup["backup.rs"]
        compose --> cache["cache.rs"]
        compose --> yaml["yaml.rs<br/>only serde_yaml user"]
        cmds --> ui["ui/: markup, highlight, prompt"]
        app --> config["config.rs"]
        server --> notify["notify.rs"]
        cmds --> clip["clipboard.rs"]
    end
```

Design rules:

* **One implementation per feature.** The Python code had parallel `usage()` methods and several entrypoint /
  port-listing implementations. `options.rs` turns flags into a plan once; `commands.rs` executes it.
* **The YAML library is isolated** in `yaml.rs`; everything else uses its small API.
* **Pure core, thin I/O.** Port parsing, glob matching, Dockerfile parsing, the action plan, the markup renderer,
  highlighter and INI parser are pure and unit-tested.
* **Std-only infrastructure** (clipboard, notifications, atomic writes, date math, base64, glob, markup). Only
  `clap`, `serde_json`, `serde_yaml`, `regex`, `sha2` (and optional `redis`) are dependencies.

## Dispatch

```mermaid
flowchart LR
    A[argv] --> N[normalize_args<br/>-vol → --volumes …] --> P[clap parse] --> O[Options]
    O --> S{server cmd?}
    S -- "--server-mode / -hc / --stop-server" --> SV[server]
    S -- no --> F{forwardable<br/>& not DDF_NO_FORWARD?}
    F -- "yes, server up or active" --> FW[forward to server]
    F -- no --> PL[Options::plan]
    PL --> L["[Action…]"] --> EX[App::exec each] --> RC[exit code = max]
```

## Edit-service flow

```mermaid
sequenceDiagram
    actor U as User
    participant A as App
    participant C as ComposeFile
    participant E as Editor
    participant B as BackupManager
    U->>A: ddf web -E
    A->>C: load_fresh() (never cached)
    A->>E: edit_text_validated(snippet)
    loop until valid or user declines
        E->>U: open editor on temp file
        U-->>E: save & close
        E->>E: parse YAML mapping
        alt invalid
            E->>U: ❌ message, re-open? (Y/n)
        end
    end
    A->>C: load_fresh() again (pick up concurrent edits)
    A->>C: replace_service(name, value)
    C->>B: create backup 💾
    C->>C: atomic_write (temp + rename)
    C->>C: invalidate cache
    A-->>U: ✅ Service updated
```

## Editor strategies

How "the user is done" is detected depends on the editor:

```mermaid
stateDiagram-v2
    [*] --> Classify
    Classify --> Terminal: vim, nvim, nano, micro, emacs, hx …
    Classify --> WaitFlag: code, subl, codium, zed (--wait) · mate (-w)
    Classify --> Monitor: notepad++ and similar GUI editors that return at once
    Classify --> Unknown: anything else (falls back to polling)
    Terminal --> Done: child exits (own terminal, or --detach window)
    WaitFlag --> Done: child exits
    Monitor --> Polling: poll file hash every 500 ms
    Unknown --> Polling
    Polling --> Settling: hash changed
    Settling --> Polling: changed again
    Settling --> Done: quiet for 3 s
    Polling --> Done: user presses Enter
    Polling --> Timeout: 10 min
    Timeout --> Done: reported, never kills the editor
```

## Port-conflict detection

```mermaid
flowchart LR
    Y[services mapping] --> SP[service_ports]
    SP --> HU[host_uses<br/>drop container-only ports]
    HU --> FC[find_conflicts<br/>proto equal ∧ ranges overlap ∧ IPs overlap]
    FC --> R["report / --json / exit 2"]
```

## 👤 Author

[Hadi Cahyadi](mailto:cumulus13@gmail.com)


[![Buy Me a Coffee](https://www.buymeacoffee.com/assets/img/custom_images/orange_img.png)](https://www.buymeacoffee.com/cumulus13)

[![Donate via Ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/cumulus13)

[Support me on Patreon](https://www.patreon.com/cumulus13)
