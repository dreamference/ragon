"""The relay service of a box set up before the product's rename.

A setup of October 2026 left the relay under the product's former name: its service, its folder and
its account. The product never moves it: whoever runs the box does that by hand, and the way back
needs the old files. So every change of the box looks first, and refuses when the relay still runs
there or a move is not finished. The code does not know the former name: it knows the service by
the unit and the MANIFEST that setup wrote, so a relay the box's owner installed is never taken for
it.
"""

import re
from collections.abc import Mapping
from typing import Final


class RemoteFormerRelay:
    """The shell texts that find the former service and the sentences about it.

    The Rust node has the same texts (`ragon-rs/remote-node/src/former_relay.rs`); the fixtures of
    its tests hold both to one wording.
    """

    HAPROXY: Final[str] = "haproxy"
    RELAY: Final[str] = "relay"
    RUNS: Final[str] = "active"
    REFUSED_MARK: Final[str] = "ragon-box-refused"
    ASK: Final[str] = "Ask whoever runs the relay box"
    # Prints each former service whose unit and MANIFEST are wholly those of that setup.
    FIND: Final[str] = r"""former_relays() {
  wanted='#
[Unit]
Description=
After=network-online.target
Wants=network-online.target

[Service]
User=@
EnvironmentFile=/opt/@/relay.env
ExecStart=/opt/@/netbird-relay
  --listen-address :33080
  --exposed-address @
  --tls-cert-file /opt/@/relay.crt
  --tls-key-file /opt/@/relay.key
  --enable-stun
  --stun-ports 3478
  --health-listen-address 127.0.0.1:9000
Restart=always
RestartSec=5
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes

[Install]
WantedBy=multi-user.target'
  for unit in /etc/systemd/system/*.service; do
    name=${unit##*/}
    name=${name%.service}
    record=/opt/$name/MANIFEST
    case $name in ragon-relay|*[!a-z0-9-]*) continue;; esac
    [ -f "$unit" ] && [ ! -L "$unit" ] && [ -f "$record" ] || continue
    grep -qxE 'haproxy=(installed|present)' "$record" || continue
    if grep -qvxE 'haproxy=(installed|present)|firewall=(ufw|firewalld)' "$record"; then continue; fi
    seen=$(sed -e '1s/^# Written by `[a-z]*-admin remote setup` on the [A-Za-z]* node (REMOTE_ACCESS .*3)\.$/#/' \
      -e 's/^Description=[A-Za-z]* remote access: NetBird relay and STUN$/Description=/' \
      -e 's#rels://[A-Za-z0-9.-]*:33080#@#' -e "s|/opt/$name/|/opt/@/|g" -e "s|^User=$name\$|User=@|" \
      -e 's/ --/\n  --/g' "$unit")
    [ "$seen" != "$wanted" ] || echo "$name.service"
  done
}"""
    # Root's look before a change. It holds the lock of a move by hand until the script ends, so
    # neither starts while the other is at work.
    LOOK: Final[str] = (
        FIND
        + r"""
ask='Ask whoever runs the relay box'
refused() { echo "ragon-box-refused $1; nothing on the box was changed."; return 1; }
look() {
  keep=/var/lib/ragon-relay-move state=
  if ! { exec 9</etc/systemd/system && flock -n 9; } 2>/dev/null; then
    refused 'Another change of the relay on this box is at work. Run this again when it has finished'
    return
  fi
  { read -r state <"$keep/state"; } 2>/dev/null || :
  case $state in moved|back) ;; *)
    if find "$keep" -mindepth 1 2>/dev/null | grep -q .; then state=unfinished; fi;;
  esac
  link=/etc/systemd/system/multi-user.target.wants/ragon-relay-move.service
  if [ "$state" = unfinished ] || [ -e "$link" ] || [ -L "$link" ]; then
    refused "The move of the relay on this box to its new service is not finished. $ask to finish it first"
    return
  fi
  set -- $(former_relays)
  if [ $# -gt 1 ]; then
    refused "This box has more than one former relay service ($*). $ask which one is in use"
    return
  fi
  [ $# -eq 1 ] || return 0
  case $(systemctl is-active "$1"):$(systemctl is-enabled "$1" 2>/dev/null) in
    inactive:disabled|failed:disabled) return 0;;
  esac
  refused "The relay on this box still runs under its former service, $1. $ask to move it first"
}"""
    )
    # The states of haproxy and the relay, one a line, then each former service with its own.
    STATES: Final[str] = (
        FIND
        + r"""
systemctl is-active haproxy ragon-relay.service
for unit in $(former_relays); do echo "$unit $(systemctl is-active "$unit")"; done"""
    )

    @classmethod
    def look_script(cls) -> str:
        """The root script that only looks.

        Returns:
            str: It prints `REFUSED_MARK` and a sentence when the box must not be changed.
        """
        return f"set -u\n{cls.LOOK}\nlook\n"

    @classmethod
    def refused(cls, answer: str) -> str | None:
        """Reads a refusal from what a script of the box printed.

        Args:
            answer: The script's output.

        Returns:
            Optional[str]: The sentence for the user, or None when the box did not refuse.
        """
        for line in answer.splitlines():
            if line.startswith(f"{cls.REFUSED_MARK} "):
                return line.removeprefix(f"{cls.REFUSED_MARK} ").strip()
        return None

    @classmethod
    def states(cls, answer: str) -> dict[str, str] | None:
        """Reads what `STATES` printed.

        Args:
            answer: The command's output.

        Returns:
            Optional[Dict[str, str]]: The states of `haproxy`, of `relay` and of each former
            service under its own name; None when the answer is not the command's.
        """
        lines = answer.splitlines()
        named = [
            f"{name} {line}" for name, line in zip((cls.HAPROXY, cls.RELAY), lines, strict=False)
        ]
        states = [re.fullmatch(r"(\S+) (\S+)", line.strip()) for line in named + lines[2:]]
        if not lines[1:] or None in states:
            return None
        return {state[1]: state[2] for state in states if state}

    @classmethod
    def units_ok(cls, units: Mapping[str, str] | None) -> bool:
        """Whether haproxy and exactly one relay service run, whichever name it has.

        Args:
            units: `RemoteBox.unit_states`.

        Returns:
            bool: False too when the box did not answer.
        """
        running = {name for name, state in (units or {}).items() if state == cls.RUNS}
        return cls.HAPROXY in running and len(running - {cls.HAPROXY}) == 1

    @classmethod
    def advice(cls, units: Mapping[str, str]) -> str | None:
        """What to do about a former service that runs.

        Args:
            units: `RemoteBox.unit_states`.

        Returns:
            Optional[str]: The sentence, or None when none runs.
        """
        running = [
            name
            for name, state in units.items()
            if name not in (cls.HAPROXY, cls.RELAY) and state == cls.RUNS
        ]
        if not running:
            return None
        return (
            f"{' '.join(running)} is the relay's former service. {cls.ASK} to move it; "
            "setup, renewal and removal wait for that."
        )
