"""Turning the public page off: `ragon-admin web public disable`, and `/airgapped on` (PW-53, PW-55).

The setting goes first, so whatever fails after it a restart finds the page off. Then the route's
tunnel unit is stopped and removed, which leaves the page unreachable, and last the web server is
restarted: it holds the internet sessions in memory only, so the restart ends every one of them.

At `/airgapped on` the web server closes its listeners by itself within seconds; `close_if_airgapped`
does the rest. It is run by the renewal timer and by `status`, `schedule-renewal` and `renew`. Going
back to `off` does not reopen the page.
"""

from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.config.airgapped_resolver import AirgappedResolver
from dreamference.remote.remote_public_route import NODE_HTTP_PORT, NODE_PUBLIC_PORT
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_service import PublicWebService
from dreamference.remote.remote_public_web_settings import PublicWebSettings, replace_private_file
from dreamference.remote.remote_public_web_store import PublicWebStore
from dreamference.remote.remote_public_web_tunnel import PUBLIC_TUNNEL_UNIT, PublicWebTunnel

CLOSED_BY_AIRGAP: Final[str] = "~/.config/dreamference/web-public-airgap-closed"
AIRGAP_OFF: Final[str] = "off"
EXIT_OK: Final[int] = 0
EXIT_FAILED: Final[int] = 1


class PublicWebSwitch:
    """The off side of the switch, on collaborators the tests replace."""

    def __init__(
        self,
        settings: PublicWebSettings | None = None,
        store: PublicWebStore | None = None,
        tunnel: type[PublicWebTunnel] = PublicWebTunnel,
        service: type[PublicWebService] = PublicWebService,
        airgapped: Callable[[], str] = AirgappedResolver.level,
        closed_marker: Path | None = None,
    ) -> None:
        """Takes the node's real files and units when none are given."""
        self.settings = settings or PublicWebSettings()
        self.store = store or PublicWebStore()
        self.tunnel = tunnel
        self.service = service
        self.airgapped = airgapped
        self.closed_marker = closed_marker or Path(CLOSED_BY_AIRGAP).expanduser()

    def airgap_is_off(self) -> bool:
        """True only when the level was read and is `off`."""
        try:
            return self.airgapped() == AIRGAP_OFF
        except (OSError, ValueError, RuntimeError):
            return False

    def serving(self) -> bool:
        """Whether one of the page's two listeners still answers."""
        return any(self.service.answers(port) for port in (NODE_PUBLIC_PORT, NODE_HTTP_PORT))

    def close(self) -> bool:
        """Off, route stopped, sessions ended; False (and a sentence) for what could not be done."""
        closed = True
        try:
            self.settings.turn_off()
        except (OSError, PublicRouteError) as error:
            print(f"The setting could not be turned off: {error}")
            closed = False
        try:
            removed = self.tunnel.remove()
        except OSError as error:
            print(f"The route's tunnel files could not be removed: {error}")
            removed = False
        if not removed:
            print(f"The route's tunnel could not be stopped: stop {PUBLIC_TUNNEL_UNIT} by hand.")
            closed = False
        if self.serving() and not (self.service.restart() and not self.serving()):
            print("The page's listener on this node still answers: restart `ragon web` by hand.")
            closed = False
        return closed

    def disable(self, *, forget: bool = False) -> int:
        """`ragon-admin web public disable [--forget]`.

        Args:
            forget: Delete the page's certificate and key too.

        Returns:
            int: 0 when the page is off and nothing is left open.
        """
        name = self.settings.recorded_name()
        closed = self.close()
        if forget and name is None:
            print("No name is recorded, so there is no certificate to forget.")
        elif forget and name is not None:
            try:
                self.store.forget(name)
            except (OSError, PublicRouteError) as error:
                print(f"The certificate and key could not be deleted: {error}")
                closed = False
        if not closed:
            return EXIT_FAILED
        self.closed_marker.unlink(missing_ok=True)
        print("The public page is off: its route is stopped and every internet session has ended.")
        return EXIT_OK

    def close_if_airgapped(self) -> bool:
        """Closes the page when `/airgapped` is on; True when there was something to close."""
        if not (self.settings.recorded_on() or self.tunnel.enabled()) or self.airgap_is_off():
            return False
        closed = self.close()
        self.closed_marker.parent.mkdir(parents=True, exist_ok=True)
        replace_private_file(self.closed_marker, "closed by /airgapped on\n")
        if closed:
            print("/airgapped is on: the public page was closed and stays off until you enable it.")
        else:
            print(
                "/airgapped is on: the public page is not fully closed; the next run tries again."
            )
        return True


__all__ = ["PublicWebSwitch"]
