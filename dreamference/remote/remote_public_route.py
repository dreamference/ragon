"""The relay box's second route for the public page (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md PW-8 to PW-12, row PW1).

The box stays a forwarder and only reads the TLS server name. This module generates what the box
needs on top of the control plane's route (`RemoteBox.haproxy_config`, which it never changes):

- one haproxy configuration with two names on 443: the box's own name goes to the first tunnel port
  as before, the public name goes to a second loopback tunnel port with the PROXY protocol version 2
  prepended (PW-10), every other name and every connection that is not a TLS hello is refused;
- port 80 passed to a third loopback tunnel port, also with the PROXY header, for the certificate's
  HTTP challenge (PW-12);
- the tunnel account's `authorized_keys` line and the node's `-R` forwards for the three ports;
- the root scripts of the box half (`setup_script`, `remove_script`), which check the new
  configuration with `haproxy -c` before it replaces the old one and put the old one back when
  haproxy does not restart;
- a strict reader of the PROXY v2 header, the reference the node's listener (row PW2) is tested
  against.

Every input is validated before it is placed in a file read by root: a bad name raises
`PublicRouteError` and nothing is generated (fail closed). Nothing here connects anywhere except
`setup` and `remove`, which go through `RemoteBox._run`, the seam the tests replace.
"""

import ipaddress
import logging
import re
import shlex
import struct
from typing import Final

from dreamference.remote.remote_box import (
    AS_ROOT,
    HAPROXY_CONFIG,
    SSHD_DROP_IN,
    RemoteBox,
)
from dreamference.remote.remote_proxy_header import ProxyHeader
from dreamference.remote.remote_public_record import RemotePublicRecord
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_route_record import PublicRouteRecord
from dreamference.remote.remote_settings import (
    BOX_PUBLIC_PORT,
    BOX_RELAY_DIR,
    BOX_TUNNEL_PORT,
    BOX_TUNNEL_USER,
    RemoteSettings,
)

LOG: Final[logging.Logger] = logging.getLogger(__name__)

# The box's loopback ports the reverse tunnel listens on, next to the control plane's 8443.
PUBLIC_TUNNEL_PORT: Final[int] = 8444
PUBLIC_HTTP_TUNNEL_PORT: Final[int] = 8480
# The box's port 80 and the node's loopback ports they reach (PW-9, PW-12): distinct from the LAN
# page's 3100.
BOX_HTTP_PORT: Final[int] = 80
NODE_PUBLIC_PORT: Final[int] = 3443
NODE_HTTP_PORT: Final[int] = 3480
# What the box's scripts print last.
PUBLIC_READY_MARK: Final[str] = "ragon-public-route-ready"
PUBLIC_REMOVED_MARK: Final[str] = "ragon-public-route-removed"
# Marks the generated configuration, so a rerun does not take it for the owner's backup.
ROUTE_MARK: Final[str] = "ragon-public-route"
PREVIOUS_SUFFIX: Final[str] = ".ragon-prev"
MAX_PORT: Final[int] = 0xFFFF
# What the setup notice says about the box's log (PW-48), and what the box enforces: haproxy's
# connection log goes to its own file through rsyslog and logrotate keeps it LOG_DAYS days.
LOG_DAYS: Final[int] = 7
TUNNEL_ABSENT: Final[str] = "absent"
BOX_LOG_FILE: Final[str] = "/var/log/ragon-relay-haproxy.log"
RSYSLOG_DROP_IN: Final[str] = "/etc/rsyslog.d/48-ragon-relay-haproxy.conf"
LOGROTATE_FILE: Final[str] = "/etc/logrotate.d/ragon-relay-haproxy"

_LABEL: Final[str] = r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?"
_NAME: Final[re.Pattern[str]] = re.compile(rf"{_LABEL}(?:\.{_LABEL})+")
_NAME_MAX: Final[int] = 253
_FORWARD_PORTS: Final[tuple[int, ...]] = (
    BOX_TUNNEL_PORT,
    PUBLIC_TUNNEL_PORT,
    PUBLIC_HTTP_TUNNEL_PORT,
)

# The PROXY protocol version 2 header (haproxy's proxy-protocol specification, section 2.2).
PROXY_V2_SIGNATURE: Final[bytes] = b"\r\n\r\n\x00\r\nQUIT\n"
_PROXY_V2_PROXY: Final[int] = 0x21
_PROXY_V2_TCP4: Final[int] = 0x11
_PROXY_V2_TCP6: Final[int] = 0x21
_PROXY_V2_ADDRESS_LENGTH: Final[dict[int, int]] = {_PROXY_V2_TCP4: 12, _PROXY_V2_TCP6: 36}
_PROXY_V2_FIXED: Final[int] = 16


