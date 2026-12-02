//! The tests of lanectl that need an isolated machine, and nothing else.
//!
//! ```text
//!   lanectl-machine-tests (dev) ──> lanectl-test-support   the sandbox, the fence, the isolation
//!                               ──> lanectl-core           the platform a failure message names
//! ```
//!
//! A test is a machine test when its result depends on the processes of the
//! machine it runs on and a marker or a fence cannot keep them out: the guard
//! that enforces, and the sweep that runs only when no build runs anywhere,
//! count every process of the machine. Such a test is here, in `tests/`, and
//! every other test stays where it is, so a plain `cargo test` of the
//! workspace excludes this package. These tests are run only through
//! `just verify <platform>`, which gives them an environment in which the
//! processes of other users are not seen and says so in the variables that
//! the `isolation` module of `lanectl-test-support` reads.
//!
//! # Invariants
//!
//! - Every test that is not the canary begins with `Isolation::from_env()`, so
//!   it fails, and never passes, when it is run outside the isolation. The
//!   canary reads `CanaryExpect::from_env()` instead, because its `Visible`
//!   direction is run outside the isolation on purpose.
//! - The package has no code of its own: the library is empty, and no product
//!   crate depends on it. The dependencies are the dependencies of the tests,
//!   so they are development dependencies.
