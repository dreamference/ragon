"""`ragon-admin web public setup` and `remove`: the relay box's half of the public page (PW-11).

The box is the one of `remote setup` when remote access is set up, else the one `--box` names. The
commands remember the route on this node (`RemotePublicRecord`), so a later `remote setup` or
`remote hooks` keeps it. `setup` works only with `[features] public_web` on; `remove` always works.
One of the two runs at a time: a second one is refused.
"""

import functools
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from typing import Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.node.node_settings import NodeSettings
from dreamference.remote.remote_access import RemoteAccess
from dreamference.remote.remote_box import RemoteBox
from dreamference.remote.remote_hooks import RemoteHooks
from dreamference.remote.remote_public_record import RemotePublicRecord
from dreamference.remote.remote_public_route import RemotePublicRoute
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_route_record import PublicRouteRecord
from dreamference.remote.remote_public_web_settings import PublicWebSettings
from dreamference.remote.remote_public_web_switch import PublicWebSwitch
from dreamference.remote.remote_public_web_tunnel import PublicWebTunnel
from dreamference.remote.remote_record_error import RemoteRecordError
from dreamference.remote.remote_settings import RemoteSettings
from dreamference.remote.remote_tunnel import RemoteTunnel

SWITCH_OFF = (
    "The public page is not turned on in this release: add `public_web = true` under `[features]` "
    "in ~/.config/dreamference/config.toml to use it."
)

HAS_ROOT = "yes"

# Held from the check of the saved route until the box and the record agree again.
LOCK_FILE: Final[str] = "public-route.lock"


