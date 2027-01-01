"""The relay service of a box set up before the product's rename.

A setup of October 2026 left the relay under the product's former name: its service, its folder and
its account. The code does not know that name. It finds the service by what it runs, the pinned
relay on the relay's port from a folder of /opt with this setup's MANIFEST beside it, so a relay
the box's owner installed is never taken for it.
"""

from typing import Final


class RemoteFormerRelay:
    """The shell texts that find the former service, name it in the status and move it.

    The Rust node has the same texts (`ragon-rs/remote-node/src/box_deploy.rs`).
    """

    # Leaves `former` (the unit) and `former_folder`, or an empty `former`.
    FIND: Final[str] = r"""former=
for unit in /etc/systemd/system/*.service; do
  folder=$(sed -n 's|^ExecStart=\(/opt/[a-z-]*\)/netbird-relay --listen-address :33080 .*|\1|p' "$unit" | head -n 1)
  if [ -n "$folder" ] && [ "$folder" != /opt/ragon-relay ] && [ -f "$folder"/MANIFEST ]; then
    former=${unit##*/} former_folder=$folder
  fi
done"""
    # Before anything is installed: the relay, its secret and the record of what the first setup
    # installed come along, each only where the relay's folder has none yet.
    ADOPT: Final[str] = (
        FIND
        + r"""
if [ -n "$former" ]; then
  install -d -m 0755 /opt/ragon-relay
  id -u ragon-relay >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin ragon-relay
  for file in netbird-relay relay.env MANIFEST; do
    if [ ! -f /opt/ragon-relay/"$file" ]; then
      cp -p "$former_folder/$file" /opt/ragon-relay/"$file".part
      mv /opt/ragon-relay/"$file".part /opt/ragon-relay/"$file"
    fi
  done
fi"""
    )
    # With the new files in place. Both services want one port, so the former one stops first; it
    # runs again when the new one does not start, and its files go only once the new one runs.
    MOVE: Final[str] = r"""if [ -n "$former" ]; then
  systemctl enable ragon-relay.service
  systemctl stop "$former"
  systemctl restart ragon-relay.service || true
  sleep 3
  if ! systemctl is-active --quiet ragon-relay.service; then
    systemctl disable --now ragon-relay.service
    systemctl start "$former"
    echo "ragon-relay.service did not start; $former runs again" >&2
    exit 1
  fi
  systemctl disable "$former"
  rm -f "/etc/systemd/system/${former:?}"
  for file in netbird-relay relay.crt relay.key relay.env MANIFEST; do rm -f "${former_folder:?}/$file"; done
  rmdir "$former_folder" 2>/dev/null || true
  if [ "${former_folder##*/}" = "${former%.service}" ]; then userdel "${former%.service}" 2>/dev/null || true; fi
  systemctl daemon-reload
fi"""
    # The two states, and with a relay that does not run the former service and its state.
    STATES: Final[str] = (
        r"""systemctl is-active haproxy ragon-relay.service
if ! systemctl is-active --quiet ragon-relay.service; then
"""
        + FIND
        + r"""
if [ -n "$former" ]; then echo "$former $(systemctl is-active "$former")"; fi
fi"""
    )

    @staticmethod
    def states(answer: str) -> list[str] | None:
        """Reads what `STATES` printed.

        Args:
            answer: The command's output.

        Returns:
            Optional[List[str]]: haproxy's and the relay's states. The relay's is the former
            service's with its name and what moves it, when the box has one. None when the answer
            is not the command's.
        """
        match answer.split():
            case [haproxy, relay]:
                return [haproxy, relay]
            case [haproxy, _, former, state]:
                moves = "`ragon-admin remote setup` moves it"
                return [haproxy, f"{state} (old service {former}; {moves})"]
        return None
