"""What this node remembers of the box's second route (PUBLIC_WEB PW-11).

`remote setup` and `remote hooks on|off` write the box's haproxy configuration and the tunnel
account's key line again; both must keep the route `ragon-admin web public setup` made. The record is
one small private file next to `remote.json`. Only a missing file means no route.
"""

import json
from typing import Final

from dreamference.remote.remote_public_route_record import PublicRouteRecord
from dreamference.remote.remote_record import RemoteRecord
from dreamference.remote.remote_record_error import RemoteRecordError
from dreamference.remote.remote_settings import RemoteSettings

RECORD_FILE: Final[str] = "public-route.json"
# A setup that began changing a box and has not finished; only `web public remove` and the check
# against a second box read it, so no configuration is ever written from it.
PENDING_FILE: Final[str] = "public-route-pending.json"


class RemotePublicRecord:
    """Reads, writes and forgets the record, and makes the box's files that keep the route."""

    @classmethod
    def read(cls, pending: bool = False) -> PublicRouteRecord | None:
        """The recorded route.

        Returns:
            PublicRouteRecord | None: The route, or None when there is no record.

        Raises:
            RemoteRecordError: The record is there and cannot be used.
        """
        from dreamference.remote.remote_public_route import RemotePublicRoute
        from dreamference.remote.remote_public_route_error import PublicRouteError

        path = RemoteSettings.path(PENDING_FILE if pending else RECORD_FILE)
        value = RemoteRecord.json_object(path)
        if value is None:
            return None
        box_log, ssh = value.get("box_log"), value.get("ssh")
        if not isinstance(box_log, bool) or not isinstance(ssh, str | None):
            field = "ssh" if isinstance(box_log, bool) else "box_log"
            raise RemoteRecordError(f"{path} cannot be used: {field} is malformed or missing")
        try:
            box, public = RemotePublicRoute.names(value["box"], value["public_name"])
        except (AttributeError, KeyError, TypeError, ValueError, PublicRouteError) as error:
            raise RemoteRecordError(
                f"{path} cannot be used: box or public_name is malformed or missing"
            ) from error
        return PublicRouteRecord(box, public, box_log, ssh)

    @classmethod
    def write(cls, record: PublicRouteRecord, pending: bool = False) -> None:
        """Remembers a route the box reported ready, or with `pending` one that is being set up."""
        value = {
            "box": record.box,
            "public_name": record.public_name,
            "box_log": record.box_log,
            "ssh": record.ssh,
        }
        RemoteSettings.write_private(
            PENDING_FILE if pending else RECORD_FILE,
            json.dumps(value, indent=2, sort_keys=True) + "\n",
        )
        if not pending:
            RemoteSettings.path(PENDING_FILE).unlink(missing_ok=True)

    @classmethod
    def forget(cls) -> None:
        """Forgets the route."""
        RemoteSettings.path(RECORD_FILE).unlink(missing_ok=True)
        RemoteSettings.path(PENDING_FILE).unlink(missing_ok=True)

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
            PublicRouteError: The record or the route's secret is there and cannot be used, or the
                hooks name is the public name. Files without the route would cut the page off.
        """
        from dreamference.remote.remote_public_route import RemotePublicRoute
        from dreamference.remote.remote_public_route_error import PublicRouteError

        try:
            record = cls.read()
        except RemoteRecordError as error:
            raise PublicRouteError(str(error)) from error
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
