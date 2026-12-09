---
id: "01a259f2-1ca7-7386-bd0c-573262703407"
key: "DEC-39"
rejected: ["The command and the daemon both writing the same store", "A Unix socket with token or origin checks"]
replaces: ["DEC-9"]
serves: ["REQ-7", "REQ-9"]
title: "One daemon per state directory serves the lanes over HTTP on 127.0.0.1, and the lane commands ask it; it keeps the line, the leases and the holds in memory"
---
This replaces DEC-9. The daemon still runs the guard, the health check and the reactions as loops of one process, one per state directory under a file lock, taken before it reads any state. It now also serves an HTTP API (axum) on 127.0.0.1 at a port the system picks, written to daemon.addr; the request and response types are the schema, served at /schema. There is no token and no origin check: the address is loopback and the user's own. acquire, run, release, heartbeat and wait are clients; with no daemon they exit 125 and say how to start it. The daemon keeps the line, the leases and the holds of clean and worktrees in memory, in the store it alone opens (DEC-41); holds are not kept in its files, and a client whose hold stream ends stops its removal. A run keeps its lease through its connection (an SSE stream) and comes back within a grace when the daemon restarts. Rejected: the command and the daemon writing one store, which DEC-9 chose because the store serialised the writers and a command had to work without a daemon; it needed a writer thread and busy retries of its own, and the server makes the daemon the one writer. A Unix socket with a token or origin checks adds machinery the loopback address does not need.
