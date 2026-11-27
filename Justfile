
# `check` is the definition of green. CI runs it and nothing else, so a gate
# added here is picked up there without a second edit.

set shell := ["bash", "-euo", "pipefail", "-c"]

default:
    @just --list

# The commit of whyshelf the books are checked with. CI installs this one, and
# CONTRIBUTING.md says how to install it by hand.
whyshelf_rev := "7affda7a74d0d8ce6ce0e0b61374369533051e04"

# The whyshelf binary: env `WHYSHELF` if set, else the one `cargo install`
# puts in the install root's bin, the same root `cargo install --list` reads.
whyshelf := env("WHYSHELF", `echo "${CARGO_INSTALL_ROOT:-${CARGO_HOME:-$HOME/.cargo}}/bin/whyshelf"`)

# Everything a change owes before it is handed over.
check: rust-fmt-check rust-clippy rust-test rust-doc deny books

rust-fmt-check:
    cargo fmt --all -- --check

rust-clippy:
    cargo clippy --workspace --all-targets -- -D warnings

rust-test:
    cargo test --workspace

# The rustdoc is the documentation, so a warning in it (a broken link) fails.
# The old docs go first: whyshelf reads the built docs, and a leftover page of
# an item since removed would read as there.
rust-doc:
    cargo clean --doc
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps

deny:
    cargo deny check

# The books (books/, declared in .whyshelf/books.toml) are well formed and no
# approved document is stale. Pending documents are not a failure. The version
# check is skipped when WHYSHELF is set: the binary named there is used as it is.
books: rust-doc
    #!/usr/bin/env bash
    set -euo pipefail
    if [ -z "${WHYSHELF:-}" ]; then
        cargo install --list | grep -E '^whyshelf-cli ' | grep -q '{{whyshelf_rev}}' || {
            echo "books: whyshelf-cli at {{whyshelf_rev}} is not installed (CONTRIBUTING.md, Working with the books)" >&2
            exit 1
        }
    fi
    '{{whyshelf}}' check
    '{{whyshelf}}' fmt --check
    '{{whyshelf}}' stale --exit-code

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

