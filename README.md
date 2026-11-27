# lanectl

Build/Test lane manager for local coding agents

## Use

Install the command from a checkout:

```sh
cargo install --path crates/lanectl --locked
```

Put `lanectl run --` in front of a heavy build or test command. It waits for a
slot, runs the command and gives the slot back; the output and the exit code
are the command's own.

```sh
lanectl run -- cargo test --workspace
lanectl status          # who holds a slot, who waits and why
```

One build runs at a time by default. No settings file is needed.

`lanectl --help` is written to be enough for a coding agent by itself: how to
wrap a command, what each exit code means, and what to do when a wait runs out.
`lanectl config show --help` says where the settings file is and how to write
it. The crate documentation (`cargo doc --open`) has the rest.

### Telling an agent to use it

Add this to the instructions the agent reads (`AGENTS.md`, `CLAUDE.md`):

```markdown
Run every build and test command through lanectl, so that agents on this
machine take turns: `lanectl run -- <command>`. Never start a build or a test
run without it. The exit code is the command's own; 124 means no slot came free
in time and the command did not run (see `lanectl status`, try again later).
Read `lanectl --help` once before the first use.
```

## Crates

| crate | role |
|---|---|
| `lanectl` | Umbrella: the name users depend on and the `lanectl` command (`cargo install lanectl`). Re-exports the core; the command and what only it needs are behind the default `cli` feature, so a library user writes `default-features = false`. |
| `lanectl-core` | Core (SDK): `domain` (pure rules and types), `app` (use cases and their ports), `infra` (adapters with real I/O). |

A server that someone hosts for others becomes a crate of its own,
`lanectl-server`, with its own binary, when it is needed.

The layer rules are in `arch-lint.toml` and run with `cargo test`. A crate or layer
that does not fit the project is deleted, together with its `arch-lint.toml` scope.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
