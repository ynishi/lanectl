# The Linux machine `xtask verify linux` runs the checks in: the toolchain the
# repository pins (rust-toolchain.toml) with clippy, git for the tests that make
# work trees, and an ordinary user. The checks never run as root, because some
# tests return early as root and would pass without testing anything.
#
# The name of the user and the two places below are given by `xtask` as build
# arguments (`crates/xtask/src/linux.rs`), so they are spelt only there.
FROM rust:1.95.0-slim-bookworm

ARG USER_NAME
ARG CARGO_DIR
ARG TARGET_DIR

RUN test -n "$USER_NAME" && test -n "$CARGO_DIR" && test -n "$TARGET_DIR" \
    && apt-get update \
    && apt-get install -y --no-install-recommends git procps \
    && rm -rf /var/lib/apt/lists/* \
    && rustup component add clippy rustfmt \
    && useradd --create-home --uid 1000 "$USER_NAME"

USER ${USER_NAME}
# The registry and the build output live in named volumes owned by this user;
# the toolchain itself stays where the image installed it. The build output's
# place is given to cargo as `--target-dir`, never as `CARGO_TARGET_DIR`: the
# tests run cargo in projects of their own, and an inherited variable would
# send those builds elsewhere (output_clock_fs then fails).
ENV CARGO_HOME=${CARGO_DIR}
RUN mkdir -p "$CARGO_DIR" "$TARGET_DIR"
WORKDIR /work
