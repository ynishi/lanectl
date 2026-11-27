//! Adapters: the ports of [`crate::app`] implemented with real I/O (files,
//! processes, git, the network, the clock).
//!
//! The outside world's formats and errors are translated here, at the edge,
//! so that nothing past this layer sees them. An adapter that grows large
//! moves to a crate of its own.
//!
//! The outside worlds lanectl meets are: the store (one SQLite database shared
//! by the command and the daemon), the process table and the resource probes
//! of each platform, the service manager that keeps the daemon running
//! (launchd, systemd), the lanes (local, ssh, CI runner, managed environment),
//! and the hooks through which a harness reports its sessions and workspaces.
