#!/usr/bin/env bash
# Let the named programs, and nothing else on a CI runner, make a user namespace (tracker #4269).
# Each is tried, gets an AppArmor profile only if it is refused and none confines it, and the
# runner-wide rule is read back: anything but 1, or a failed read, ends the step. The rule is never set here.
# Usage: userns_profiles.sh bwrap|unshare...
set -euo pipefail
dir=${APPARMOR_DIR:-/etc/apparmor.d}
(($#)) || { echo "::error::userns_profiles.sh needs a program name"; exit 2; }
die() { echo "::error::$*" >&2; exit 1; }

# What the kernel says confines a program: "unconfined", or the profile and its mode. Profile files
# are not read for it: globs, variables, child profiles and rules make their text a poor witness.
# The program is held at its first output, on a full pipe, while its label is read.
label=
read_label() {
  local name=$1 held pid stat
  label=
  held=$(mktemp -d)
  mkfifo "$held/full"
  # The read/write bootstrap descriptor lets us open both ends without blocking.
  exec 3<>"$held/full"
  exec 4<"$held/full" 5>"$held/full"
  exec 3>&-
  rm -r "$held"
  timeout 5 head -c 65536 /dev/zero >&5 || die "cannot hold $name to read its AppArmor label"
  "$name" --help >&5 2>&1 4<&- 5>&- &
  pid=$!
  # Its own name and asleep: past exec, so the label is the program's and no longer this shell's.
  for ((i = 0; i < 100; i++)); do
    stat=$(head -n 1 "/proc/$pid/stat" 2>/dev/null) || break
    if [[ $stat == "$pid ($name) S "* ]]; then
      label=$(cat "/proc/$pid/attr/apparmor/current" 2>/dev/null) || label=
      break
    fi
    sleep 0.05
  done
  # With no reader, the held write fails even if the image profile refuses SIGTERM.
  exec 4<&- 5>&-
  kill "$pid" 2>/dev/null || true
  for ((i = 0; i < 100; i++)); do
    [[ -e /proc/$pid ]] || break
    sleep 0.05
  done
  ((i < 100)) || die "$name did not exit after its AppArmor label was read"
  wait "$pid" 2>/dev/null || true
  [[ -n $label ]] || die "cannot read which AppArmor profile confines $name"
}

for name; do
  case $name in
    bwrap) trial=(--ro-bind / / --dev /dev --proc /proc --unshare-net true) ;;
    unshare) trial=(-Urnm true) ;;
    *) echo "::error::userns_profiles.sh has no trial for $name"; exit 2 ;;
  esac
  read_label "$name"
  echo "$name: $label"
  if "$name" "${trial[@]}"; then continue; fi
  # A profile of the image's own stays the only one: a second would replace it, or attach neither.
  [[ $label == unconfined ]] || die "$name is refused a user namespace under the profile $label"
  own="$dir/ragon-$name"
  printf '%s\n' 'abi <abi/4.0>,' 'include <tunables/global>' "profile ragon-$name /usr/bin/$name flags=(unconfined) {" '  userns,' '}' |
    sudo tee "$own" > /dev/null
  sudo apparmor_parser -r "$own"
  read_label "$name"
  [[ $label == "ragon-$name (unconfined)" ]] || die "$name runs as $label, not under ragon-$name"
  "$name" "${trial[@]}"
done
rule="$(sysctl -n kernel.apparmor_restrict_unprivileged_userns)" && [ "$rule" = 1 ] ||
  { echo "::error::kernel.apparmor_restrict_unprivileged_userns is not 1 on this runner, or cannot be read"; exit 1; }
