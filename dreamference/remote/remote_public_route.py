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

import hmac
import ipaddress
import logging
import os
import re
import secrets
import shlex
import struct
import tempfile
from pathlib import Path
from typing import Final

from dreamference.remote.remote_box import (
    AS_ROOT,
    HAPROXY_CONFIG,
    SSHD_DROP_IN,
    RemoteBox,
)
from dreamference.remote.remote_proxy_header import ProxyHeader
from dreamference.remote.remote_public_route_error import PublicRouteError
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
# The route secret (PW-10): the PROXY v2 TLV type haproxy adds on the public route (the custom range
# 0xE0 to 0xEF) and the node's listener checks (`ROUTE_TLV` in ragon-rs/web/src/public.rs), its
# length in hex characters (32 random bytes) and the file on the node that holds it (the name
# `SECRET_FILE` of the listener's loader).
ROUTE_TLV_TYPE: Final[str] = "0xE0"
_ROUTE_TLV_KIND: Final[int] = 0xE0
ROUTE_SECRET_HEX: Final[int] = 64
ROUTE_SECRET_FILE: Final[str] = "route-secret"
ROUTE_SECRET_RE: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{64}")
# What the box's scripts print last.
PUBLIC_READY_MARK: Final[str] = "ragon-public-route-ready"
PUBLIC_REMOVED_MARK: Final[str] = "ragon-public-route-removed"
# Marks the generated configuration, so a rerun does not take it for the owner's backup.
ROUTE_MARK: Final[str] = "ragon-public-route"
PREVIOUS_SUFFIX: Final[str] = ".ragon-prev"
MAX_PORT: Final[int] = 0xFFFF
# What the setup notice says about the box's log (PW-48).
LOG_DAYS: Final[int] = 7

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


#: One address may hold this many connections open to the box: without it 2000 idle connections
#: from one host use up `maxconn` and starve the owner's remote control on the same listener.
MAX_CONNECTIONS_PER_SOURCE = 50
PER_SOURCE_CAP = (
    "    stick-table type ipv6 size 100k expire 30s store conn_cur",
    "    tcp-request connection track-sc0 src",
    f"    tcp-request connection reject if {{ sc0_conn_cur ge {MAX_CONNECTIONS_PER_SOURCE} }}",
)


