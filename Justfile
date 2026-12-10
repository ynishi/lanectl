# `check-all` is the definition of green: every gate verified on this work tree,
# and every one of them passed. CI verifies the same gates and adds them up with the
# same `xtask green`. What each gate runs, and the commit of whyshelf the books
# are checked with, are in crates/xtask; a recipe here only calls it, so a gate
# added there is picked up here and in CI without a second edit.

set shell := ["bash", "-euo", "pipefail", "-c"]

default:
    @just --list

# What a change owes on this Mac before it is handed over: the common gate and
# the macos gate. The linux gate (a Docker image and two volumes) is left to CI,
# so a local check builds nothing for Linux. `check-all` is every gate, then green.
check:
    cargo run -p xtask --locked -- verify common
    cargo run -p xtask --locked -- verify macos

# Every gate, the linux one in Docker included, then green: what CI adds up.
check-all:
    cargo run -p xtask --locked -- check

# One gate: common (fmt, rustdoc, deny, books), macos or linux. Writes
# target/verify/<gate>.json; `just check` is the gates added up.
verify gate:
    cargo run -p xtask --locked -- verify {{gate}}

# The tests that give the same result wherever they run (all but the machine
# tests, which `verify` runs in an isolation). Extra arguments go to cargo test.
rust-test *args:
    cargo run -p xtask --locked -- test-hermetic {{args}}

# One worktree per issue, cut from a freshly fetched origin/main.
worktree-new type slug:
    git fetch origin
    git worktree add .worktrees/{{slug}} -b {{type}}/{{slug}} origin/main
    cd .worktrees/{{slug}} && just branch-check

# Refuses main, and a branch that does not contain origin/main.
branch-check:
    #!/usr/bin/env bash
    set -euo pipefail
    branch="$(git rev-parse --abbrev-ref HEAD)"
    if [ "$branch" = "main" ]; then
        echo "branch-check: on main; cut a branch with 'just worktree-new'" >&2
        exit 1
    fi
    if git rev-parse --verify --quiet origin/main >/dev/null; then
        git merge-base --is-ancestor origin/main HEAD || {
            echo "branch-check: $branch does not contain origin/main; rebase or recut" >&2
            exit 1
        }
    fi
    echo "branch-check: $branch ok"

# Commit messages on this branch carry no AI attribution (CONTRIBUTING.md).
commit-msg-check:
    #!/usr/bin/env bash
    set -euo pipefail
    range="origin/main..HEAD"
    git rev-parse --verify --quiet origin/main >/dev/null || range="HEAD"
    if git log --format=%B "$range" | grep -inE '^(co-authored-by|signed-off-by):|generated with'; then
        echo "commit-msg-check: attribution lines found in $range" >&2
        exit 1
    fi
    echo "commit-msg-check: $range ok"

# The gate before a hand-over: run it after the last commit, over the tree
# that is actually handed over.
pre-push: branch-check commit-msg-check check
