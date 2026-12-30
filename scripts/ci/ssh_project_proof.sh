#!/usr/bin/env bash
# The desktop's SSH project against a real `ragon` and a real sshd (tracker #996).
# Usage: scripts/ci/ssh_project_proof.sh RAGON   (after `npm ci` in desktop/electron)
#
# The test logs in over SSH as the account that runs it, and that account's home must be a throwaway
# one. bubblewrap gives it one, with no network, its own process namespace and its own /etc/passwd:
# nothing here can reach the real home, a real sshd or another process. A skip is a failure.
set -euo pipefail
ragon=$(realpath "${1:?Usage: ssh_project_proof.sh RAGON}")
test -x "$ragon"
node=$(realpath "$(command -v node)")
test -x "$node"
root=$(cd "$(dirname "$0")/../.." && pwd -P)
scratch=$(mktemp -d "${RUNNER_TEMP:-$HOME}/ssh-project.XXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
home=/mnt/ssh-project
bin="$home/.proof-bin"
mkdir -p "$scratch/home/.proof-bin" "$scratch/tmp"
printf 'fixture:x:%s:%s::%s:/bin/sh\n' "$(id -u)" "$(id -g)" "$home" > "$scratch/passwd"
printf 'fixture:x:%s:\n' "$(id -g)" > "$scratch/group"
printf 'export PATH=/usr/bin:/bin\n' > "$scratch/profile"
printf '127.0.0.1 localhost\n::1 localhost\n' > "$scratch/hosts"
bwrap --unshare-all --die-with-parent --clearenv --ro-bind / / --proc /proc --dev /dev \
  --tmpfs /mnt --bind "$scratch/home" "$home" --bind "$scratch/tmp" /tmp --tmpfs /run --dir /run/sshd \
  --bind "$root/desktop/electron" "$root/desktop/electron" \
  --ro-bind "$node" "$bin/node" --ro-bind "$ragon" "$bin/ragon" \
  --ro-bind "$scratch/passwd" /etc/passwd --ro-bind "$scratch/group" /etc/group \
  --ro-bind "$scratch/profile" /etc/profile --ro-bind "$scratch/hosts" /etc/hosts \
  --setenv PATH "$bin:$PATH" --setenv HOME "$home" --setenv USER fixture --setenv RAGON_REQUIRE_REAL 1 \
  --setenv RAGON_SSH_PROOF_HOME "$home" --setenv RAGON_SSH_PROOF_BIN "$bin/ragon" \
  --chdir "$root/desktop/electron" ./node_modules/.bin/vitest run src/ssh-project.real.test.ts
