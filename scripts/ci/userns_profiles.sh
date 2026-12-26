#!/usr/bin/env bash
# Let the named programs, and nothing else on a CI runner, make a user namespace (tracker #4269).
# Each gets an AppArmor profile, is tried, and the runner-wide rule is read back: anything but 1, or
# a failed read, ends the step. The rule is never set here.
# Usage: userns_profiles.sh bwrap|unshare...
set -euo pipefail
dir=${APPARMOR_DIR:-/etc/apparmor.d}
(($#)) || { echo "::error::userns_profiles.sh needs a program name"; exit 2; }
for name; do
  case $name in
    bwrap) trial=(--ro-bind / / --dev /dev --proc /proc --unshare-net true) ;;
    unshare) trial=(-Urnm true) ;;
    *) echo "::error::userns_profiles.sh has no trial for $name"; exit 2 ;;
  esac
  own="$dir/ragon-$name"
  # A runner image may bring a profile for the program (Ubuntu 26.04 does for bwrap). AppArmor
  # attaches neither of two profiles for one path, so none is added then; the trial still has to pass.
  if ! grep -d skip -sHE "^[[:space:]]*(profile[[:space:]]+[^[:space:]]+[[:space:]]+)?/usr/bin/$name([[:space:]]|\$)" "$dir"/* |
    grep -v "^$own:" > /dev/null; then
    printf '%s\n' 'abi <abi/4.0>,' 'include <tunables/global>' "profile ragon-$name /usr/bin/$name flags=(unconfined) {" '  userns,' '}' |
      sudo tee "$own" > /dev/null
    sudo apparmor_parser -r "$own"
  fi
  "$name" "${trial[@]}"
done
rule="$(sysctl -n kernel.apparmor_restrict_unprivileged_userns)" && [ "$rule" = 1 ] ||
  { echo "::error::kernel.apparmor_restrict_unprivileged_userns is not 1 on this runner, or cannot be read"; exit 1; }
