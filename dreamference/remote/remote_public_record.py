"""What this node remembers of the box's second route (PUBLIC_WEB PW-11).

`remote setup` and `remote hooks on|off` write the box's haproxy configuration and the tunnel
account's key line again; both must keep the route `ragon-admin web public setup` made. The record is
one small private file next to `remote.json`. A missing or malformed file means no route.
"""

import json
import logging
from typing import Final

from dreamference.remote.remote_public_route_record import PublicRouteRecord
from dreamference.remote.remote_settings import RemoteSettings

LOG: Final[logging.Logger] = logging.getLogger(__name__)
RECORD_FILE: Final[str] = "public-route.json"


class RemotePublicRecord:
    """Reads, writes and forgets the record, and makes the box's files that keep the route."""

    @classmethod
    def read(cls) -> PublicRouteRecord | None:
        """The recorded route; None when there is none, the file is malformed or a name is invalid."""
        from dreamference.remote.remote_public_route import RemotePublicRoute
        from dreamference.remote.remote_public_route_error import PublicRouteError

        text = RemoteSettings.read_private(RECORD_FILE)
        if not text:
            return None
        try:
            value = json.loads(text)
            box, public = RemotePublicRoute.names(value["box"], value["public_name"])
            box_log, ssh = value["box_log"], value.get("ssh")
        except (AttributeError, KeyError, TypeError, ValueError, PublicRouteError):
            LOG.error("❌ The record of the public route is not usable; it is ignored.")
            return None
        if not isinstance(box_log, bool) or not isinstance(ssh, str | None):
            return None
        return PublicRouteRecord(box, public, box_log, ssh)

    @classmethod
    def write(cls, record: PublicRouteRecord) -> None:
        """Remembers a route the box reported ready."""
        value = {
            "box": record.box,
            "public_name": record.public_name,
            "box_log": record.box_log,
            "ssh": record.ssh,
        }
        RemoteSettings.write_private(
            RECORD_FILE, json.dumps(value, indent=2, sort_keys=True) + "\n"
        )

    @classmethod
    def forget(cls) -> None:
        """Forgets the route."""
        RemoteSettings.path(RECORD_FILE).unlink(missing_ok=True)

    @classmethod
    def box_files(
        cls, dns_name: str, tunnel_public_key: str, hooks_name: str | None
    ) -> tuple[str, str] | None:
        """The configuration and the key line of a box that has the public route.

        Args:
            dns_name: The box that is written again.
            tunnel_public_key: The node's tunnel key.
            hooks_name: The hooks name the box carries, or None.

        Returns:
            tuple[str, str] | None: haproxy's configuration and the `authorized_keys` line, both with
            the public route; None when this box has no public route.

        Raises:
            PublicRouteError: The route is recorded but its secret cannot be read, or the hooks name
                is the public name. A fresh secret would cut the page off without a word.
        """
        from dreamference.remote.remote_public_route import RemotePublicRoute
        from dreamference.remote.remote_public_route_error import PublicRouteError

        record = cls.read()
        if record is None or record.box != dns_name:
            return None
        if hooks_name == record.public_name:
            raise PublicRouteError(f"{hooks_name} is the public page's name")
        secret = RemotePublicRoute.read_route_secret()
        if secret is None:
            raise PublicRouteError(
                "the public route's secret cannot be read on this node; "
                "run `ragon-admin web public setup` again first"
            )
        config = RemotePublicRoute.haproxy_config(
            record.box, record.public_name, record.box_log, secret, hooks_name
        )
        return config, RemotePublicRoute.authorized_line(
            tunnel_public_key, hooks=hooks_name is not None
        )


__all__ = ["RemotePublicRecord"]
