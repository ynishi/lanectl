---
id: "01a21b0c-8372-7614-bb2c-d623eeabb38b"
key: "DEC-6"
rejected: ["A synchronous program that calls SQLite directly", "Call SQLite through the runtime's blocking pool for each query", "A JSON file with a file lock"]
serves: ["REQ-6", "REQ-1"]
title: "The store is a port that runs a transaction; SQLite lives on a thread of its own behind an async handle"
---
The use cases reach the state through a port declared by the application layer. The port does not offer single queries; it runs a transaction: a use case hands it a function that reads the queue and the leases, decides with the domain, and writes the result, and the port runs that function as one transaction. Another store implements the same port, and the rules above it do not change.

The SQLite store keeps its connection on one dedicated thread. Callers hold a handle that can be cloned; requests go to the thread over a bounded channel and each answer comes back on its own channel. A request whose caller has gone before it started is dropped; a transaction that has started runs to its commit. A separate driver owns the thread and joins it on shutdown. A transaction that may write begins as a write transaction, so it never has to upgrade from a read and fail; the database is in WAL mode; a busy database is an error of its own kind, and each use case says what it does with it (a poll for a slot tries again, a heartbeat tries again at its next turn). The schema is created by migration files only. Opening the store (switching to WAL and running the migrations) happens under an operating-system lock on a file beside the database, so only one process at a time opens it: two processes opening a new database at once would otherwise both try to create the tables. Errors name the operation that failed (open, migrate, begin, query, commit) and keep their source.

lanectl runs on the tokio runtime, and nothing above the store blocks on it.

A synchronous program was rejected: the daemon and the lanes on other machines wait on many things at once, and adding a runtime later would rewrite every use case. The blocking pool for each query was rejected: a connection is state that lives on, and a transaction must stay on one thread from its beginning to its end. A JSON file with a lock was rejected: the tool before lanectl had one, with no limit on the wait for the lock and a state that could not be written when the disk was full.
