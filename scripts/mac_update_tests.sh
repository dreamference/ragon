#!/usr/bin/env bash
# The Mac update tests that need root, run in a true administrator session (gate row G18).
#
# `ragon-rs/src/mac_node_update.rs` has two tests that run the whole update and its rollback in
# temporary folders. Only as root do they make the engine files root-owned, as an update does; run by
# anyone else (CI) they give them to that user. A run counts only when an administrator of this Mac
# gives the rights during the run:
#   1. a terminal is attached and the account is in the `admin` group;
#   2. no saved permission grants the rights: the same command, asked without a prompt and without
#      the cached sudo credentials, must be refused (a NOPASSWD rule fails here);
#   3. sudo asks at the terminal, again without the cached credentials.
# A script that types a stored password into a terminal cannot be told from a person; do not write one.
#
# Usage: mac_update_tests.sh --test-bin FILE
#   FILE is the ragon-launcher library test binary, built on the Mac beforehand (`cargo test
#   --no-run` prints its path). Run this as the administrator, or as root through that
#   administrator's sudo.
#
# Output: `rights=`, `tests=` and `test_bin_sha256=` lines on success, never a login or host name;
# `refused=` or `failed=` with the reason otherwise.
# Exit: 0 both tests ran as root and passed; 1 a test failed; 2 usage; 3 the run does not count.
#
# Portable to macOS's /bin/bash 3.2, like the gate.
set -u

# Every external command is a variable, so a test can stand one in.
SUDO="${SUDO:-/usr/bin/sudo}"
ID="${ID:-/usr/bin/id}"
SHASUM="${SHASUM:-shasum -a 256}"
TTY_DEV="${TTY_DEV:-/dev/tty}"

TEST_UPDATE="a_real_update_stops_swaps_starts_and_leaves_the_node_on_the_new_release"
TEST_ROLLBACK="a_real_update_whose_new_daemon_is_not_healthy_is_rolled_back_to_the_old_release"

self="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"

# The part that runs as root. Its first line is the user it really runs as: the proof of the rights.
if [ "${1:-}" = "--root-stage" ] && [ $# -eq 2 ]; then
  uid="$("$ID" -u)"
  echo "root_stage_uid=$uid"
  [ "$uid" = "0" ] || exit 3
  exec "$2" --test-threads=1 "$TEST_UPDATE" "$TEST_ROLLBACK"
fi

usage() { echo "usage: mac_update_tests.sh --test-bin FILE" >&2; exit 2; }
refuse() { echo "refused=$1"; exit 3; }
failed() { echo "failed=$1"; exit 1; }

[ "${1:-}" = "--test-bin" ] && [ $# -eq 2 ] || usage
test_bin="$2"
case "$test_bin" in /*) ;; *) test_bin="$(pwd)/$test_bin" ;; esac
[ -f "$test_bin" ] && [ -x "$test_bin" ] || failed "the test binary is missing or not executable"

# Who gives the rights. A root shell alone names nobody, so it does not count.
uid="$("$ID" -u)"
admin=""
if [ "$uid" = "0" ]; then
  admin="${SUDO_USER:-}"
  if [ -z "$admin" ] || [ "$admin" = "root" ]; then
    refuse "a root shell does not say which administrator gave the rights; run it from an administrator's account"
  fi
  admin_uid="$("$ID" -u "$admin" 2>/dev/null)"
  groups="$("$ID" -Gn "$admin" 2>/dev/null)"
else
  admin_uid="$uid"
  groups="$("$ID" -Gn)"
fi
case "$admin_uid" in ''|0|*[!0-9]*) refuse "the administrator's account could not be read" ;; esac
case " $groups " in *" admin "*) ;; *) refuse "the account is not an administrator of this Mac (not in the admin group)" ;; esac
( : < "$TTY_DEV" ) 2>/dev/null || refuse "no terminal is attached, so no administrator can give the rights in this run"

# sudo as the administrator; from root, step back to that account first or sudo never asks.
as_admin_sudo() {
  if [ -n "$admin" ]; then "$SUDO" -u "$admin" "$SUDO" "$@"; else "$SUDO" "$@"; fi
}
unset SUDO_ASKPASS

out="$(mktemp "${TMPDIR:-/tmp}/mac-update-tests.XXXXXX")" || exit 2
trap 'rm -f "$out"' EXIT

# `sudo -k COMMAND` ignores the cached credentials; `-n` never prompts. What still runs was granted
# by a saved permission.
if as_admin_sudo -k -n /bin/bash "$self" --root-stage "$test_bin" > "$out" 2>&1 || grep -q '^root_stage_uid=' "$out"; then
  refuse "a saved permission grants administrator rights without asking (a NOPASSWD rule); remove it and give the rights at the terminal"
fi

as_admin_sudo -k -p "Mac update tests: administrator password: " /bin/bash "$self" --root-stage "$test_bin" > "$out" 2>&1
code=$?
[ "$(grep -m1 '^root_stage_uid=' "$out")" = "root_stage_uid=0" ] || refuse "administrator rights were not given at the terminal"
cat "$out"
[ "$code" -eq 0 ] || failed "the update tests failed (exit $code)"
# Both tests by name, and nothing else: a filter that matches no test also exits 0.
for name in "$TEST_UPDATE" "$TEST_ROLLBACK"; do
  grep -Eq "^test ([A-Za-z0-9_]+::)*$name \.\.\. ok\$" "$out" || failed "the test $name did not run and pass"
done
grep -q '^test result: ok\. 2 passed; 0 failed' "$out" || failed "the test binary did not report 2 passed, 0 failed"

sum="$($SHASUM "$test_bin" 2>/dev/null | awk '{print $1}')"
echo "test_bin_sha256=${sum:-unknown}"
echo "tests=2 passed as root"
echo "rights=given at the terminal in this run by an administrator (uid $admin_uid, admin group; no saved permission, cached credentials ignored)"
