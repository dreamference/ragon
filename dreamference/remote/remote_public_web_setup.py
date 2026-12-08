"""Whether the relay box's half of the public page was done (`web public setup`, PW-11), fail closed."""

from typing import Final

from dreamference.remote.remote_settings import RemoteSettings

SETUP_KEY: Final[str] = "public_route_ready"


class PublicWebSetup:
    """The record of `remote.json` that `setup` writes."""

    @staticmethod
    def done() -> bool:
        """True only when the record is there and says so; any doubt is False."""
        record = RemoteSettings.read()
        return record is not None and record.get(SETUP_KEY) is True
