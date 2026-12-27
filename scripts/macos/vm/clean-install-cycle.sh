#!/bin/bash
# clean-install-cycle.sh KIT NODE [NAME]: one whole client run in a throwaway macOS guest, on the guest's Mac.
#
# Clone, start, install the client kit with its own install.sh, start `ragon`, ask the node NODE one question,
# uninstall, wipe. Prints the seconds of each step and ends 0 only when every step passed; the guest is wiped
# either way (KEEP=1 leaves a failed one for the person who repairs it).
#
# KIT holds installer/install.sh and release/ (the signed release folder), as `stage_signed_release` in
# scripts/ci/client_install_container.py writes them: a kit of a branch has no release signature, so that
# function signs it with a key of its own and names the key in its copy of the installer.
# NODE is an address (http://HOST:8000): a guest behind NAT sees no node announcements.
set -u
here=$(cd "$(dirname "$0")" && pwd)
kit=${1:?usage: clean-install-cycle.sh KIT NODE [NAME]}
node=${2:?usage: clean-install-cycle.sh KIT NODE [NAME]}
name=${3:-cycle-$$}
guest=${MAC_GUEST:-$here/mac-guest}
want=$(sed 's/^v//' "$kit/release/VERSION") || exit 2
case $node in http://*) ;; *) echo "NODE is an address: http://HOST:8000" >&2; exit 2 ;; esac
case ${node#http://} in *[!A-Za-z0-9.:-]*) echo "not an address: $node" >&2; exit 2 ;; esac

out=$(mktemp -d /tmp/mac-guest-cycle.XXXXXX) || exit 1
done_flag=
made=
finish() {
  if [ -n "$made" ] && { [ -n "$done_flag" ] || [ -z "${KEEP:-}" ]; }; then "$guest" wipe "$name"; fi
  rm -rf "$out"
  [ -n "$done_flag" ] || { echo "CYCLE FAIL"; exit 1; }
}
trap finish EXIT
trap 'exit 1' TERM HUP INT

step() { # step LABEL COMMAND...: run, time and show; the first failure ends the run
  local label=$1 t0 rc
  shift
  t0=$(date +%s)
  "$@" >"$out/log" 2>&1
  rc=$?
  echo "step $label rc=$rc seconds=$(($(date +%s) - t0))"
  awk '{ print "    " $0 }' "$out/log" | tail -12
  [ $rc -eq 0 ] || exit 1
}
# Every command in the guest ends within STEP_LIMIT seconds (exit 142): `ragon` waits long for a node that is gone.
in_guest() { perl -e 'alarm shift; exec @ARGV or die' "${STEP_LIMIT:-300}" "$guest" ssh "$name" "set -o pipefail; export PATH=\"\$HOME/.local/bin:\$PATH\" DREAMFERENCE_VLLM_HOST=$node; $1"; }

t0=$(date +%s)
"$guest" start "$name" >"$out/start" 2>"$out/start.err"
rc=$?
[ -d "${MAC_GUEST_DIR:-$HOME/.mac-guest}/guests/$name" ] && made=1
[ $rc -eq 0 ] || { cat "$out/start.err" >&2; [ $rc -eq 75 ] && { trap - EXIT; rm -rf "$out"; exit 75; }; exit 1; }
echo "step start rc=0 seconds=$(($(date +%s) - t0))"
step clean in_guest 'sw_vers; test ! -e ~/.local/bin/ragon && test ! -e ~/.ragon && test ! -e /Applications/Ragon.app'
step copy "$guest" put "$name" "$kit/installer" "$kit/release" /Users/lume/
step install in_guest 'bash ~/installer/install.sh --role client --from ~/release'
step version in_guest "test \"\$(ragon --version)\" = 'ragon $want' && ragon --version"
step node in_guest "curl -fsS -m 20 $node/v1/models | cut -c1-300"
# The answer is computed, so an echo of the question is no answer.
step question in_guest 'cd "$(mktemp -d)" && ragon exec --skip-git-repo-check "What is 17 times 23? Reply with the number only." </dev/null 2>err | tee answer; tail -3 err >&2; grep -qw 391 answer'
step uninstall in_guest 'ragon uninstall --yes && test ! -e ~/.local/bin/ragon && test ! -e ~/.local/share/dreamference/ragon/bin/ragon'
step stop "$guest" stop "$name"
step wipe "$guest" wipe "$name"
made=
done_flag=1
echo "CYCLE PASS"
