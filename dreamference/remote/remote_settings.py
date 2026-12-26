"""Where remote access keeps its files, and what it pins (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §2, §3).

Everything the node holds for the overlay lives under `~/.config/dreamference/remote/`: the node's
certificate authority, the control plane's configuration and data, the relay's shared secret, the
management token, the reverse tunnel's key and `remote.json`, the one file that says remote access is
set up (the box's DNS name, the node's overlay name, the overlay's domain). No address is written
anywhere: the box is reached by its name, the node by its overlay name.

NetBird is used as published, pinned by version and digest: the combined server image on the node,
the relay binary for the box (taken from the relay image's per-architecture manifest and checked by
SHA-256 on the node and again on the box), and the client's release archive for the node's own peer.
"""

import contextlib
import ipaddress
import json
import os
import tempfile
from pathlib import Path
from typing import Any, Final

from dreamference.node.service_key import set_windows_acl
from dreamference.remote.remote_record_error import RemoteRecordError
from dreamference.remote.remote_record_schema import DNS_LABEL, RemoteRecordSchema

NETBIRD_VERSION: Final[str] = "0.80.0"

# The combined server (management, signal and the embedded STUN/relay, the last two switched off by
# the external relay and STUN settings), the multi-architecture index pinned by digest.
SERVER_IMAGE: Final[str] = (
    "netbirdio/netbird-server:0.80.0"
    "@sha256:05b3d8d6d056e5062a2965d4d6e5d6d83f09f2bf9133947a8e5972e0e0e7a261"
)

# The relay for the box, by architecture: the per-platform manifest of `netbirdio/relay:0.80.0`
# (index sha256:1aff236d…) and the SHA-256 of `/go/bin/netbird-relay` inside it, a static binary.
RELAY_IMAGES: Final[dict[str, str]] = {
    "amd64": "netbirdio/relay@sha256:0ca78fc0d47d8534e3c23e679ba46d0d6dc95ac777a4ae3c3a56013799232fad",
    "arm64": "netbirdio/relay@sha256:fc86b094604812d8c97e082aa25c2bd959b25265582b75691f687b63eadb52ea",
}
RELAY_BINARY_SHA256: Final[dict[str, str]] = {
    "amd64": "8fbaf4085cb98db91e5538b443941c3b097b56441c7d150e8c92618bf3b62c92",
    "arm64": "394997a910bb256d4f8f86f215a9ff086927fae6e69f8cdbdcf43d9e4382a3f7",
}
RELAY_BINARY_IN_IMAGE: Final[str] = "/go/bin/netbird-relay"

# NetBird's client for the node's own peer, from netbird_0.80.0_checksums.txt.
CLIENT_ARCHIVES: Final[dict[str, str]] = {
    "amd64": "47ffaba4fc3929f31795bd6c5232d6c29744d3169e2c93e6d9c84624f0ef6405",
    "arm64": "8cbd99fa068a7b0f3968b2d31dc341acc17dd1e97c3053e61ed5905dbdae7341",
}
CLIENT_URL: Final[str] = (
    "https://github.com/netbirdio/netbird/releases/download/v{version}/netbird_{version}_linux_{arch}.tar.gz"
)

# The public certificate for the box's name (owner's decision, spec §15): lego, the ACME
# client, pinned by release and SHA-256 (lego_5.5.2_checksums.txt), run as the user with a DNS-01
# challenge in the owner's Cloudflare zone. The key and the certificate stay on the node.
LEGO_VERSION: Final[str] = "5.5.2"
LEGO_ARCHIVES: Final[dict[str, str]] = {
    "amd64": "2a35505089e7772c92e1e9ac144df91151ef2eca8568630db0ff91fca06d9bef",
    "arm64": "15b14ec2ab14fde69cc8396eb0204c5ce4327e31a486953225a6059b26db3e8c",
}
LEGO_URL: Final[str] = (
    "https://github.com/go-acme/lego/releases/download/v{version}/lego_v{version}_linux_{arch}.tar.gz"
)
ACME_PRODUCTION: Final[str] = "https://acme-v02.api.letsencrypt.org/directory"
ACME_STAGING: Final[str] = "https://acme-staging-v02.api.letsencrypt.org/directory"
# The Cloudflare API token with DNS edit on the zone (the owner's file, never printed).
CLOUDFLARE_TOKEN_FILE: Final[str] = "~/.config/dreamference/cloudflare-token"
CLOUDFLARE_API: Final[str] = "https://api.cloudflare.com/client/v4"
# Renewed when fewer days remain (or earlier when the CA's renewal information asks).
PUBLIC_RENEW_DAYS: Final[int] = 30
CERTIFICATE_SERVICE_UNIT: Final[str] = "ragon-remote-certificate.service"
CERTIFICATE_TIMER_UNIT: Final[str] = "ragon-remote-certificate.timer"
CERTIFICATE_ALERT_UNIT: Final[str] = "ragon-remote-certificate-alert.service"
# The relay's own certificate (spec §15.5): its own name, its own ACME account in lego's folder, and
# the keys of remote.json that record it. Only the certificate and key go to the box.
RELAY_LABEL: Final[str] = "relay"
RELAY_ACCOUNT_ID: Final[str] = "ragon-relay"

