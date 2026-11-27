# lanectl

Build/Test lane manager for local coding agents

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