class RemotePublicSetup:
    """The two commands around `RemotePublicRoute`."""

    @staticmethod
    @contextmanager
    def _only_one() -> Iterator[bool]:
        """True while this process alone sets the route up or takes it off."""
        path = RemoteSettings.path(LOCK_FILE)
        path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        with path.open("a+b") as handle:
            try:
                FileLock.lock(handle, wait=False)
            except BlockingIOError:
                yield False
                return
            try:
                yield True
            finally:
                FileLock.unlock(handle)

    @staticmethod
    def _alone(command: Callable[..., int]) -> Callable[..., int]:
        """Refuses a `setup` or `remove` while another one runs on this node."""

        @functools.wraps(command)
        def run(*args: Any, **kwargs: Any) -> int:  # noqa: ANN401
            with RemotePublicSetup._only_one() as ours:
                if ours:
                    return command(*args, **kwargs)
            print(
                "❌ Another `ragon-admin web public setup` or `remove` is running on this node: "
                "run this again when it has finished."
            )
            return 1

        return run

    @staticmethod
    def _target(box: str | None, ssh_to: str | None) -> tuple[str, str | None] | None:
        """The box and its SSH destination; None (and a sentence) when they cannot be told."""
        remote = RemoteSettings.read()
        if remote is None:
            if box is None:
                print("❌ Remote access is not set up on this node: name the relay box with --box.")
                return None
            return box, ssh_to
        control = remote["dns_name"]
        if box is not None and box != control:
            print(f"❌ One box serves both uses, and remote access is on {control} already.")
            return None
        return control, ssh_to or remote.get("ssh")

    @staticmethod
    def _refusal(public_name: str, control: str, destination: str | None) -> str | None:
        """Why the route cannot be set up on this box; None when it can."""
        try:
            RemotePublicRoute.names(control, public_name)
        except PublicRouteError as error:
            return str(error)
        for saved in (RemotePublicRecord.read(), RemotePublicRecord.read(pending=True)):
            if saved is None:
                continue
            if saved.box != control:
                return f"The public route is on {saved.box}: run `ragon-admin web public remove` first."
            if (saved.ssh or saved.box) != (destination or control):
                return (
                    "The public route has a different SSH destination: run "
                    "`ragon-admin web public remove` first."
                )
        return RemoteAccess.ssh_destination_problem(destination) if destination else None

    @classmethod
    @RemoteRecordError.said
    @_alone
    def setup(
        cls,
        public_name: str,
        box: str | None = None,
        ssh_to: str | None = None,
        box_log: bool = True,
        yes: bool = False,
    ) -> int:
        """Sets the route up on the box and remembers it.

        Args:
            public_name: The public page's name.
            box: The box's DNS name; the one of remote access when None.
            ssh_to: The user's SSH destination for the box, when not its name.
            box_log: False for `--no-box-log` (PW-48).
            yes: Do not ask before starting.

        Returns:
            int: The exit status: 0 when the route is ready.
        """
        if not NodeSettings.public_web():
            print(SWITCH_OFF)
            return 1
        target = cls._target(box, ssh_to)
        if target is None:
            return 1
        control, destination = target
        problem, host_key = cls._refusal(public_name, control, destination), None
        if problem is None and RemoteSettings.read() is None:
            # `remote setup` checked its own box and pinned its key; this box is new to the node.
            facts = RemoteBox.probe(control, destination)
            problem, host_key = cls._box_problem(control, facts), facts.get("host_key")
        if problem:
            print(f"❌ {problem}")
            return 1
        route = PublicRouteRecord(control, public_name, box_log, destination)
        if RemotePublicRoute.setup_command(
            control,
            public_name,
            destination,
            box_log,
            yes,
            # A setup that fails leaves the box changed: `remove` needs to know which box.
            before_box=lambda: RemotePublicRecord.write(route, pending=True),
        ):
            return 1
        if host_key:
            RemoteTunnel.write_known_host(control, host_key)
        RemotePublicRecord.write(route)
        return 0

    @staticmethod
    def _box_problem(control: str, facts: dict[str, str]) -> str | None:
        if facts.get("error"):
            return f"`ssh {control}` failed: {facts['error']}"
        if facts.get("root") != HAS_ROOT:
            return f"The user on {control} is not root and has no passwordless sudo."
        if not facts.get("packages"):
            return f"{control} has neither apt nor dnf."
        fields = facts.get("host_key", "").split()
        if len(fields) < 2 or fields[0] != "ssh-ed25519":  # noqa: PLR2004 - type and key
            return f"{control} has no ed25519 host key to pin for the tunnel."
        return None

    @classmethod
    @RemoteRecordError.said
    @_alone
    def remove(cls, yes: bool = False, box_gone: bool = False) -> int:
        """Takes the route off the box and forgets it.

        Args:
            yes: Do not ask before starting.
            box_gone: The box no longer exists: forget its route on this node only.

        Returns:
            int: The exit status: 0 when nothing is left.
        """
        try:
            pending = RemotePublicRecord.read(pending=True)
            active = RemotePublicRecord.read()
        except RemoteRecordError as error:
            return cls._remove_unusable(error, yes, box_gone)
        route = pending or active
        if route is None:
            print("No public route is set up.")
            return 0
        if not yes and not RemoteAccess._confirm(f"Take the public route off {route.box}?"):
            print("Nothing changed.")
            return 1
        # First: its tunnel would ask the box for ports it no longer allows, again and again.
        if not cls._page_closed():
            return 1
        routes = [route]
        if active is not None and (
            (active.box, active.ssh or active.box) != (route.box, route.ssh or route.box)
        ):
            routes.append(active)
        if not box_gone:
            for recorded in routes:
                if not RemotePublicRoute.remove(recorded.box, recorded.ssh):
                    print(
                        f"❌ {recorded.box} did not report the public route removed. Run this again; "
                        "when the box no longer exists, add --box-gone."
                    )
                    return 1
        cls._forget()
        restored = box_gone or cls._remote_access_restored(active or route)
        if restored:
            print(f"✅ The public route is off {route.box}.")
        return 0 if restored else 1

    @staticmethod
    def _remote_access_restored(route: PublicRouteRecord) -> bool:
        """Gives the box today's files of remote access, once the route is off it; False with a sentence."""
        try:
            remote = RemoteSettings.read()
        except RemoteRecordError as error:
            print(
                f"❌ The public route is off {route.box}, but remote access was not restored there: "
                f"{error}. Repair or restore it, then run `ragon-admin remote setup {route.box}`."
            )
            return False
        # The box went back to its files from before the route: give it today's, so a hooks name or a
        # relay that came after the route stays.
        if (
            remote is not None
            and remote["dns_name"] == route.box
            and not RemoteHooks.update_box(remote, remote.get("hooks_name") or None)
        ):
            print(
                f"❌ The public route is off {route.box}, but remote access was not restored "
                f"there: run `ragon-admin remote setup {route.box}`."
            )
            return False
        return True

    @staticmethod
    def _page_closed() -> bool:
        """Closes the page on this machine when it is on; whether it is closed now."""
        page = PublicWebSettings().recorded_on() or PublicWebTunnel.enabled()
        return not (page and PublicWebSwitch().disable())

    @staticmethod
    def _forget() -> None:
        """Forgets the route on this machine: its record and its secret."""
        RemotePublicRecord.forget()
        RemotePublicRoute.route_secret_path().unlink(missing_ok=True)

    @classmethod
    def _remove_unusable(cls, error: RemoteRecordError, yes: bool, box_gone: bool) -> int:
        """`remove` over a record that does not say which box: the page here closes all the same.

        Args:
            error: Why the record cannot be used.
            yes: Do not ask before starting.
            box_gone: Forget the route on this machine; nobody asks the box.

        Returns:
            int: 0 when nothing is left on this machine and none was asked of the box.
        """
        print(f"❌ {error}.")
        if not yes and not RemoteAccess._confirm("Close the public page on this machine?"):
            print("Nothing changed.")
            return 1
        if not cls._page_closed():
            return 1
        if box_gone:
            cls._forget()
            print("✅ The public route is forgotten on this machine; no box was asked.")
            return 0
        print(
            "❌ The page is closed on this machine. Which box has its route is not known: repair or "
            "restore the record and run this again, or add --box-gone to forget it here."
        )
        return 1


__all__ = ["RemotePublicSetup"]
