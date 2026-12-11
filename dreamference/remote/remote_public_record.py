"""What this node remembers of the box's second route (PUBLIC_WEB row PW1, follow-up).

`remote setup` redeploys the box and `RemoteTunnel` writes the tunnel unit; both must keep the public
route that `ragon-admin web public setup` made, or a redeploy would drop it (the box's configuration
overwritten) or leave the tunnel without its forwards. The record is one small private file next to
`remote.json`; a missing or malformed file means no route (fail closed: the released behaviour).
"""

import json
import logging
from typing import Final

from dreamference.remote.remote_public_route_record import PublicRouteRecord
from dreamference.remote.remote_settings import RemoteSettings

LOG: Final[logging.Logger] = logging.getLogger(__name__)
RECORD_FILE: Final[str] = "public-route.json"


class RemotePublicRecord:
    """Reads, writes and forgets the record."""

    @classmethod
    def read(cls) -> PublicRouteRecord | None:
        """The recorded route.

        Returns:
            PublicRouteRecord | None: The route, or None when there is none or the file is not
            the three expected fields (a name must still pass `RemotePublicRoute.names` where used).
        """
        text = RemoteSettings.read_private(RECORD_FILE)
        if not text:
            return None
        try:
            value = json.loads(text)
        except ValueError:
            return None
        if not isinstance(value, dict):
            return None
        box, public, box_log = value.get("box"), value.get("public_name"), value.get("box_log")
        if not isinstance(box, str) or not isinstance(public, str) or not isinstance(box_log, bool):
            return None
        return PublicRouteRecord(box, public, box_log)

    @classmethod
    def for_box(cls, dns_name: str) -> PublicRouteRecord | None:
        """The recorded route when it is on this box and still valid.

        Args:
            dns_name: The box a deploy or the tunnel unit is for.

        Returns:
            PublicRouteRecord | None: The route, or None: no record, another box, or names that
            would not pass the generator's checks today.
        """
        from dreamference.remote.remote_public_route import RemotePublicRoute
        from dreamference.remote.remote_public_route_error import PublicRouteError

        record = cls.read()
        if record is None or record.box != dns_name:
            return None
        try:
            RemotePublicRoute.names(record.box, record.public_name)
        except PublicRouteError:
            LOG.error("❌ The remembered public route has an invalid name; ignoring it.")
            return None
        return record

    @classmethod
    def write(cls, record: PublicRouteRecord) -> None:
        """Remembers the route.

        Args:
            record: The route that the box reported ready.
        """
        text = json.dumps(
            {"box": record.box, "public_name": record.public_name, "box_log": record.box_log},
            indent=2,
            sort_keys=True,
        )
        RemoteSettings.write_private(RECORD_FILE, text + "\n")

    @classmethod
    def forget(cls) -> None:
        """Forgets the route (the box's route was removed, or the box itself)."""
        RemoteSettings.path(RECORD_FILE).unlink(missing_ok=True)


__all__ = ["RemotePublicRecord"]
