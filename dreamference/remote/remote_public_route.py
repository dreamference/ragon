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
import stat
import struct
import tempfile
from contextlib import ExitStack
from pathlib import Path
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
            path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            cls._publish_secret(path, secret)
        except OSError as error:
            LOG.error(f"❌ Could not write the route secret: {error}")
            return False
        return True

    @classmethod
    def read_route_secret(cls) -> str | None:
        """Reads the node's route secret back: never through a link, bounded, validated.

        Returns:
            str | None: The secret, or None when the file is absent, a link, not a regular file,
            larger than the secret's own size or not a well-formed secret (fail closed).
        """
        limit = ROUTE_SECRET_HEX + 2
        try:
            descriptor = os.open(cls.route_secret_path(), os.O_RDONLY | os.O_NOFOLLOW)
        except OSError:
            return None
        try:
            with os.fdopen(descriptor, "rb") as handle:
                if not stat.S_ISREG(os.fstat(handle.fileno()).st_mode):
                    return None
                data = handle.read(limit + 1)
        except OSError:
            return None
        if len(data) > limit:
            return None
        text = data.decode("ascii", errors="replace").strip()
        return text if ROUTE_SECRET_RE.fullmatch(text) else None

    @staticmethod
    def _publish_secret(path: Path, secret: str) -> None:
        """Publish a complete private credential in its directory."""
        if os.open not in os.supports_dir_fd:
            if path.parent.is_symlink() or path.parent.is_junction():
                raise OSError("the route-secret directory is a link")
            descriptor, name = tempfile.mkstemp(dir=path.parent, prefix=".route-secret-")
            try:
                with os.fdopen(descriptor, "w") as handle:
                    handle.write(secret + "\n")
                Path(name).replace(path)
            finally:
                Path(name).unlink(missing_ok=True)
            return
        with ExitStack() as cleanup:
            directory = os.open(path.parent, os.O_DIRECTORY | os.O_NOFOLLOW)
            cleanup.callback(os.close, directory)
            os.fchmod(directory, 0o700)
            name = ".route-secret-" + secrets.token_hex(16)
            descriptor = os.open(
                name, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600, dir_fd=directory
            )
            try:
                with os.fdopen(descriptor, "w") as handle:
                    handle.write(secret + "\n")
                os.replace(name, path.name, src_dir_fd=directory, dst_dir_fd=directory)
            except OSError:
                os.unlink(name, dir_fd=directory)
                raise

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
            add the credential with the server option `set-proxy-v2-tlv-fmt` (PW-10).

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
                f"    server tunnel 127.0.0.1:{PUBLIC_TUNNEL_PORT} send-proxy-v2 "
                f"set-proxy-v2-tlv-fmt({ROUTE_TLV_TYPE}) {secret}",
                "backend public_http",
                "    timeout server 30s",
                f"    server tunnel 127.0.0.1:{PUBLIC_HTTP_TUNNEL_PORT} send-proxy-v2 "
                f"set-proxy-v2-tlv-fmt({ROUTE_TLV_TYPE}) {secret}",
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
        retention = cls._log_retention(box_log)
        return (
            cls._box_preamble()
            + f"""
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
tar -xzf {shlex.quote(folder)}/stage.tgz -C "$stage"
rm -rf {shlex.quote(folder)}
if [ ! -d "$state" ]; then mkdir -m 0700 "$state"; fi
if ! command -v haproxy >/dev/null; then
    touch "$state/package"
    if command -v apt-get >/dev/null; then
        DEBIAN_FRONTEND=noninteractive apt-get update -q
        DEBIAN_FRONTEND=noninteractive apt-get install -y -q haproxy
    else
        dnf install -y -q haproxy
    fi
fi
haproxy -c -q -f "$stage"/haproxy.cfg
if [ ! -d "$state/original" ]; then
    if grep -Fq "{ROUTE_MARK}" "$cfg" 2>/dev/null; then exit 1; fi
    saved=$(mktemp -d "$state/snapshot.XXXXXXXX")
    for item in cfg drop keys rsyslog logrotate; do
        eval 'path=$'"$item"
        if [ -L "$path" ]; then exit 1; fi
        if [ -e "$path" ]; then
            [ -f "$path" ]
            cp -p "$path" "$saved/$item"
        fi
    done
    if [ ! -f "$manifest" ]; then touch "$saved/fresh"; fi
    if ! id -u "$user" >/dev/null 2>&1; then touch "$saved/new_user"; fi
    if systemctl is-active --quiet haproxy; then touch "$saved/active"; fi
    if systemctl is-enabled --quiet haproxy; then touch "$saved/enabled"; fi
    mv -T "$saved" "$state/original"
fi
if ! id -u "$user" >/dev/null 2>&1; then
    useradd --system --create-home --home-dir /var/lib/{BOX_TUNNEL_USER} --shell /usr/sbin/nologin "$user"
fi
before=$(sshd -T -C user=root,host=localhost,addr=127.0.0.1)
{retention}publish "$stage"/haproxy.cfg "$cfg" 0600
systemctl enable haproxy
if ! systemctl restart haproxy; then
    restore cfg "$cfg"
    if [ -f "$state/original/active" ]; then systemctl restart haproxy; fi
    exit 1
fi
publish "$stage"/authorized_keys "$keys" 0644
echo "    AuthorizedKeysFile $keys" >> "$stage"/sshd-tunnel.conf
publish "$stage"/sshd-tunnel.conf "$drop" 0644
if ! sshd -t || ! after=$(sshd -T -C user=root,host=localhost,addr=127.0.0.1) || [ "$after" != "$before" ]; then
    restore drop "$drop"
    exit 1
fi
systemctl reload ssh 2>/dev/null || systemctl reload sshd
ports="{BOX_HTTP_PORT}/tcp"
if [ -f "$state/original/fresh" ]; then ports="$ports {BOX_PUBLIC_PORT}/tcp"; fi
if command -v ufw >/dev/null; then fw_status=$(LC_ALL=C ufw status); else fw_status=; fi
if echo "$fw_status" | grep -qx 'Status: active'; then
    for rule in $ports; do
        rules=$(LC_ALL=C ufw show added)
        if echo "$rules" | grep -Eq "^ufw allow $rule( comment |$)"; then continue; fi
        touch "$state/ufw-${{rule%/tcp}}"
        ufw allow "$rule"
    done
elif command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null; then
    for rule in $ports; do
        if firewall-cmd --quiet --permanent --query-port="$rule"; then continue; else [ "$?" = 1 ]; fi
        touch "$state/firewalld-${{rule%/tcp}}"
        firewall-cmd --quiet --permanent --add-port="$rule"
    done
    firewall-cmd --quiet --reload
fi
echo {PUBLIC_READY_MARK}
"""
        )

    @staticmethod
    def _log_retention(box_log: bool) -> str:
        """The setup script's lines that arrange (or take away) haproxy's log retention.

        Args:
            box_log: False for `--no-box-log`: the log rules of an earlier setup are taken away
                and the log deleted. True: rsyslog and logrotate keep the log `LOG_DAYS` days;
                where that cannot be arranged the script stops (fail closed) with the previous
                rules put back.

        Returns:
            str: Shell text for the f-string of `setup_script` (braces already doubled there).
        """
        if not box_log:
            return f"""rm -f "$rsyslog" "$logrotate" "$logfile" "$logfile".*
if command -v rsyslogd >/dev/null; then systemctl restart rsyslog 2>/dev/null || true; fi
"""
        install = (
            "if command -v apt-get >/dev/null; then "
            "DEBIAN_FRONTEND=noninteractive apt-get update -q && "
            "DEBIAN_FRONTEND=noninteractive apt-get install -y -q rsyslog logrotate; "
            "else dnf install -y -q rsyslog logrotate; fi"
        )
        return f"""if ! command -v rsyslogd >/dev/null || ! command -v logrotate >/dev/null; then
    if ! command -v rsyslogd >/dev/null; then touch "$state/rsyslog-package"; fi
    {install}
fi
old="$stage"/old-rules
mkdir "$old"
for item in rsyslog logrotate; do
    eval 'path=$'"$item"
    if [ -L "$path" ]; then exit 1; fi
    if [ -f "$path" ]; then cp -p "$path" "$old/$item"; fi
done
undo_rules() {{
    for item in rsyslog logrotate; do
        eval 'path=$'"$item"
        if [ -f "$old/$item" ]; then
            tmp=$(mktemp "$path.XXXXXXXX")
            if cp -p "$old/$item" "$tmp" && mv -fT "$tmp" "$path"; then :; else rm -f "$tmp"; fi
        else
            rm -f "$path"
        fi
    done
}}
if ! publish "$stage"/rsyslog.conf "$rsyslog" 0644 || ! publish "$stage"/logrotate.conf "$logrotate" 0644; then
    undo_rules
    exit 1
fi
if ! rsyslogd -N1 -q || ! logrotate -d "$logrotate" >/dev/null 2>&1; then
    undo_rules
    exit 1
fi
systemctl enable rsyslog >/dev/null 2>&1 || true
if ! systemctl restart rsyslog; then
    undo_rules
    systemctl restart rsyslog || true
    exit 1
fi
"""

    @staticmethod
    def _box_preamble() -> str:
        """Serialize public-route changes and keep snapshots outside the tunnel account's home."""
        return f"""set -eu
umask 077
state=/opt/ragon-public-route
manifest={BOX_RELAY_DIR}/MANIFEST
cfg={HAPROXY_CONFIG}
drop={SSHD_DROP_IN}
keys=/etc/ssh/ragon-public-authorized_keys
user={BOX_TUNNEL_USER}
rsyslog={RSYSLOG_DROP_IN}
logrotate={LOGROTATE_FILE}
logfile={BOX_LOG_FILE}
exec 9</opt
flock -x 9
[ ! -L "$state" ]
publish() {{
    tmp=$(mktemp "$2.XXXXXXXX")
    if install -m "$3" "$1" "$tmp" && mv -fT "$tmp" "$2"; then return 0; fi
    rm -f "$tmp"
    return 1
}}
restore() {{
    if [ -f "$state/original/$1" ]; then
        tmp=$(mktemp "$2.XXXXXXXX")
        if ! cp -p "$state/original/$1" "$tmp" || ! mv -fT "$tmp" "$2"; then rm -f "$tmp"; return 1; fi
    else
        rm -f "$2"
    fi
}}
"""

    @classmethod
    def remove_script(cls) -> str:
        """Restore saved resources and retire the journal only after all services recover."""
        return (
            cls._box_preamble()
            + f"""
if [ ! -d "$state/original" ] && grep -Fq "{ROUTE_MARK}" "$cfg" 2>/dev/null; then exit 1; fi
if [ -d "$state/original" ]; then
    restore cfg "$cfg"
    if [ -f "$state/original/active" ]; then
        haproxy -c -q -f "$cfg"
        systemctl restart haproxy
    else
        systemctl stop haproxy
    fi
    if [ ! -f "$state/original/enabled" ]; then systemctl disable haproxy; fi
    restore drop "$drop"
    sshd -t
    systemctl reload ssh 2>/dev/null || systemctl reload sshd
    restore keys "$keys"
    restore rsyslog "$rsyslog"
    restore logrotate "$logrotate"
    rm -f "$logfile" "$logfile".*
    for port in {BOX_HTTP_PORT} {BOX_PUBLIC_PORT}; do
        if [ -f "$state/ufw-$port" ]; then
            rules=$(LC_ALL=C ufw show added)
            if echo "$rules" | grep -Eq "^ufw allow $port/tcp( comment |$)"; then ufw delete allow "$port/tcp"; fi
            rm "$state/ufw-$port"
        fi
        if [ -f "$state/firewalld-$port" ]; then
            if firewall-cmd --quiet --permanent --query-port="$port/tcp"; then
                firewall-cmd --quiet --permanent --remove-port="$port/tcp"
            else
                [ "$?" = 1 ]
            fi
            firewall-cmd --quiet --reload
            rm "$state/firewalld-$port"
        fi
    done
    if [ -f "$state/original/new_user" ] && id -u "$user" >/dev/null 2>&1; then userdel -r "$user"; fi
fi
if [ -f "$state/package" ] && command -v haproxy >/dev/null; then
    if command -v apt-get >/dev/null; then
        DEBIAN_FRONTEND=noninteractive apt-get purge -y -q haproxy
    else
        dnf remove -y -q haproxy
    fi
fi
if [ -f "$state/rsyslog-package" ] && command -v rsyslogd >/dev/null; then
    systemctl disable --now rsyslog
    if command -v apt-get >/dev/null; then
        DEBIAN_FRONTEND=noninteractive apt-get purge -y -q rsyslog
    else
        dnf remove -y -q rsyslog
    fi
elif command -v rsyslogd >/dev/null; then
    systemctl restart rsyslog
fi
rm -rf "$state"
echo {PUBLIC_REMOVED_MARK}
"""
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
        from dreamference.remote.remote_access import RemoteAccess

        if ssh_to is not None and RemoteAccess.ssh_destination_problem(ssh_to):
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
                f"{(done.stderr or done.stdout).replace(secret, '[redacted]').strip()[-800:]}"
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
        from dreamference.remote.remote_access import RemoteAccess

        if ssh_to is not None and RemoteAccess.ssh_destination_problem(ssh_to):
            return False
        done = RemoteBox._run(
            RemoteBox.ssh(ssh_to or name, AS_ROOT), input_bytes=cls.remove_script().encode()
        )
        return done.returncode == 0 and PUBLIC_REMOVED_MARK in done.stdout

    # -- the PROXY protocol, version 2 -------------------------------------------------------------

    @classmethod
    def proxy_v2(
        cls, source: tuple[str, int], destination: tuple[str, int], route_secret: str | None = None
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
        body += cls._route_tag(route_secret)
        return PROXY_V2_SIGNATURE + struct.pack("!BBH", _PROXY_V2_PROXY, family, len(body)) + body

    @staticmethod
    def _route_tag(secret: str | None) -> bytes:
        """Serialize the optional private route TLV."""
        if secret is None:
            return b""
        if not isinstance(secret, str) or not ROUTE_SECRET_RE.fullmatch(secret):
            raise PublicRouteError("no usable route credential")
        return struct.pack("!BH", _ROUTE_TLV_KIND, len(secret)) + secret.encode("ascii")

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
        if family not in _PROXY_V2_ADDRESS_LENGTH:
            raise PublicRouteError("not TCP over IPv4 or IPv6, or an unexpected length")
        address_length = _PROXY_V2_ADDRESS_LENGTH[family]
        tag = cls._route_tag(route_secret)
        if length != address_length + len(tag) or len(data) < _PROXY_V2_FIXED + length:
            raise PublicRouteError("the PROXY header has an unexpected length")
        end = _PROXY_V2_FIXED + address_length
        if not hmac.compare_digest(data[end : _PROXY_V2_FIXED + length], tag):
            raise PublicRouteError("the route credential is missing or wrong")
        body = data[_PROXY_V2_FIXED:end]
        size = 4 if family == _PROXY_V2_TCP4 else 16
        src = ipaddress.ip_address(body[:size])
        dst = ipaddress.ip_address(body[size : 2 * size])
        source_port, destination_port = struct.unpack("!HH", body[2 * size :])
        if src.is_unspecified or src.is_multicast or src == ipaddress.ip_address("255.255.255.255"):
            raise PublicRouteError("the client address is not a unicast address")
        header = ProxyHeader(str(src), source_port, str(dst), destination_port)
        return header, data[_PROXY_V2_FIXED + length :]


__all__ = ["RemotePublicRoute"]
