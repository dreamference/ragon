"""What `ragon-admin web public enable` asks before it opens anything, and where the switch leaves files.

All of it is fail closed (PW-53, PW-55):

- an account that can sign in from the internet (PW-4's password rule): this build cannot ask the
  primary's account store yet (row PW6's `live_accounts` is the same later seam), so the default
  reports "cannot check" (None) and `enable` refuses; a test or the later row injects a real probe;
- the box half done (`PublicWebSetup`, PW-11);
- `/airgapped` off, read each time and `on` when the level cannot be read.
"""

from collections.abc import Callable
from dataclasses import dataclass, field
from pathlib import Path
from typing import Final

from dreamference.config.airgapped_resolver import AirgappedResolver
from dreamference.remote.remote_public_web_first_notice import PublicWebFirstNotice
from dreamference.remote.remote_public_web_setup import PublicWebSetup
from dreamference.remote.remote_settings import RemoteSettings

CLOSED_BY_AIRGAP: Final[str] = "~/.config/dreamference/web-public-airgap-closed"
END_ALL_REQUEST: Final[str] = "~/.local/state/dreamference/web-public/control/end-all.req"


def no_account_store() -> int | None:
    """The default account probe: this build has no bridge to the account store, so it cannot say."""
    return None


def _box_name() -> str | None:
    """The relay box's DNS name from remote access's record; None when it is not set up."""
    record = RemoteSettings.read()
    name = record.get("dns_name") if record else None
    return name if isinstance(name, str) and name else None


@dataclass
class PublicWebGates:
    """What `enable` asks before it opens anything, and where the switch leaves its files."""

    first_notice: PublicWebFirstNotice = field(default_factory=PublicWebFirstNotice)
    accounts: Callable[[], int | None] = no_account_store
    setup: Callable[[], bool] = PublicWebSetup.done
    airgapped: Callable[[], str] = AirgappedResolver.level
    dns_name: Callable[[], str | None] = _box_name
    closed_marker: Path = field(default_factory=lambda: Path(CLOSED_BY_AIRGAP).expanduser())
    end_request: Path = field(default_factory=lambda: Path(END_ALL_REQUEST).expanduser())