# The overlay's DNS domain: NetBird's default (the user's decision).
OVERLAY_DOMAIN: Final[str] = "netbird.selfhosted"

# On the node: the control plane listens on loopback only; the reverse tunnel is its one way in.
SERVER_CONTAINER: Final[str] = "dreamference-remote"
CONTROL_PLANE_PORT: Final[int] = 33443
# The container's network is internal, so the control plane has no route out of this machine: no
# metrics, no GeoLite download, nothing, because nothing can be reached (merged). The host
# and the tunnel reach it through a loopback proxy on CONTROL_PLANE_PORT, as the Matrix homeserver.
CONTROL_NETWORK: Final[str] = "dreamference-remote"
CONTROL_SUBNET: Final[str] = "172.31.232.0/24"
CONTROL_ADDRESS: Final[str] = "172.31.232.10"
CONTROL_LISTEN_PORT: Final[int] = 443
PROXY_SOCKET_UNIT: Final[str] = "ragon-remote-control.socket"
PROXY_SERVICE_UNIT: Final[str] = "ragon-remote-control.service"
SOCKET_PROXYD: Final[str] = "/usr/lib/systemd/systemd-socket-proxyd"
# A box name of three labels or more is scoped to its parent (`remote.dreamference.ai` →
# `dreamference.ai`), so a later box under the same domain needs no new CA; a shorter one to itself.
SCOPE_PARENT_MIN_LABELS: Final[int] = 3
# On the box: where the tunnel lands (loopback), the public port haproxy listens on, the relay's
# port (TCP for WebSocket, UDP for QUIC) and STUN's.
BOX_TUNNEL_PORT: Final[int] = 8443
BOX_PUBLIC_PORT: Final[int] = 443
RELAY_PORT: Final[int] = 33080
STUN_PORT: Final[int] = 3478
# The unprivileged account on the box that may do nothing but hold the tunnel's listener.
BOX_TUNNEL_USER: Final[str] = "ragon-tunnel"
# The key line sshd reads while the box has the public page's route.
BOX_PUBLIC_KEYS: Final[str] = "/etc/ssh/ragon-public-authorized_keys"
BOX_RELAY_DIR: Final[str] = "/opt/ragon-relay"

# On the node's LAN, while `ragon-admin remote code` waits for one client.
ENROL_PORT: Final[int] = 3190
ENROL_PATH: Final[str] = "/ragon/enrol"
CODE_MINUTES: Final[int] = 10
CODE_ATTEMPTS: Final[int] = 10
SETUP_KEY_MINUTES: Final[int] = 10
# A key for a machine at another site (`code --bundle-file --ttl`): still one use, but it may wait for
# the owner to get to the machine; it expires by itself, which is how an unused one is revoked.
SETUP_KEY_MAX_MINUTES: Final[int] = 24 * 60

TUNNEL_UNIT: Final[str] = "ragon-remote-tunnel.service"

# The hooks listener sits on 8445: 8444 and 8480 are the public page route's box ports (remote_public_route).
# The hooks name (KakaoTalk's inbound path, specs/DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md §4):
# `hooks.<parent domain>`, its own ACME account, TLS ending in `ragon chat serve` on the node's
# loopback port, reached through a second reverse-tunnel port on the box.
HOOKS_LABEL: Final[str] = "hooks"
HOOKS_ACCOUNT_ID: Final[str] = "ragon-hooks"
HOOKS_PORT: Final[int] = 3110
SWITCH_FILE: Final[str] = "hooks.json"  # the listener's switch


