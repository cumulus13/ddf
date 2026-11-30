# Security policy

Report vulnerabilities privately via GitHub *Security → Report a vulnerability* (or email the maintainer).
Please do not open public issues for security problems. You will get an acknowledgement within a few days.

Design notes: `unsafe` is forbidden; server mode binds to loopback, requires a token when configured and only
ever runs `ddf` itself; secrets are read from the environment, never written to disk or logs; all writes are
atomic with a backup. Dependencies are audited weekly (cargo-audit, cargo-deny).