# The route needs haproxy 2.9 or newer (the PROXY v2 TLV server option, PW-64). The script runs this before it
# writes anything on a relay that already has haproxy, and again after it installed one.
HAPROXY_VERSION_CHECK = (
    "set -- $(haproxy -v 2>/dev/null | "
    "sed -n 's/^HA-\\{0,1\\}Proxy version \\([0-9]*\\)\\.\\([0-9]*\\).*/\\1 \\2/p'); "
    'if [ "${1:-0}" -lt 2 ] || { [ "${1:-0}" -eq 2 ] && [ "${2:-0}" -lt 9 ]; }; then '
    "echo 'the public route needs haproxy 2.9 or newer on this box; its configuration was not changed' >&2; "
    # A package this run installed goes again, so a retry starts as a fresh install (and the manifest records it).
    'if [ "${hp:-}" = installed ]; then '
    "if command -v apt-get >/dev/null; then DEBIAN_FRONTEND=noninteractive apt-get purge -y -q haproxy >/dev/null; "
    "else dnf remove -y -q haproxy >/dev/null; fi; hp=present; fi; "
    'rm -rf "$stage"; exit 1; fi'
)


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

    @staticmethod
    def new_route_secret() -> str:
        """A fresh route secret: 32 random bytes as 64 lowercase hex characters.

        Returns:
            str: The secret. Only the node and the box's configuration (root only) hold it.
        """
        return secrets.token_hex(ROUTE_SECRET_HEX // 2)

    @staticmethod
    def route_secret_path() -> Path:
        """Where the node keeps the route secret its listener requires.

        Returns:
            Path: `public/route-secret` under the remote-access folder.
        """
        return RemoteSettings.path("public", ROUTE_SECRET_FILE)

    @classmethod
    def write_route_secret(cls, secret: str) -> bool:
        """Writes the secret to the node's file: owner-only (0600), replaced atomically.

        Args:
            secret: The secret (`new_route_secret` form).

        Returns:
            bool: True when written; False (nothing changed) for a malformed secret or a failed write.
        """
        if not isinstance(secret, str) or not ROUTE_SECRET_RE.fullmatch(secret):
            return False
        path = cls.route_secret_path()
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            Path(path.parent).chmod(0o700)
            descriptor, name = tempfile.mkstemp(dir=path.parent, prefix=".route-secret-")
            try:
                with os.fdopen(descriptor, "w") as handle:
                    handle.write(secret + "\n")
                Path(name).chmod(0o600)
                Path(name).replace(path)
            except OSError:
                Path(name).unlink(missing_ok=True)
                raise
        except OSError as error:
            LOG.error(f"❌ Could not write the route secret: {error}")
            return False
        return True

    @classmethod
    def haproxy_config(
        cls,
        control_name: str,
        public_name: str,
        box_log: bool = True,
        route_secret: str | None = None,
    ) -> str:
        """Haproxy's configuration with the second route.

        Args:
            control_name: The box's own name.
            public_name: The public page's name.
            box_log: False for `--no-box-log` (PW-48): no connection log on the box.
            route_secret: The route secret (`new_route_secret`); with None a fresh one is made, which
                only suits a caller that does not install the file (the installer passes its own).

        Returns:
            str: TCP only. 443: the box's name to the control tunnel port, the public name to the
            second port with `send-proxy-v2`, anything else (another name, no name, no TLS hello)
            refused. 80: everything to the third port with `send-proxy-v2`. Both public routes
            add the route secret as PROXY v2 TLV 0xE0 (the server option `set-proxy-v2-tlv-fmt(0xE0)`
            on the two public server lines after `send-proxy-v2`, haproxy 2.9 or newer as PW-64
            says; only a server with `send-proxy-v2` gets it): the node's listener refuses a header without it (PW-10).

        Raises:
            PublicRouteError: A name is invalid, the names are equal or the secret is malformed.
        """
        control, public = cls.names(control_name, public_name)
        secret = route_secret if route_secret is not None else cls.new_route_secret()
        if not isinstance(secret, str) or not ROUTE_SECRET_RE.fullmatch(secret):
            raise PublicRouteError("the route secret must be 64 lowercase hex characters")
        # Port 80 carries the PROXY header too (PW-10: the node's listeners refuse a connection without
        # it). The node's own port-80 listener must therefore answer the HTTP challenge itself
        # (rows PW2, PW3); a bare ACME client's own port-80 server could not read the header.
        tlv = f"set-proxy-v2-tlv-fmt({ROUTE_TLV_TYPE}) {secret}"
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
                *PER_SOURCE_CAP,
                "    tcp-request inspect-delay 5s",
                "    tcp-request content accept if { req.ssl_hello_type 1 }",
                f"    use_backend node if {{ req.ssl_sni -i {control} }}",
                f"    use_backend public if {{ req.ssl_sni -i {public} }}",
                "    default_backend refuse",
                "frontend ragon_http",
                f"    bind :{BOX_HTTP_PORT}",
                *PER_SOURCE_CAP,
                "    timeout client 30s",
                "    default_backend public_http",
                "backend node",
                f"    server tunnel 127.0.0.1:{BOX_TUNNEL_PORT}",
                "backend public",
                f"    server tunnel 127.0.0.1:{PUBLIC_TUNNEL_PORT} send-proxy-v2 {tlv}",
                "backend public_http",
                "    timeout server 30s",
                f"    server tunnel 127.0.0.1:{PUBLIC_HTTP_TUNNEL_PORT} send-proxy-v2 {tlv}",
                "backend refuse",
                "    tcp-request content reject",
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
    def setup_script(cls, folder: str) -> str:
        """The root script that installs the second route on the box.

        A box `remote setup` already made keeps its tunnel account, drop-in and firewall; a box
        without remote access gets the box half of `remote setup` that the route needs: haproxy,
        the tunnel account, its SSH drop-in and the firewall (PW-11), and nothing of the relay.

        Args:
            folder: Where the archive was staged (`RemoteBox.upload_command`).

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
                "hp=present; ok=no",
                # Whatever stops the script before its end puts back a package this run installed and
                # removes the staged files: the manifest (written last) then never records a half setup.
                'trap \'if [ "$ok" != yes ]; then if [ "$hp" = installed ]; then '
                "if command -v apt-get >/dev/null; then DEBIAN_FRONTEND=noninteractive apt-get purge -y -q haproxy "
                '>/dev/null 2>&1; else dnf remove -y -q haproxy >/dev/null 2>&1; fi; fi; rm -rf "$stage"; fi\' EXIT',
                f"if command -v haproxy >/dev/null; then {HAPROXY_VERSION_CHECK}; fi",
                f"manifest={BOX_RELAY_DIR}/MANIFEST",
                'if [ -f "$manifest" ]; then fresh=no; else fresh=yes; fi',
                "if ! command -v haproxy >/dev/null; then",
                "  if command -v apt-get >/dev/null; then DEBIAN_FRONTEND=noninteractive apt-get update -q && "
                "DEBIAN_FRONTEND=noninteractive apt-get install -y -q haproxy; else dnf install -y -q haproxy; fi",
                "  hp=installed",
                "fi",
                HAPROXY_VERSION_CHECK,
                'haproxy -c -q -f "$stage"/haproxy.cfg',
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
                # The configuration holds the route secret: root only (haproxy reads it before it drops privileges).
                f'install -m 0600 -o root "$stage"/haproxy.cfg {cfg}',
                "systemctl enable haproxy",
                "if ! systemctl restart haproxy; then",
                f"  cp -p {cfg}{PREVIOUS_SUFFIX} {cfg}; systemctl restart haproxy || true",
                "  echo 'haproxy did not start with the public route; the previous one is back' >&2; exit 1; fi",
                f'install -m 0600 -o {user} "$stage"/authorized_keys /var/lib/{user}/.ssh/authorized_keys',
                'fw=""',
                f'ports="{BOX_HTTP_PORT}/tcp"; [ "$fresh" = no ] || ports="{BOX_HTTP_PORT}/tcp {BOX_PUBLIC_PORT}/tcp"',
                "if command -v ufw >/dev/null && ufw status | grep -q '^Status: active'; then",
                '  for rule in $ports; do ufw allow "$rule" >/dev/null; done',
                "  fw=ufw",
                "elif command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then",
                '  for rule in $ports; do firewall-cmd --quiet --permanent --add-port="$rule"; done',
                "  firewall-cmd --quiet --reload",
                "  fw=firewalld",
                "fi",
                # The manifest comes last, in one step: a setup that stopped earlier left none, so the
                # retry still counts as a first install and opens the HTTPS port.
                'if [ "$fresh" = yes ]; then',
                f"  install -d -m 0755 {BOX_RELAY_DIR}; echo 'public_only=yes' > \"$manifest\"; fi",
                'if [ "$hp" = installed ]; then echo \'haproxy=installed\' >> "$manifest"',
                'elif [ "$fresh" = yes ]; then echo \'haproxy=present\' >> "$manifest"; fi',
                '[ -z "$fw" ] || echo "public_firewall=$fw" >> "$manifest"',
                'ok=yes; rm -rf "$stage"',
                f"echo {PUBLIC_READY_MARK}",
                "",
            ]
        )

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
                "set -u",
                f"manifest={BOX_RELAY_DIR}/MANIFEST",
                'has() { grep -qx "$1" "$manifest" 2>/dev/null; }',
                f"if [ -f {cfg}{PREVIOUS_SUFFIX} ]; then mv -f {cfg}{PREVIOUS_SUFFIX} {cfg}; fi",
                f'if [ -f {keys} ]; then sed -i -E \'s/,permitlisten="127\\.0\\.0\\.1:{PUBLIC_TUNNEL_PORT}"|'
                f',permitlisten="127\\.0\\.0\\.1:{PUBLIC_HTTP_TUNNEL_PORT}"//g\' {keys}; fi',
                "if has public_firewall=ufw; then",
                f"  ufw delete allow {ports} >/dev/null 2>&1",
                "elif has public_firewall=firewalld; then",
                f"  firewall-cmd --quiet --permanent --remove-port={ports}",
                "  firewall-cmd --quiet --reload",
                "fi",
                "if has public_only=yes; then",
                "  if has public_firewall=ufw; then ufw delete allow "
                f"{BOX_PUBLIC_PORT}/tcp >/dev/null 2>&1; fi",
                "  if has public_firewall=firewalld; then firewall-cmd --quiet --permanent --remove-port="
                f"{BOX_PUBLIC_PORT}/tcp; firewall-cmd --quiet --reload; fi",
                "  if has haproxy=installed; then",
                "    systemctl disable --now haproxy 2>/dev/null",
                "    if command -v apt-get >/dev/null; then DEBIAN_FRONTEND=noninteractive apt-get purge -y -q "
                "haproxy >/dev/null; else dnf remove -y -q haproxy >/dev/null; fi",
                "  fi",
                f"  if [ -f {cfg}.ragon-orig ]; then mv -f {cfg}.ragon-orig {cfg}; fi",
                f"  rm -f {SSHD_DROP_IN}",
                "  sshd -t && { systemctl reload ssh 2>/dev/null || systemctl reload sshd; }",
                f"  pkill -u {user} 2>/dev/null; userdel -r {user} 2>/dev/null",
                f"  rm -rf {BOX_RELAY_DIR}",
                "  systemctl restart haproxy 2>/dev/null",
                "else",
                '  if [ -f "$manifest" ]; then sed -i \'/^public_firewall=/d\' "$manifest"; fi',
                "  systemctl restart haproxy 2>/dev/null",
                "fi",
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
            secret = cls.new_route_secret()
            config = cls.haproxy_config(control_name, public_name, box_log, secret)
            line = cls.authorized_line(tunnel_public_key)
        except PublicRouteError as error:
            LOG.error(f"❌ Not setting up the public route: {error}")
            return False
        destination = ssh_to or control_name
        archive = RemoteBox.stage(
            {
                "haproxy.cfg": config.encode(),
                "authorized_keys": (line + "\n").encode(),
                "sshd-tunnel.conf": RemoteBox.sshd_drop_in().encode(),
            }
        )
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
            RemoteBox.ssh(destination, AS_ROOT), input_bytes=cls.setup_script(folder).encode()
        )
        if done.returncode != 0 or PUBLIC_READY_MARK not in done.stdout:
            LOG.error(
                f"❌ The public route on {control_name} failed:\n"
                f"{(done.stderr or done.stdout).strip()[-800:]}"
            )
            return False
        # The node learns the secret only after the box runs with it; if this write fails the box
        # and the node disagree and the listener refuses every connection (fail closed).
        if not cls.write_route_secret(secret):
            LOG.error(
                "❌ The box runs the public route, but the route secret could not be saved on this "
                "node; the public page refuses every visitor until `web public setup` is run again."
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
            return 1
        if not cls.setup(control, public, key, ssh_to, box_log):
            return 1
        print(
            f"✅ The public route for {public} is set up on {control}; nothing listens on this node yet."
        )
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
    def proxy_v2(
        source: tuple[str, int], destination: tuple[str, int], route_secret: str | None = None
    ) -> bytes:
        """A PROXY v2 header for one TCP connection, as haproxy's `send-proxy-v2` writes it.

        Args:
            source: The client's address and port.
            destination: The address and port the client connected to.
            route_secret: When given, added as the route TLV 0xE0 (what `set-proxy-v2-tlv-fmt` does).

        Returns:
            bytes: The header; no extension without `route_secret`.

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
        if route_secret is not None:
            value = route_secret.encode("ascii")
            body += struct.pack("!BH", _ROUTE_TLV_KIND, len(value)) + value
        return PROXY_V2_SIGNATURE + struct.pack("!BBH", _PROXY_V2_PROXY, family, len(body)) + body

    @staticmethod
    def _require_loopback_peer(peer_host: str) -> None:
        """Refuses a TCP peer that is not the tunnel's loopback end."""
        try:
            peer = ipaddress.ip_address(peer_host)
        except ValueError as error:
            raise PublicRouteError("the peer is not an address") from error
        mapped = peer.ipv4_mapped if isinstance(peer, ipaddress.IPv6Address) else None
        if not (peer.is_loopback or (mapped is not None and mapped.is_loopback)):
            raise PublicRouteError("a PROXY header is accepted only from the tunnel's loopback")

    @staticmethod
    def _require_route_secret(body: bytes, address_length: int, route_secret: str) -> None:
        """Refuses a header whose 0xE0 TLV is not exactly the route secret."""
        kind, size_tlv = struct.unpack("!BH", body[address_length : address_length + 3])
        value = body[address_length + 3 :]
        if (
            kind != _ROUTE_TLV_KIND
            or size_tlv != len(value)
            or not hmac.compare_digest(value, route_secret.encode("ascii"))
        ):
            raise PublicRouteError("the route secret is missing or wrong")

    @classmethod
    def read_proxy_v2(
        cls, data: bytes, peer_host: str, route_secret: str | None = None
    ) -> tuple[ProxyHeader, bytes]:
        """Reads the PROXY v2 header at the start of a connection (PW-10), refusing all else.

        Args:
            data: The first bytes the listener received.
            peer_host: The address of the TCP peer that sent them (the tunnel's end).
            route_secret: When given, the header must carry exactly one TLV, 0xE0, equal to it (the
                node's listener); when None no extension is accepted.

        Returns:
            tuple[ProxyHeader, bytes]: The real client and the bytes after the header.

        Raises:
            PublicRouteError: The peer is not loopback; the data is short, has no header, a wrong
                version, the LOCAL command, a family other than TCP over IPv4 or IPv6, a length
                that is not exactly the address block (no extension is accepted), or an
                unspecified, multicast or broadcast client address.
        """
        cls._require_loopback_peer(peer_host)
        if len(data) < _PROXY_V2_FIXED or data[:12] != PROXY_V2_SIGNATURE:
            raise PublicRouteError("no PROXY v2 header")
        command, family, length = struct.unpack("!BBH", data[12:16])
        if command != _PROXY_V2_PROXY:
            raise PublicRouteError("not a PROXY command of version 2")
        if family not in _PROXY_V2_ADDRESS_LENGTH:
            raise PublicRouteError("not TCP over IPv4 or IPv6, or an unexpected length")
        address_length = _PROXY_V2_ADDRESS_LENGTH[family]
        expected = address_length
        if route_secret is not None:
            if not isinstance(route_secret, str) or not ROUTE_SECRET_RE.fullmatch(route_secret):
                raise PublicRouteError("no usable route secret: every header is refused")
            expected += 3 + len(route_secret)
        if length != expected:
            raise PublicRouteError("not TCP over IPv4 or IPv6, or an unexpected length")
        if len(data) < _PROXY_V2_FIXED + length:
            raise PublicRouteError("the PROXY header is cut short")
        body = data[_PROXY_V2_FIXED : _PROXY_V2_FIXED + length]
        if route_secret is not None:
            cls._require_route_secret(body, address_length, route_secret)
            body = body[:address_length]
        size = 4 if family == _PROXY_V2_TCP4 else 16
        src = ipaddress.ip_address(body[:size])
        dst = ipaddress.ip_address(body[size : 2 * size])
        source_port, destination_port = struct.unpack("!HH", body[2 * size :])
        if src.is_unspecified or src.is_multicast or src == ipaddress.ip_address("255.255.255.255"):
            raise PublicRouteError("the client address is not a unicast address")
        header = ProxyHeader(str(src), source_port, str(dst), destination_port)
        return header, data[_PROXY_V2_FIXED + length :]


__all__ = ["RemotePublicRoute"]