# Not 8444: that is the public route's listener (send-proxy-v2 with the route TLV).
BOX_HOOKS_TUNNEL_PORT: Final[int] = 8445

# The node's own peer name in the overlay: its id, so the name is the node's and nobody else's.
IPV6_COLON: Final[str] = ":"
DOT: Final[str] = "."
NODE_PEER_PREFIX: Final[str] = "ragon-"
NODE_PEER_PREFIXES: Final = (NODE_PEER_PREFIX, "mightling-")


class RemoteSettings:
    """The folder, the pins and `remote.json`."""

    @classmethod
    def folder(cls) -> Path:
        """The remote-access folder.

        Returns:
            Path: `~/.config/dreamference/remote`, computed at call time (tests move `HOME`).
        """
        return Path("~/.config/dreamference/remote").expanduser()

    @classmethod
    def path(cls, *parts: str) -> Path:
        """A path under the remote-access folder.

        Args:
            *parts: A path under the folder.

        Returns:
            Path: That path.
        """
        return cls.folder().joinpath(*parts)

    @classmethod
    def read(cls) -> dict[str, Any] | None:
        """Reads `remote.json`.

        Returns:
            Optional[Dict[str, Any]]: `remote.json`, or None when there is none: remote access is
            not set up. The hooks fields are not judged here: `RemoteHooksRecord` does it, and
            `remote hooks off` can repair them.

        Raises:
            RemoteRecordError: It is there and is unreadable, broken, or one of its fields is
                malformed (`RemoteRecordSchema.BOX`).
        """
        value = cls.read_object("remote.json")
        fault = None if value is None else RemoteRecordSchema.box_fault(value)
        if fault is not None:
            raise RemoteRecordError(f"remote.json cannot be read: {fault} is malformed or missing")
        return value

    @classmethod
    def read_switch(cls) -> bool | None:
        """The hooks listener's switch, `hooks.json`.

        Returns:
            bool | None: On or off; None when it was never written.

        Raises:
            RemoteRecordError: It is there and is unreadable, broken or malformed.
        """
        value = cls.read_switch_record()
        return None if value is None else value["enabled"]

    @classmethod
    def read_switch_record(cls) -> dict[str, Any] | None:
        """All that `hooks.json` holds: the switch, and while it is on the name and the port.

        Returns:
            dict[str, Any] | None: The object, or None when it was never written.

        Raises:
            RemoteRecordError: It is there and is unreadable, broken or malformed.
        """
        value = cls.read_object(SWITCH_FILE)
        if value is None:
            return None
        fault = RemoteRecordSchema.switch_fault(value)
        if fault is not None:
            raise RemoteRecordError(
                f"{SWITCH_FILE} cannot be read: {fault} is malformed or missing"
            )
        return value

    @classmethod
    def read_switch_seen(cls) -> tuple[dict[str, Any] | None, str | None]:
        """`hooks.json` for `hooks off`, which goes on over a malformed one.

        Returns:
            tuple[dict[str, Any] | None, str | None]: What it holds, as far as it can be read, and
            its fault; neither when it was never written.
        """
        try:
            return cls.read_switch_record(), None
        except RemoteRecordError as error:
            try:
                return cls.read_object(SWITCH_FILE), str(error)
            except RemoteRecordError:
                return None, str(error)

    @classmethod
    def read_if_usable(cls) -> dict[str, Any] | None:
        """`remote.json` for a reader that does the same without one and changes nothing by it.

        Returns:
            Optional[Dict[str, Any]]: `remote.json`, or None when it is absent or cannot be used.
        """
        try:
            return cls.read()
        except RemoteRecordError:
            return None

    @classmethod
    def read_object(cls, name: str) -> dict[str, Any] | None:
        """The one reader of a JSON record under the folder: it tells an absent file from a bad one.

        Args:
            name: The path under the folder.

        Returns:
            Optional[Dict[str, Any]]: The object, or None when there is no such file.

        Raises:
            RemoteRecordError: The file is there and cannot be read, or holds no JSON object.
        """
        path = cls.path(name)
        try:
            value = RemoteRecordSchema.decode(path.read_text(encoding="utf-8"))
        except FileNotFoundError as error:
            if path.is_symlink():
                raise RemoteRecordError(f"{name} cannot be read: it is a broken link") from error
            return None
        except OSError as error:
            reason = error.strerror or type(error).__name__
            raise RemoteRecordError(f"{name} cannot be read: {reason}") from error
        except (ValueError, RecursionError) as error:
            raise RemoteRecordError(f"{name} cannot be read: it is not JSON") from error
        if not isinstance(value, dict):
            raise RemoteRecordError(f"{name} cannot be read: it is not a record")
        return value

    @classmethod
    def write(cls, record: dict[str, Any]) -> None:
        """Writes `remote.json` whole, readable by this user only.

        Args:
            record: The record.

        Raises:
            RemoteRecordError: The reader would refuse it; the old file stays. The hooks fields are
                not judged: `hooks off` closes what a malformed one still names.
        """
        fault = RemoteRecordSchema.box_fault(record)
        if fault is not None:
            raise RemoteRecordError(f"remote.json was not written: {fault} would be malformed")
        try:
            text = json.dumps(record, indent=2, sort_keys=True, allow_nan=False)
        except ValueError as error:
            raise RemoteRecordError(
                "remote.json was not written: a number is none of JSON"
            ) from error
        cls.write_private("remote.json", text + "\n")

    @classmethod
    def write_private(cls, name: str, text: str) -> Path:
        """Writes a file under the folder with mode 0600 (an owner-only ACL on Windows), the folder 0700.

        The text goes to a temporary file beside it that then replaces it, so a reader (the daily
        renewal rewrites `remote.json`) never sees half a file and a failed write keeps the old one.

        Args:
            name: The path under the folder.
            text: The content.

        Returns:
            Path: The file.
        """
        path = cls.path(name)
        path.parent.mkdir(parents=True, exist_ok=True)
        Path(cls.folder()).chmod(0o700)
        descriptor, temporary = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.")
        try:
            with os.fdopen(descriptor, "w", encoding="utf-8", newline="\n") as handle:
                if hasattr(os, "fchmod"):
                    os.fchmod(handle.fileno(), 0o600)
                else:
                    Path(temporary).chmod(0o600)
                set_windows_acl(Path(temporary), private=True)  # before any secret byte
                handle.write(text)
            Path(temporary).replace(path)
        except BaseException:
            Path(temporary).unlink(missing_ok=True)
            raise
        return path

    @classmethod
    def read_private(cls, name: str) -> str | None:
        """Reads a private file under the folder.

        Args:
            name: The path under the folder.

        Returns:
            Optional[str]: The file's text, stripped, or None when it is absent or empty.
        """
        try:
            text = cls.path(name).read_text().strip()
        except OSError:
            return None
        return text or None

    @classmethod
    def public_certificate(cls) -> bool:
        """Whether the control plane presents the public certificate.

        Returns:
            bool: True when `remote.json` records it (`remote certificate issue`).
        """
        record = cls.read()
        return bool(record and record.get("public_certificate"))

    @classmethod
    def node_peer_name(cls, node_id: str) -> str:
        """The node's peer name in the overlay.

        Args:
            node_id: The node's id (`~/.config/dreamference/node-id`).

        Returns:
            str: The node's host name in the overlay, one DNS label: `ragon-<id>`.
        """
        return f"{NODE_PEER_PREFIX}{node_id.strip().lower()}"

    @classmethod
    def overlay_name(cls, node_id: str) -> str:
        """The node's full overlay name.

        Args:
            node_id: The node's id.

        Returns:
            str: The node's full overlay name, `ragon-<id>.netbird.selfhosted`.
        """
        return f"{cls.node_peer_name(node_id)}.{OVERLAY_DOMAIN}"

    @classmethod
    def held_overlay_name(cls, node_id: str | None, record: dict[str, Any] | None) -> str | None:
        """Return the exact management-confirmed name of this node, including older peers."""
        return (
            cls.enrolled_overlay_name(node_id, record)
            if record and record.get("node_peer") is True
            else None
        )

    @classmethod
    def enrolled_overlay_name(
        cls, node_id: str | None, record: dict[str, Any] | None
    ) -> str | None:
        """Return the enrolled name to recheck, even when its last confirmation failed."""
        if (
            not node_id
            or not record
            or not (record.get("node_peer") is True or record.get("peer_check_pending") is True)
        ):
            return None
        name = str(record.get("overlay_name") or "").lower().rstrip(".")
        domain = str(record.get("overlay_domain") or OVERLAY_DOMAIN).lower().rstrip(".")
        if not all(DNS_LABEL.fullmatch(label) for label in name.split(".")):
            return None
        if name in {f"{prefix}{node_id.lower()}.{domain}" for prefix in NODE_PEER_PREFIXES}:
            return name
        return None

    @classmethod
    def default_ca_scope(cls, dns_name: str) -> str:
        """The domain a new CA may sign under, for a box name.

        Args:
            dns_name: The box's public DNS name.

        Returns:
            str: Its parent domain for a name of three labels or more, else the name itself.
        """
        labels = dns_name.lower().strip(".").split(".")
        return ".".join(labels[1:] if len(labels) >= SCOPE_PARENT_MIN_LABELS else labels)

    @classmethod
    def in_scope(cls, dns_name: str, scope: str) -> bool:
        """Whether a name lies in a CA scope.

        Args:
            dns_name: A DNS name.
            scope: A domain.

        Returns:
            bool: True for the domain itself or a name under it.
        """
        name, base = dns_name.lower().strip("."), scope.lower().strip(".")
        return name == base or name.endswith("." + base)

    @classmethod
    def unsafe_host_reason(cls, host: str, overlay_domains: tuple[str, ...] = ()) -> str | None:
        """Which rule a management or relay host name breaks (spec §4.1 step 2, R17 F1).

        The client's join applies the same rules (`remote_join::unsafe_host_reason`).

        Args:
            host: The host name, any case, a trailing dot allowed; an IDN in either form.
            overlay_domains: Overlay domains besides the default one.

        Returns:
            str | None: The rule, as a phrase for "<host> <rule>", or None for a safe name.
        """
        name = host.strip().lower().rstrip(".")
        with contextlib.suppress(UnicodeError):
            name = name.encode("idna").decode("ascii")
        shape = cls._host_shape_reason(name)
        if shape:
            return shape
        for domain in dict.fromkeys(
            (OVERLAY_DOMAIN, *(d.strip().lower().rstrip(".") for d in overlay_domains if d))
        ):
            if name == domain:
                return f"is the overlay domain {domain}"
            if name.endswith("." + domain):
                return f"lies under the overlay domain {domain}"
            if domain.endswith("." + name):
                return f"lies above the overlay domain {domain}"
        return None

    @classmethod
    def _host_shape_reason(cls, name: str) -> str | None:
        """The shape rules of `unsafe_host_reason`: an IP literal, a single label, a node prefix."""
        if IPV6_COLON in name or name.startswith("[") or cls._is_ip(name):
            return "is an IP address, not a DNS name"
        if DOT not in name:
            return "is a single label, not a fully qualified DNS name"
        if name.startswith(NODE_PEER_PREFIXES):
            return "starts with ragon- or mightling-, a name only a node's overlay name may have"
        return None

    @staticmethod
    def _is_ip(name: str) -> bool:
        try:
            ipaddress.ip_address(name)
        except ValueError:
            return False
        return True

    @classmethod
    def management_url(cls, dns_name: str) -> str:
        """Where every peer reaches management and signal.

        Args:
            dns_name: The box's public DNS name.

        Returns:
            str: Where every peer reaches management and signal: the box's name on 443.
        """
        return f"https://{dns_name}:{BOX_PUBLIC_PORT}"

    @classmethod
    def relay_name(cls, dns_name: str) -> str:
        """The name the relay is reached by.

        Args:
            dns_name: The box's public DNS name.

        Returns:
            str: The relay's own public name once it has a certificate of its own (`remote
            certificate relay`, spec §15.5), else the box's name.
        """
        record = cls.read()
        name = record.get("relay_name") if record else None
        return name if isinstance(name, str) and name else dns_name

    @classmethod
    def default_relay_name(cls, dns_name: str) -> str:
        """The name `remote certificate relay` gives the relay by default.

        Args:
            dns_name: The box's public DNS name.

        Returns:
            str: `relay.` and the box's parent domain (`remote.dreamference.ai` →
            `relay.dreamference.ai`), a name whose key can never vouch for the control plane's.
        """
        return f"{RELAY_LABEL}.{cls.default_ca_scope(dns_name)}"

    @classmethod
    def relay_address(cls, dns_name: str) -> str:
        """The relay's address, as NetBird writes it.

        Args:
            dns_name: The box's public DNS name.

        Returns:
            str: The relay's address as NetBird writes it.
        """
        return f"rels://{cls.relay_name(dns_name)}:{RELAY_PORT}"