class RemotePublicRoute:
    """The generated half of the second route, and the strict reader of its PROXY header."""

    # -- inputs -----------------------------------------------------------------------------------

    @staticmethod
    def server_name(name: str) -> str:
        """A DNS name that is safe to put in haproxy's configuration.

        Args:
            name: A name from the user or the node's settings.

        Returns:
            str: The name, unchanged.

        Raises:
            PublicRouteError: The name is not a plain lower-case DNS name: letters, digits, hyphens and dots,
                at least two labels, no wildcard, no address, no space or control character.
        """
        text = name if isinstance(name, str) else ""
        if len(text) > _NAME_MAX or not _NAME.fullmatch(text):
            raise PublicRouteError(f"not a plain lower-case DNS name: {name!r}")
        if text.rsplit(".", 1)[1].isdigit():
            raise PublicRouteError(f"a name must not be an address: {name!r}")
        return text

    @classmethod
    def names(cls, control_name: str, public_name: str) -> tuple[str, str]:
        """Both names, validated and distinct.

        Args:
            control_name: The box's own name (the control plane's route).
            public_name: The public page's name.

        Returns:
            tuple[str, str]: The two names.

        Raises:
            PublicRouteError: Either name is invalid, or they are the same name: the public route
                must never take over the control plane's name, nor the other way round.
        """
        control, public = cls.server_name(control_name), cls.server_name(public_name)
        if control == public:
            raise PublicRouteError("the public name must differ from the box's own name")
        return control, public

    # -- haproxy ----------------------------------------------------------------------------------

    @classmethod
    def haproxy_config(cls, control_name: str, public_name: str, box_log: bool = True) -> str:
        """Haproxy's configuration with the second route.

        Args:
            control_name: The box's own name.
            public_name: The public page's name.
            box_log: False for `--no-box-log` (PW-48): no connection log on the box.

        Returns:
            str: TCP only. 443: the box's name to the control tunnel port, the public name to the
            second port with `send-proxy-v2`, anything else (another name, no name, no TLS hello)
            refused. 80: everything to the third port with `send-proxy-v2`.

        Raises:
            PublicRouteError: A name is invalid or the names are equal.
        """
        control, public = cls.names(control_name, public_name)
        # Port 80 carries the PROXY header too (PW-10: the node's listeners refuse a connection without
        # it). The node's own port-80 listener must therefore answer the HTTP challenge itself
        # (rows PW2, PW3); a bare ACME client's own port-80 server could not read the header.
        logging_lines = ["    log global", "    option tcplog"] if box_log else ["    no log"]
        return "\n".join(
            [
                f"# {ROUTE_MARK}: written by `ragon-admin web public setup` on the Ragon node "
                "(PUBLIC_WEB PW-8 to PW-12).",
                "# TCP only: TLS ends on the node; this box reads the server name and nothing else.",
                "global",
                *(["    log /dev/log local0"] if box_log else []),
                "    maxconn 2000",
                "    user haproxy",
                "    group haproxy",
                "defaults",
                "    mode tcp",
                *logging_lines,
                "    timeout connect 10s",
                "    timeout client 1h",
                "    timeout server 1h",
                "frontend ragon_tls",
                f"    bind :{BOX_PUBLIC_PORT}",
                "    tcp-request inspect-delay 5s",
                "    tcp-request content accept if { req.ssl_hello_type 1 }",
                f"    use_backend node if {{ req.ssl_sni -i {control} }}",
                f"    use_backend public if {{ req.ssl_sni -i {public} }}",
                "    default_backend refuse",
                "frontend ragon_http",
                f"    bind :{BOX_HTTP_PORT}",
                "    timeout client 30s",
                "    default_backend public_http",
                "backend node",
                f"    server tunnel 127.0.0.1:{BOX_TUNNEL_PORT}",
                "backend public",
                f"    server tunnel 127.0.0.1:{PUBLIC_TUNNEL_PORT} send-proxy-v2",
                "backend public_http",
                "    timeout server 30s",
                f"    server tunnel 127.0.0.1:{PUBLIC_HTTP_TUNNEL_PORT} send-proxy-v2",
                "backend refuse",
                "    tcp-request content reject",
                "",
            ]
        )

    @staticmethod
    def rsyslog_config() -> str:
        """The rsyslog rule that puts haproxy's connection log in its own file (PW-48).

        Returns:
            str: Rules: haproxy's messages go to `BOX_LOG_FILE` (mode 0640) and nowhere else; it
            is read before the distribution's own haproxy rule so the log is kept in one place only.
        """
        return "\n".join(
            [
                f"# {ROUTE_MARK}: haproxy's connection log, kept {LOG_DAYS} days (logrotate).",
                'if $programname == "haproxy" then {',
                f'    action(type="omfile" file="{BOX_LOG_FILE}" fileCreateMode="0640")',
                "    stop",
                "}",
                "",
            ]
        )

    @staticmethod
    def logrotate_config() -> str:
        """The rotation that deletes the connection log after LOG_DAYS days (PW-48).

        Returns:
            str: A daily rotation of `BOX_LOG_FILE` keeping the current file and `LOG_DAYS - 1`
            rotated ones, none older than LOG_DAYS days. An empty log is rotated too (`ifempty`):
            `maxage` is judged only when a rotation runs, so a quiet day must still rotate or the
            archived client addresses would outlive the seven days.
        """
        return "\n".join(
            [
                f"# {ROUTE_MARK}: the connection log is kept {LOG_DAYS} days.",
                f"{BOX_LOG_FILE} {{",
                "    daily",
                f"    rotate {LOG_DAYS - 1}",
                f"    maxage {LOG_DAYS}",
                "    missingok",
                "    ifempty",
                "    compress",
                "    delaycompress",
                "    su root adm",
                "    create 0640 root adm",
                "    postrotate",
                "        systemctl kill -s HUP rsyslog.service >/dev/null 2>&1 || true",
                "    endscript",
                "}",
                "",
            ]
        )

    # -- the tunnel -------------------------------------------------------------------------------

    @staticmethod
    def authorized_line(public_key: str) -> str:
        """The tunnel account's `authorized_keys` line with the second route.

        Args:
            public_key: The tunnel's public key.

        Returns:
            str: A remote listener on the box's loopback for the three tunnel ports and nothing
            else (no shell, no TTY, no other forwarding).

        Raises:
            PublicRouteError: The key is empty or spans lines or carries options.
        """
        fields = public_key.split(" ") if isinstance(public_key, str) else []
        if (
            len(fields) < 2  # noqa: PLR2004 - type and key at least
            or not re.fullmatch(r"(ssh-[a-z0-9]+|ecdsa-sha2-nistp\d+)", fields[0])
            or not re.fullmatch(r"[A-Za-z0-9+/=]+", fields[1])
            or any(ch in public_key for ch in "\r\n\t\x00\"'")
        ):
            raise PublicRouteError("not a single public key line")
        listens = ",".join(f'permitlisten="127.0.0.1:{port}"' for port in _FORWARD_PORTS)
        return f'restrict,port-forwarding,{listens},command="/usr/sbin/nologin" {public_key}'

    @staticmethod
    def forwards() -> list[str]:
        """The node's `ssh -R` specifications for the public route.

        Returns:
            list[str]: Box loopback port to the node's loopback port, TLS then HTTP (the control
            plane's own forward stays with `RemoteTunnel.render_unit`).
        """
        return [
            f"127.0.0.1:{PUBLIC_TUNNEL_PORT}:127.0.0.1:{NODE_PUBLIC_PORT}",
            f"127.0.0.1:{PUBLIC_HTTP_TUNNEL_PORT}:127.0.0.1:{NODE_HTTP_PORT}",
        ]

    # -- the box's scripts ------------------------------------------------------------------------

    @classmethod
    def setup_script(cls, folder: str, box_log: bool = True) -> str:
        """The root script that installs the second route on the box.

        A box `remote setup` already made keeps its tunnel account, drop-in and firewall; a box
        without remote access gets the box half of `remote setup` that the route needs: haproxy,
        the tunnel account, its SSH drop-in and the firewall (PW-11), and nothing of the relay.

        Args:
            folder: Where the archive was staged (`RemoteBox.upload_command`).
            box_log: False for `--no-box-log`: the log rules of an earlier setup are taken away.
                True: rsyslog and logrotate keep haproxy's log LOG_DAYS days; a box where that
                cannot be arranged is not set up (fail closed).

        Returns:
            str: The script. It stops at the first error; a new configuration that `haproxy -c`
            refuses is never installed, one that haproxy cannot restart on is replaced by the
            previous file, and the tunnel account is widened only after haproxy runs.
        """
        cfg = HAPROXY_CONFIG
        user = BOX_TUNNEL_USER
        sshd_state = "sshd -T -C user=root,host=localhost,addr=127.0.0.1 2>/dev/null | sort"
        return "\n".join(
            [
                "set -eu",
                "stage=$(mktemp -d)",
                f'tar -xzf {shlex.quote(folder)}/stage.tgz -C "$stage" && rm -rf {shlex.quote(folder)}',
                f"manifest={BOX_RELAY_DIR}/MANIFEST",
                'if [ -f "$manifest" ]; then fresh=no; else',
                f"  fresh=yes; install -d -m 0755 {BOX_RELAY_DIR}; echo 'public_only=yes' > \"$manifest\"; fi",
                "if ! command -v haproxy >/dev/null; then",
                "  if command -v apt-get >/dev/null; then DEBIAN_FRONTEND=noninteractive apt-get update -q && "
                "DEBIAN_FRONTEND=noninteractive apt-get install -y -q haproxy; else dnf install -y -q haproxy; fi",
                "  echo 'haproxy=installed' >> \"$manifest\"",
                'elif [ "$fresh" = yes ]; then echo \'haproxy=present\' >> "$manifest"; fi',
                'haproxy -c -q -f "$stage"/haproxy.cfg',
                *cls._log_retention_lines(box_log),
                f"[ -f {cfg}.ragon-orig ] || cp {cfg} {cfg}.ragon-orig 2>/dev/null || true",
                f"if ! grep -q '{ROUTE_MARK}' {cfg}; then cp -p {cfg} {cfg}{PREVIOUS_SUFFIX}; fi",
                f"id -u {user} >/dev/null 2>&1 || useradd --system --create-home --home-dir /var/lib/{user} "
                f"--shell /usr/sbin/nologin {user}",
                f"install -d -m 0700 -o {user} /var/lib/{user}/.ssh",
                # The drop-in's Match block must change nothing for anyone else (as `remote setup`).
                f"before=$({sshd_state})",
                f'install -m 0644 "$stage"/sshd-tunnel.conf {SSHD_DROP_IN}',
                "sshd -t",
                f"after=$({sshd_state})",
                f'if [ "$before" != "$after" ]; then rm -f {SSHD_DROP_IN}; '
                "echo 'the sshd drop-in changed settings beyond the tunnel account; undone' >&2; exit 1; fi",
                "systemctl reload ssh 2>/dev/null || systemctl reload sshd",
                f'install -m 0644 "$stage"/haproxy.cfg {cfg}',
                "systemctl enable haproxy",
                "if ! systemctl restart haproxy; then",
                f"  cp -p {cfg}{PREVIOUS_SUFFIX} {cfg}; systemctl restart haproxy || true",
                "  echo 'haproxy did not start with the public route; the previous one is back' >&2; exit 1; fi",
                f'install -m 0600 -o {user} "$stage"/authorized_keys /var/lib/{user}/.ssh/authorized_keys',
                f'ports="{BOX_HTTP_PORT}/tcp"; [ "$fresh" = no ] || ports="{BOX_HTTP_PORT}/tcp {BOX_PUBLIC_PORT}/tcp"',
                "if command -v ufw >/dev/null && ufw status | grep -q '^Status: active'; then",
                '  for rule in $ports; do ufw allow "$rule" >/dev/null; done',
                "  echo 'public_firewall=ufw' >> \"$manifest\"",
                "elif command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then",
                '  for rule in $ports; do firewall-cmd --quiet --permanent --add-port="$rule"; done',
                "  firewall-cmd --quiet --reload",
                "  echo 'public_firewall=firewalld' >> \"$manifest\"",
                "fi",
                'rm -rf "$stage"',
                f"echo {PUBLIC_READY_MARK}",
                "",
            ]
        )

    @staticmethod
    def _log_retention_lines(box_log: bool) -> list[str]:
        """The script lines that arrange (or take away) the log's retention.

        Args:
            box_log: Whether the box keeps the connection log.

        Returns:
            list[str]: Lines for `setup_script`, run before haproxy's configuration is replaced.
        """
        if not box_log:
            return [
                f"rm -f {RSYSLOG_DROP_IN} {LOGROTATE_FILE} {BOX_LOG_FILE} {BOX_LOG_FILE}.*",
                "if command -v rsyslogd >/dev/null; then systemctl restart rsyslog 2>/dev/null || true; fi",
            ]
        install = (
            "if command -v apt-get >/dev/null; then DEBIAN_FRONTEND=noninteractive apt-get update -q && "
            "DEBIAN_FRONTEND=noninteractive apt-get install -y -q rsyslog logrotate; "
            "else dnf install -y -q rsyslog logrotate; fi"
        )
        # The rules of an earlier setup are copied aside first and put back when the new ones are
        # refused or rsyslog does not restart on them: a working route keeps its retention.
        undo = "restore_rules"
        return [
            # Retention is enforced, not hoped for: without rsyslog and logrotate the log would
            # stay as long as the distribution's journal keeps it, so they are installed (and
            # recorded, for `remove`) or the setup stops.
            "if ! command -v rsyslogd >/dev/null; then",
            f"  {install}",
            "  echo 'rsyslog=installed' >> \"$manifest\"",
            "elif ! command -v logrotate >/dev/null; then",
            f"  {install}",
            "fi",
            'old="$stage"/old-rules; mkdir -p "$old"',
            f'if [ -f {RSYSLOG_DROP_IN} ]; then cp -p {RSYSLOG_DROP_IN} "$old"/rsyslog; fi',
            f'if [ -f {LOGROTATE_FILE} ]; then cp -p {LOGROTATE_FILE} "$old"/logrotate; fi',
            "restore_rules() {",
            f'  if [ -f "$old"/rsyslog ]; then cp -p "$old"/rsyslog {RSYSLOG_DROP_IN};',
            f"  else rm -f {RSYSLOG_DROP_IN}; fi",
            f'  if [ -f "$old"/logrotate ]; then cp -p "$old"/logrotate {LOGROTATE_FILE};',
            f"  else rm -f {LOGROTATE_FILE}; fi",
            "}",
            # `set -e` would leave the script at a failed install with half the rules replaced:
            # either failed write is undone first.
            f'if ! install -m 0644 "$stage"/rsyslog.conf {RSYSLOG_DROP_IN} || '
            f'! install -m 0644 "$stage"/logrotate.conf {LOGROTATE_FILE}; then',
            f"  {undo}; echo 'the log rules could not be written; the previous ones are back' >&2; exit 1; fi",
            f"if ! rsyslogd -N1 -q || ! logrotate -d {LOGROTATE_FILE} >/dev/null 2>&1; then",
            f"  {undo}; echo 'the log rules were refused; the previous ones are back' >&2; exit 1; fi",
            "systemctl enable rsyslog >/dev/null 2>&1 || true",
            f"if ! systemctl restart rsyslog; then {undo}; systemctl restart rsyslog || true; "
            "echo 'rsyslog did not restart; the previous log rules are back' >&2; exit 1; fi",
        ]

    @classmethod
    def remove_script(cls) -> str:
        """The root script that takes the second route off again.

        Returns:
            str: The script: the previous haproxy configuration back, the tunnel account's line
            narrowed to the control plane's port, port 80 closed where `setup_script` opened it.
            A box that `setup_script` made without remote access (`public_only`) is cleaned
            whole, as `remote remove` cleans one. It carries on past a missing piece.
        """
        cfg = HAPROXY_CONFIG
        user = BOX_TUNNEL_USER
        keys = f"/var/lib/{user}/.ssh/authorized_keys"
        ports = f"{BOX_HTTP_PORT}/tcp"
        return "\n".join(
            [
                "set -uo pipefail",
                f"manifest={BOX_RELAY_DIR}/MANIFEST",
                "records=''",
                'if [ -e "$manifest" ] || [ -L "$manifest" ]; then',
                '  [ -f "$manifest" ] && records=$(cat "$manifest") || exit 1',
                "fi",
                """has() { [[ $'\\n'"$records"$'\\n' == *$'\\n'"$1"$'\\n'* ]]; }""",
                # A piece that is absent is skipped by its own test; a step that is tried and
                # fails is counted, and the success mark is printed only when none failed.
                "failed=0",
                'must() { "$@" || { echo "failed: $*" >&2; failed=1; }; }',
                f"if [ -f {cfg}{PREVIOUS_SUFFIX} ]; then must mv -f {cfg}{PREVIOUS_SUFFIX} {cfg}; fi",
                f"must rm -f {RSYSLOG_DROP_IN} {LOGROTATE_FILE} {BOX_LOG_FILE} {BOX_LOG_FILE}.*",
                f'if [ -f {keys} ]; then must sed -i -E \'s/,permitlisten="127\\.0\\.0\\.1:{PUBLIC_TUNNEL_PORT}"|'
                f',permitlisten="127\\.0\\.0\\.1:{PUBLIC_HTTP_TUNNEL_PORT}"//g\' {keys}; fi',
                "if has public_firewall=ufw; then",
                f"  must ufw delete allow {ports}",
                "elif has public_firewall=firewalld; then",
                f"  must firewall-cmd --quiet --permanent --remove-port={ports}",
                "  must firewall-cmd --quiet --reload",
                "fi",
                "if has public_only=yes; then",
                "  if has public_firewall=ufw; then must ufw delete allow "
                f"{BOX_PUBLIC_PORT}/tcp; fi",
                "  if has public_firewall=firewalld; then must firewall-cmd --quiet --permanent --remove-port="
                f"{BOX_PUBLIC_PORT}/tcp; must firewall-cmd --quiet --reload; fi",
                # Query the complete database: a successful query with no matching name
                # proves absence. A failed query must keep the ownership record for retry.
                "  purge_owned() {",
                '    local pkg="$1" state',
                "    if command -v apt-get >/dev/null; then",
                "      state=$(dpkg-query -W -f='${Package} ${db:Status-Status}\\n' |",
                "        awk -v p=\"$pkg\" '$1 == p {print $2}') || return 1",
                "    else",
                "      state=$(rpm -qa --qf '%{NAME} installed\\n' |",
                "        awk -v p=\"$pkg\" '$1 == p {print $2}') || return 1",
                "    fi",
                '    case "$state" in',
                "      ''|not-installed) ;;",
                "      installed|config-files)",
                '        if [ "$state" = installed ]; then systemctl disable --now "$pkg" || return 1; fi',
                "        if command -v apt-get >/dev/null; then",
                '          DEBIAN_FRONTEND=noninteractive apt-get purge -y -q "$pkg" || return 1',
                '        else dnf remove -y -q "$pkg" || return 1; fi ;;',
                '      *) echo "unexpected package state for $pkg: $state" >&2; return 1 ;;',
                "    esac",
                '    sed -i "/^${pkg}=installed$/d" "$manifest"',
                "  }",
                "  if has rsyslog=installed; then must purge_owned rsyslog; fi",
                "  if has haproxy=installed; then must purge_owned haproxy; fi",
                f"  if [ -f {cfg}.ragon-orig ]; then must mv -f {cfg}.ragon-orig {cfg}; fi",
                f"  must rm -f {SSHD_DROP_IN}",
                "  if sshd -t; then systemctl reload ssh 2>/dev/null || must systemctl reload sshd; "
                "else echo 'sshd -t refused the configuration' >&2; failed=1; fi",
                f"  pkill -u {user} 2>/dev/null",
                f"  if id -u {user} >/dev/null 2>&1; then must userdel -r {user}; fi",
                "fi",
                # A service that is gone (purged above, or never there) is not restarted.
                "if command -v haproxy >/dev/null; then must systemctl restart haproxy; fi",
                "if command -v rsyslogd >/dev/null; then must systemctl restart rsyslog; fi",
                # The ownership and pending-step records go last, and only when every step above
                # (restarts included) succeeded: a retry then still knows what is left to do.
                'if [ "$failed" = 0 ]; then',
                "  if has public_only=yes; then",
                f"    must rm -rf {BOX_RELAY_DIR}",
                '  elif [ -f "$manifest" ]; then must sed -i \'/^public_firewall=/d\' "$manifest"; fi',
                "fi",
                'if [ "$failed" != 0 ]; then',
                "  echo 'some required steps failed; the route is not removed' >&2; exit 1; fi",
                f"echo {PUBLIC_REMOVED_MARK}",
                "",
            ]
        )

    # -- the two operations -----------------------------------------------------------------------

    @classmethod
    def setup(
        cls,
        control_name: str,
        public_name: str,
        tunnel_public_key: str,
        ssh_to: str | None = None,
        box_log: bool = True,
    ) -> bool:
        """Installs the second route on the box over the user's SSH.

        Args:
            control_name: The box's own name.
            public_name: The public page's name.
            tunnel_public_key: The node's tunnel key.
            ssh_to: The user's SSH destination for the box, when not the box's name.
            box_log: False for `--no-box-log`.

        Returns:
            bool: True when the box reported the route ready. Nothing is sent when an input is
            invalid.
        """
        try:
            config = cls.haproxy_config(control_name, public_name, box_log)
            line = cls.authorized_line(tunnel_public_key)
        except PublicRouteError as error:
            LOG.error(f"❌ Not setting up the public route: {error}")
            return False
        destination = ssh_to or control_name
        files = {
            "haproxy.cfg": config.encode(),
            "authorized_keys": (line + "\n").encode(),
            "sshd-tunnel.conf": RemoteBox.sshd_drop_in().encode(),
        }
        if box_log:
            files["rsyslog.conf"] = cls.rsyslog_config().encode()
            files["logrotate.conf"] = cls.logrotate_config().encode()
        archive = RemoteBox.stage(files)
        folder = RemoteBox.stage_folder()
        copied = RemoteBox._run(
            RemoteBox.ssh(destination, RemoteBox.upload_command(folder)), input_bytes=archive
        )
        if copied.returncode != 0:
            LOG.error(
                f"❌ Could not copy the files to {control_name}: {copied.stderr.strip()[:300]}"
            )
            return False
        done = RemoteBox._run(
            RemoteBox.ssh(destination, AS_ROOT),
            input_bytes=cls.setup_script(folder, box_log).encode(),
        )
        if done.returncode != 0 or PUBLIC_READY_MARK not in done.stdout:
            LOG.error(
                f"❌ The public route on {control_name} failed:\n"
                f"{(done.stderr or done.stdout).strip()[-800:]}"
            )
            return False
        return True

    @classmethod
    def setup_command(
        cls,
        control_name: str,
        public_name: str,
        ssh_to: str | None = None,
        box_log: bool = True,
        yes: bool = False,
    ) -> int:
        """`ragon-admin web public setup`: the box half of the second route (PW-11).

        Works on a box `remote setup` made and on a box without remote access (PW-11); run again
        with a new public name, it replaces the route. Nothing is sent before the user confirms.

        Args:
            control_name: The box's own name; `ssh <name>` (or `ssh_to`) must log in.
            public_name: The public page's name.
            ssh_to: The user's SSH destination for the box, when not its name.
            box_log: False for `--no-box-log` (PW-48).
            yes: Do not ask before starting.

        Returns:
            int: The exit status: 0 when the box reported the route ready.
        """
        from dreamference.remote.remote_access import RemoteAccess
        from dreamference.remote.remote_tunnel import RemoteTunnel

        try:
            control, public = cls.names(control_name, public_name)
        except PublicRouteError as error:
            print(f"❌ {error}")
            return 1
        problem = RemoteAccess.ssh_destination_problem(ssh_to) if ssh_to else None
        if problem:
            print(f"❌ {problem}")
            return 1
        log_line = (
            f"The box keeps haproxy's connection log (time, source address, bytes, duration and the "
            f"server name) for {LOG_DAYS} days by default; `--no-box-log` turns it off."
            if box_log
            else "The box keeps no connection log (`--no-box-log`)."
        )
        for line in (
            f"The public route on {control}: 443 for {public} goes to this node's loopback with the "
            f"client's address in a PROXY header; 80 passes through for the certificate's challenge; "
            f"every other name is refused. TLS ends on this node, the box sees only the server name "
            f"and the byte counts. {log_line}",
        ):
            print(line)
        if not yes and not RemoteAccess._confirm("Go ahead?"):
            print("Nothing changed.")
            return 1
        key = RemoteTunnel.public_key()
        if key is None:
            print("❌ Could not make the tunnel key.")
        if key is None or not cls.setup(control, public, key, ssh_to, box_log):
            return 1
        # Remembered before the tunnel is touched: a redeploy then keeps the route, and the tunnel
        # unit (PW3) takes the two forwards the box now allows.
        RemotePublicRecord.write(PublicRouteRecord(control, public, box_log))
        if cls._tunnel_follows(control) is False:
            print("❌ The box is ready but the tunnel unit did not start with the new forwards.")
            return 1
        print(
            f"✅ The public route for {public} is set up on {control}; nothing listens on this node yet."
        )
        return 0

    @staticmethod
    def _tunnel_follows(control: str) -> bool | None:
        """Writes the tunnel unit again so its forwards follow the remembered route.

        Args:
            control: The box the route is on.

        Returns:
            bool | None: None when this node has no tunnel unit for that box (the unit takes the
            forwards when `remote setup` makes it); else whether systemd started the unit.
        """
        from dreamference.remote.remote_tunnel import RemoteTunnel

        remembered = RemoteSettings.read()
        if (
            not remembered
            or remembered.get("dns_name") != control
            or RemoteTunnel.state() == TUNNEL_ABSENT
        ):
            return None
        return RemoteTunnel.install(control)

    @classmethod
    def remove_command(cls, control_name: str, ssh_to: str | None = None, yes: bool = False) -> int:
        """`ragon-admin web public remove`: takes the second route off the box.

        Args:
            control_name: The box's own name.
            ssh_to: The user's SSH destination for the box.
            yes: Do not ask before starting.

        Returns:
            int: The exit status: 0 when the box reported the route removed.
        """
        from dreamference.remote.remote_access import RemoteAccess

        try:
            control = cls.server_name(control_name)
        except PublicRouteError as error:
            print(f"❌ {error}")
            return 1
        problem = RemoteAccess.ssh_destination_problem(ssh_to) if ssh_to else None
        if problem:
            print(f"❌ {problem}")
            return 1
        if not yes and not RemoteAccess._confirm(f"Take the public route off {control}?"):
            print("Nothing changed.")
            return 1
        if not cls.remove(control, ssh_to):
            print(f"❌ The box {control} did not report the route removed.")
            return 1
        # Only the route of this very box is forgotten: another box's saved route stays.
        saved = RemotePublicRecord.read()
        if saved is not None and saved.box == control:
            RemotePublicRecord.forget()
        if cls._tunnel_follows(control) is False:
            print(
                f"❌ The route is off {control}, but the tunnel unit did not restart without the "
                "public forwards; run this again or `ragon-admin remote setup` to restart it."
            )
            return 1
        print(f"✅ The public route is off {control}.")
        return 0

    @classmethod
    def remove(cls, control_name: str, ssh_to: str | None = None) -> bool:
        """Takes the second route off the box.

        Args:
            control_name: The box's own name.
            ssh_to: The user's SSH destination for the box.

        Returns:
            bool: True when the box reported it removed.
        """
        try:
            name = cls.server_name(control_name)
        except PublicRouteError as error:
            LOG.error(f"❌ Not removing the public route: {error}")
            return False
        done = RemoteBox._run(
            RemoteBox.ssh(ssh_to or name, AS_ROOT), input_bytes=cls.remove_script().encode()
        )
        return done.returncode == 0 and PUBLIC_REMOVED_MARK in done.stdout

    # -- the PROXY protocol, version 2 -------------------------------------------------------------

    @staticmethod
    def proxy_v2(source: tuple[str, int], destination: tuple[str, int]) -> bytes:
        """A PROXY v2 header for one TCP connection, as haproxy's `send-proxy-v2` writes it.

        Args:
            source: The client's address and port.
            destination: The address and port the client connected to.

        Returns:
            bytes: The header, no extensions.

        Raises:
            PublicRouteError: The addresses are not both IPv4 or both IPv6, or a port is out of range.
        """
        src, dst = ipaddress.ip_address(source[0]), ipaddress.ip_address(destination[0])
        if src.version != dst.version or not all(
            0 <= p <= MAX_PORT for p in (source[1], destination[1])
        ):
            raise PublicRouteError(
                "a PROXY header needs two addresses of one family and valid ports"
            )
        family = _PROXY_V2_TCP4 if src.version == 4 else _PROXY_V2_TCP6  # noqa: PLR2004
        body = src.packed + dst.packed + struct.pack("!HH", source[1], destination[1])
        return PROXY_V2_SIGNATURE + struct.pack("!BBH", _PROXY_V2_PROXY, family, len(body)) + body

    @classmethod
    def read_proxy_v2(cls, data: bytes, peer_host: str) -> tuple[ProxyHeader, bytes]:
        """Reads the PROXY v2 header at the start of a connection (PW-10), refusing all else.

        Args:
            data: The first bytes the listener received.
            peer_host: The address of the TCP peer that sent them (the tunnel's end).

        Returns:
            tuple[ProxyHeader, bytes]: The real client and the bytes after the header.

        Raises:
            PublicRouteError: The peer is not loopback; the data is short, has no header, a wrong
                version, the LOCAL command, a family other than TCP over IPv4 or IPv6, a length
                that is not exactly the address block (no extension is accepted), or an
                unspecified, multicast or broadcast client address.
        """
        try:
            peer = ipaddress.ip_address(peer_host)
        except ValueError as error:
            raise PublicRouteError("the peer is not an address") from error
        mapped = peer.ipv4_mapped if isinstance(peer, ipaddress.IPv6Address) else None
        if not (peer.is_loopback or (mapped is not None and mapped.is_loopback)):
            raise PublicRouteError("a PROXY header is accepted only from the tunnel's loopback")
        if len(data) < _PROXY_V2_FIXED or data[:12] != PROXY_V2_SIGNATURE:
            raise PublicRouteError("no PROXY v2 header")
        command, family, length = struct.unpack("!BBH", data[12:16])
        if command != _PROXY_V2_PROXY:
            raise PublicRouteError("not a PROXY command of version 2")
        if family not in _PROXY_V2_ADDRESS_LENGTH or length != _PROXY_V2_ADDRESS_LENGTH[family]:
            raise PublicRouteError("not TCP over IPv4 or IPv6, or an unexpected length")
        if len(data) < _PROXY_V2_FIXED + length:
            raise PublicRouteError("the PROXY header is cut short")
        body = data[_PROXY_V2_FIXED : _PROXY_V2_FIXED + length]
        size = 4 if family == _PROXY_V2_TCP4 else 16
        src = ipaddress.ip_address(body[:size])
        dst = ipaddress.ip_address(body[size : 2 * size])
        source_port, destination_port = struct.unpack("!HH", body[2 * size :])
        if src.is_unspecified or src.is_multicast or src == ipaddress.ip_address("255.255.255.255"):
            raise PublicRouteError("the client address is not a unicast address")
        header = ProxyHeader(str(src), source_port, str(dst), destination_port)
        return header, data[_PROXY_V2_FIXED + length :]


__all__ = ["RemotePublicRoute"]
