//! What a macOS machine needs for the isolated run, as a script for `sudo`.
//!
//! The machine tests are run as a user of their own that cannot see the
//! processes of other users (the user `_lanectl_e2e`, which cannot log in).
//! Making it needs root, so this module only prints the steps; a person runs
//! them: `cargo run -p xtask -- setup-macos | sudo sh`, and `--undo` prints the
//! steps that take them back. Nothing here runs sudo.
//!
//! The program `run` that the user is allowed to start is written here too
//! ([`RUN_SCRIPT`]), so the one that is installed can be compared with the one
//! of this repository: a `run` that differs is a setup that is out of date.

/// The one spelling of [`BASE_DIR`], as a macro so that [`RUN_SCRIPT`] can be
/// put together from it with `concat!` and stay a constant.
macro_rules! base_dir {
    () => {
        "/Users/Shared/lanectl-e2e"
    };
}

/// The directory the run files are made in. It is owned by the person who ran
/// the setup, and the programs of one run are copied into a directory under it.
pub const BASE_DIR: &str = base_dir!();

/// The user the machine tests run as.
pub const USER: &str = "_lanectl_e2e";

/// The program the user is allowed to start, with the directory of a run as its
/// argument. It does not know the names of the variables: it exports every
/// `KEY=VALUE` line of `<dir>/env` and starts every program in `<dir>/tests`,
/// so the names stay in the types that spell them
/// (`lanectl_test_support::isolation`).
pub const RUN_SCRIPT: &str = concat!(
    r##"#!/bin/sh
# Installed by `xtask setup-macos`. Runs the machine tests of one run as the
# user that cannot see the processes of other users.
set -eu

base=""##,
    base_dir!(),
    r##""
dir="${1:?usage: run <dir>}"
case "$dir" in
    "$base"/*) ;;
    *) echo "run: $dir is not under $base" >&2; exit 2 ;;
esac
case "$dir" in
    *..*) echo "run: $dir has .." >&2; exit 2 ;;
esac
[ -r "$dir/env" ] || { echo "run: $dir/env cannot be read" >&2; exit 2; }

while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
        '' | '#'*) continue ;;
        *=*) export "$line" ;;
        *) echo "run: not KEY=VALUE: $line" >&2; exit 2 ;;
    esac
done < "$dir/env"

# The tests make their own directories under the system's temporary one.
TMPDIR=/tmp
export TMPDIR
cd "$dir"

ran=0
status=0
for program in "$dir"/tests/*; do
    [ -f "$program" ] && [ -x "$program" ] || continue
    ran=$((ran + 1))
    "$program" || status=1
done
[ "$ran" -gt 0 ] || { echo "run: no test program in $dir/tests" >&2; exit 3; }
exit "$status"
"##
);

/// The steps that set the machine up, for `sh`, run as root by `sudo` from the
/// user who will run the verification.
pub fn setup_script() -> String {
    format!(
        r##"#!/bin/sh
# Made by `cargo run -p xtask -- setup-macos`. Run it as `sudo sh`, from your own user.
# `setup-macos --undo` makes the steps that take it back.
set -eu

base={BASE_DIR}
user={USER}
owner="${{SUDO_USER:-}}"

[ "$(id -u)" -eq 0 ] || {{ echo "setup: run this with sudo" >&2; exit 1; }}
{{ [ -n "$owner" ] && [ "$owner" != root ]; }} || {{ echo "setup: run this with sudo from your own user" >&2; exit 1; }}

# The user: no login, no home, hidden. Its id is the first free one from 300.
if ! dscl . -read "/Users/$user" >/dev/null 2>&1; then
    uid=300
    while [ "$(dscl . -list /Users UniqueID | awk -v id="$uid" '$2 == id' | wc -l)" -gt 0 ] ||
        [ "$(dscl . -list /Groups PrimaryGroupID | awk -v id="$uid" '$2 == id' | wc -l)" -gt 0 ]; do
        uid=$((uid + 1))
    done
    [ "$uid" -lt 400 ] || {{ echo "setup: no free id below 400" >&2; exit 1; }}
    dscl . -create "/Groups/$user"
    dscl . -create "/Groups/$user" PrimaryGroupID "$uid"
    dscl . -create "/Users/$user"
    dscl . -create "/Users/$user" UserShell /usr/bin/false
    dscl . -create "/Users/$user" RealName "lanectl e2e"
    dscl . -create "/Users/$user" UniqueID "$uid"
    dscl . -create "/Users/$user" PrimaryGroupID "$uid"
    dscl . -create "/Users/$user" NFSHomeDirectory /var/empty
    dscl . -create "/Users/$user" IsHidden 1
fi

# The directory of the runs: yours, readable by the user.
mkdir -p "$base"
chown "$owner" "$base"
chmod 0755 "$base"

# `run`: root's, and nobody else can write it.
tmp="$base/.run.$$"
cat > "$tmp" <<'LANECTL_RUN_EOF'
{RUN_SCRIPT}LANECTL_RUN_EOF
chown root:wheel "$tmp"
chmod 0755 "$tmp"
mv -f "$tmp" "$base/run"

# sudoers: you may start `run`, and only that, as the user, without a password.
rule="$owner ALL=($user) NOPASSWD: $base/run"
sudoers_tmp="$(mktemp)"
printf '%s\n' "$rule" > "$sudoers_tmp"
visudo -cf "$sudoers_tmp" >/dev/null
chown root:wheel "$sudoers_tmp"
chmod 0440 "$sudoers_tmp"
mv -f "$sudoers_tmp" /etc/sudoers.d/lanectl-e2e

echo "setup: done ($user, $base/run, /etc/sudoers.d/lanectl-e2e)"
"##
    )
}

/// The steps that take the setup back.
pub fn undo_script() -> String {
    format!(
        r##"#!/bin/sh
# Made by `cargo run -p xtask -- setup-macos --undo`. Run it as `sudo sh`.
set -eu

base={BASE_DIR}
user={USER}

[ "$(id -u)" -eq 0 ] || {{ echo "undo: run this with sudo" >&2; exit 1; }}

rm -f /etc/sudoers.d/lanectl-e2e
rm -rf -- "$base"
if dscl . -read "/Users/$user" >/dev/null 2>&1; then
    dscl . -delete "/Users/$user"
fi
if dscl . -read "/Groups/$user" >/dev/null 2>&1; then
    dscl . -delete "/Groups/$user"
fi

echo "undo: done"
"##
    )
}

/// What `setup-macos` prints.
pub fn script(undo: bool) -> String {
    if undo { undo_script() } else { setup_script() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setup_installs_the_run_script_exactly_once_between_its_heredoc_lines() {
        let script = setup_script();
        let body = format!("<<'LANECTL_RUN_EOF'\n{RUN_SCRIPT}LANECTL_RUN_EOF\n");
        assert_eq!(script.matches(&body).count(), 1, "{script}");
        assert!(!RUN_SCRIPT.contains("LANECTL_RUN_EOF"));
    }

    #[test]
    fn the_setup_allows_only_the_run_program_as_the_user_without_a_password() {
        let script = setup_script();
        assert!(script.contains("NOPASSWD: $base/run\""), "{script}");
        assert!(script.contains("base=/Users/Shared/lanectl-e2e\n"));
        assert!(script.contains("user=_lanectl_e2e\n"));
        assert!(script.contains("visudo -cf"));
    }

    #[test]
    fn the_setup_needs_root_and_a_user_who_ran_sudo() {
        let script = setup_script();
        assert!(script.contains("SUDO_USER"));
        assert!(script.contains("run this with sudo"));
    }

    #[test]
    fn the_undo_removes_what_the_setup_makes() {
        let undo = undo_script();
        for part in [
            "/etc/sudoers.d/lanectl-e2e",
            "rm -rf -- \"$base\"",
            "dscl . -delete \"/Users/$user\"",
            "dscl . -delete \"/Groups/$user\"",
        ] {
            assert!(undo.contains(part), "{part}: {undo}");
        }
    }

    #[test]
    fn the_flag_chooses_the_script() {
        assert_eq!(script(false), setup_script());
        assert_eq!(script(true), undo_script());
    }

    #[test]
    fn run_does_not_know_the_names_of_the_variables() {
        for name in [
            "E2E_ISOLATION",
            "E2E_CANARY_EXPECT",
            "E2E_FOREIGN_MARKER",
            "E2E_LANECTL_BIN",
        ] {
            assert!(!RUN_SCRIPT.contains(name), "{name}");
        }
    }

    #[test]
    fn run_only_works_under_the_base_directory() {
        assert!(RUN_SCRIPT.contains(&format!("base=\"{BASE_DIR}\"\n")));
        assert!(RUN_SCRIPT.contains("\"$base\"/*) ;;"));
    }
}
