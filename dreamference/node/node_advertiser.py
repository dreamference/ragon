"""`ragon-admin node enable|disable|status`.

offering this machine to the local network as a Ragon node (specs/DREAMFERENCE_RAGON_NODE.md
§4, §5.2).

Enabling does three things: it installs the Avahi service file that advertises the node, it
publishes the web UI and SearXNG beyond loopback, and it records that it did so, so that a later
`searxng start` keeps that address. Disabling undoes all three. The web UI the advert names is
`ragon web` on port 3100 (specs/DREAMFERENCE_RAGON_ASK.md §4.2, §8), which serves a device only
once somebody has signed in on it.
Root is needed once, for the file under `/etc/avahi`; the command is printed before it
runs and sudo prompts on the terminal. With no terminal it still runs when sudo needs no password,
and `--yes` (what `install.sh` passes) never waits for input: `sudo -n` or nothing.
"""

import contextlib
import getpass
import os
import pathlib
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from collections.abc import Callable
from urllib.parse import urlparse

from dreamference.config.ports import DEFAULT_MODEL_PORT, WEB_PORT
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_primary_only import NodePrimaryOnly
from dreamference.node.node_service_file import (
    ADVISOR_RECORD,
    KEEP,
    MAIN_RECORD,
    NodeServiceFile,
)
from dreamference.node.node_settings import (
    AUTH_PRIMARY,
    LOOPBACK,
    ROLE_SECONDARY,
    NodeSettings,
)
from dreamference.node.unpaired_node import UnpairedNode

# `ragon web`'s port (ragon-rs/web/src/server.rs DEFAULT_PORT): what the advert's `web` record names.
# `ragon web`'s user unit (ragon-rs/web/src/cli.rs UNIT_NAME), which `ragon web start` writes.
WEB_UNIT = str(pathlib.Path("~/.config/systemd/user/ragon-web.service").expanduser())
WEB_UNIT_PATH = pathlib.PurePosixPath(".config/systemd/user/ragon-web.service")
# Ubuntu puts the daemon in /usr/sbin, which is not on every user's PATH.
AVAHI_DAEMON = "/usr/sbin/avahi-daemon"
WINDOWS_OS_NAME = "nt"
WINDOWS_EXECUTABLE_SUFFIXES = (".exe", ".cmd", ".bat", ".com")
HTTP_OK = 200
LAN_FLAG = " --lan"
LINGER_DIR = "/var/lib/systemd/linger"
BUS_WAIT_S = 10
RUNTIME_ROOT = "/run/user"
PLATFORM_GB10 = "gb10"
SUDO_MODE = "sudo"

SHARING_NOTICE = (
    "⚠️  Anyone on the local network can now search the web through this node, with no sign-in.\n"
    "   By default they can also send prompts to its model. On the local network, `https://`\n"
    "   addresses are encrypted; `http://` addresses and the web search are not. Traffic over\n"
    "   remote access is encrypted end to end."
)
MEMBER_NOTICE = (
    "🔒 This node belongs to a cluster: its model answers only this machine and the primary, and\n"
    "   its web search only this machine."
)
WEB_NOTICE = (
    f"🌐 The Ragon web UI (`ragon web`, port {WEB_PORT}) is on the local network: a phone or another\n"
    "   computer opens it and signs in to the one account that this `ragon web` serves, with its\n"
    "   username and password or, where the administrator has set it up, with company sign-in.\n"
    "   `ragon login` on this node makes the first account.\n"
    "   `ragon-admin node enable --no-web` closes port 3100 to the network, not port 443, where an\n"
    "   installed Linux node serves the web UI too."
)
NO_WEB_NOTICE = (
    f"🌐 Port {WEB_PORT} is closed to the network; an installed Linux node still serves the web UI\n"
    "   on port 443, after a sign-in."
)


def _say(text: str) -> None:
    """Writes one line for the person enabling or disabling the node, and shows it at once."""
    sys.stdout.write(text + "\n")
    sys.stdout.flush()


_ROLE_MAIN = "main"
_ROLE_ADVISOR = "advisor"


class NodeAdvertiser:
    """Enables, disables and reports the node's advertisement."""

    @classmethod
    def pairing_primaries(cls) -> list[dict[str, str]]:
        """Lists advertised authentication primaries other than this machine."""
        from dreamference.node.node_pairing import NODE_ID

        local_id = NodeIdentity.read()
        return [
            entry
            for entry in NodeBrowser.browse(local_only=True)
            if entry.get("auth") == AUTH_PRIMARY
            and (node_id := entry.get("node"))
            and NODE_ID.fullmatch(node_id)
            and node_id != local_id
        ]

    @classmethod
    def enable(cls, no_web: bool = False, yes: bool = False) -> bool:
        """Advertises this machine as a node and publishes what clients need.

        Args:
            no_web: Keep the web UI's port 3100 on loopback; port 443 (the door) stays as it is.
            yes: Never wait for input (`node enable --yes`, as `install.sh` runs it): root through
                `sudo -n` only.

        Returns:
            bool: True when the service file is installed and the binds applied; False, with
            nothing published, when the file could not be installed.
        """
        platform = cls.node_platform()
        if platform is None:
            _say(
                "⚠️  This machine does not look like a GB10 (DGX Spark) or AMD Strix Halo; a node on anything else is "
                "untested."
            )
        # DGX OS has Avahi (GNOME depends on it); a GB10 reinstalled as Ubuntu Server does not, and
        # without the daemon there is neither a folder to put the file in nor anyone to publish it.
        if not cls.avahi_installed():
            from dreamference.config.airgapped_resolver import AirgappedResolver

            AirgappedResolver.require_fetch(
                "Avahi (it publishes the advertisement)",
                "install `avahi-daemon` from your own package mirror or media, then run this "
                "again.",
            )
        if not cls.avahi_installed() and not cls.run_privileged(
            ["apt-get", "install", "-y", "avahi-daemon"],
            "install Avahi, which publishes the advertisement",
            yes=yes,
        ):
            _say(
                "❌ Avahi is not installed, so this node cannot be advertised: `sudo apt install avahi-daemon`, "
                f"then run this again. {cls._avahi_login_hint()}"
            )
            return False
        node_id = NodeIdentity.ensure()
        before = NodeSettings.load()
        NodeSettings.save(advertise=True, web=not no_web)
        port = cls.model_port()
        state = "ready" if cls.model_answers(port) else "stopped"
        auth_primary = NodeSettings.auth_primary()
        role, cluster, primary = NodeServiceFile.place(NodeServiceFile.read(), state, auth_primary)
        text = NodeServiceFile.render(
            port=port,
            node_id=node_id,
            version=cls.version(),
            state=state,
            web_port=WEB_PORT if cls.ragon_web_available() and not no_web else None,
            search_port=cls.search_port(),
            main=cls.serves_main_model(),
            advisor=cls.serves_advisor_model(),
            remote=cls.remote_name(),
            auth_primary=auth_primary,
            platform=platform,
            display_name=NodeSettings.display_name(),
            role=role,
            cluster=cluster,
            primary=primary,
        )
        # The advertisement first, the binds only once it is in place: a node whose web UI is on
        # the LAN but which nobody can find is the worst of both states.
        if not cls.install_service_file(text, yes=yes):
            NodeSettings.save(advertise=before["advertise"], web=before["web"])
            _say(
                "⚠️  Nothing was published. Run `ragon-admin node enable` from a terminal, where sudo "
                "can ask for the password once."
            )
            return False
        cls.warn_wifi_power_save()
        unpaired = UnpairedNode.line()
        for notice in cls.reach_notices(advertised=True, web=not no_web):
            _say(notice)
        if elsewhere := NodeSettings.web_elsewhere_line():
            _say(elsewhere)
        cls.apply_binds()
        _say(
            f"✅ This node is advertised as {socket.gethostname()} (_ragon-node._tcp, port {port}, "
            f"id {node_id[:8]}…). {'Clients find' if unpaired is None else 'A primary finds'} it with "
            "no address typed."
        )
        return True

    @classmethod
    def _avahi_login_hint(cls) -> str:
        """Give a manual sign-in origin from the model gate's staged public certificate."""
        from dreamference.node.node_serve import NodeServe
        from dreamference.vllm_server.model_gate_tls import LOOPBACK_NAME

        unavailable = "The gate has no staged TLS certificate with a LAN DNS name."
        pem = NodeServe.model_probe_certificate()
        if pem is None:
            return unavailable

        from cryptography import x509

        try:
            leaf = x509.load_pem_x509_certificate(pem.encode("ascii"))
            san = leaf.extensions.get_extension_for_class(x509.SubjectAlternativeName)
        except (ValueError, x509.ExtensionNotFound, x509.DuplicateExtension):
            return unavailable
        names = [
            name
            for name in san.value.get_values_for_type(x509.DNSName)
            if name.lower().rstrip(".") != LOOPBACK_NAME and not name.startswith("*.")
        ]
        if not names:
            return unavailable
        name = next(
            (name for name in names if not name.lower().rstrip(".").endswith(".local")), names[0]
        )
        origin = f"https://{name}:{cls.model_port()}"
        return (
            f"Until then sign in to it by name: ragon login --primary {origin}. "
            "If that name is not found, give it this machine's address in DNS or in the other "
            "machine's hosts file."
        )

    @classmethod
    def reach_notices(cls, advertised: bool, web: bool, web_page: bool = True) -> list[str]:
        """Says what the network reaches on this machine; `node enable` and `status` print it.

        A secondary has no web UI of its own, on no port: both commands print
        `NodeSettings.web_elsewhere_line()` there, whatever is shared.

        Args:
            advertised: Whether the node is advertised.
            web: Whether it shares the web UI's port 3100.
            web_page: Whether there is a web UI to speak of.

        Returns:
            list[str]: The notices, in the order they are printed.
        """
        if unpaired := UnpairedNode.line():
            return [unpaired]
        notices = []
        if advertised:
            notices.append(MEMBER_NOTICE if NodePrimaryOnly.on() else SHARING_NOTICE)
        if web_page and NodeSettings.role() != ROLE_SECONDARY:
            notices.append(WEB_NOTICE if advertised and web else NO_WEB_NOTICE)
        return notices

    @classmethod
    def warn_wifi_power_save(cls) -> None:
        """Print a warning when a connected Wi-Fi interface has power saving on.

        It is a warning, not an error: power saving loses the multicast mDNS this advertisement
        travels by, so clients may not find the node.
        """
        from dreamference.vllm_server.wifi_power_save import WifiPowerSave

        warning = WifiPowerSave.warning()
        if warning:
            _say(warning)

    @classmethod
    def disable(cls) -> bool:
        """Stops advertising and puts the web UI and SearXNG back on loopback.

        Returns:
            bool: True when no advertisement is left.
        """
        NodeSettings.save(advertise=False)
        cls.apply_binds()
        path = NodeServiceFile.service_path
        if not path.exists():
            _say("✅ This node is not advertised.")
            return True
        if cls.run_privileged(["rm", "-f", str(path)], "remove the advertisement"):
            closed = (
                "✅ The node is no longer advertised; SearXNG and the web UI's port 3100 are closed to "
                "the network"
            )
            if elsewhere := NodeSettings.web_elsewhere_line():
                _say(f"{closed}. {elsewhere}")
            else:
                _say(
                    f"{closed}, but not port 443, where an installed Linux node serves the web UI."
                )
            return True
        # Without root the file cannot be removed, but its owner can empty it: Avahi publishes
        # nothing from a file that is not a service group.
        try:
            path.write_text("")
            _say(
                f"⚠️  {path} was emptied, which stops the advertisement; remove it with the command above."
            )
            return True
        except OSError:
            _say(f"❌ {path} is still in place and still advertises this node.")
            return False

    @classmethod
    def status(cls) -> str:
        """Describe this node's advertisement in plain text.

        Returns:
        str: The node's id, what it shares, the advertised records, the published addresses,
        and what a browse of the network returns.
        """
        settings = NodeSettings.load()
        node_id = NodeIdentity.read()
        lines = [f"Node id: {node_id or 'none (this machine has not been a node yet)'}"]
        if not settings["advertise"]:
            lines.append(
                "Advertised: no (`ragon-admin node enable` offers this node to the local network)"
            )
        else:
            lines.append(
                "Advertised: yes" + ("" if settings["web"] else ", without the web UI (--no-web)")
            )
        records = NodeServiceFile.read()
        if records is None:
            lines.append(f"Service file: none at {NodeServiceFile.service_path}")
            if settings["advertise"]:
                lines.append(
                    "  The node is enabled but not advertised: run `ragon-admin node enable` again."
                )
        else:
            shown = ", ".join(f"{key}={value}" for key, value in records.items())
            lines.append(f"Service file: {shown}")
        web_page = cls.ragon_web_available()
        if not web_page:
            lines.append(f"Web UI (ragon web, port {WEB_PORT}): ragon is not installed")
        else:
            reach = cls._web_reach(settings["advertise"] and settings["web"])
            lines.append(f"Web UI (ragon web, port {WEB_PORT}): {reach}")
        lines.extend(cls.reach_notices(settings["advertise"], settings["web"], web_page))
        # Not at the top: that package takes a while to load, and its gate imports this module.
        from dreamference.vllm_server.psi_guard_unit import PsiGuardUnit

        if (lost_guard := PsiGuardUnit.notice()) is not None:
            lines.append(lost_guard)
        try:
            searxng = cls.searxng_published_address() or "not running"
        except FileNotFoundError:
            searxng = "unknown (no Docker client)"
        lines.append(f"SearXNG published on: {searxng}")
        found = NodeBrowser.browse()
        if not found:
            lines.append(
                "Seen on the network: no node (a browse of _ragon-node._tcp returned nothing)"
            )
        for node in found:
            mine = " (this node)" if node_id and node.get("node") == node_id else ""
            plat = f" platform={node['platform']}" if node.get("platform") else ""
            lines.append(
                f"Seen on the network: {node['name']} at {node['address']}:{node['port']} "
                f"state={node.get('state', '?')} version={node.get('version', '?')}{plat}{mine}"
            )
        return "\n".join(lines)

    @staticmethod
    def _web_reach(shared: bool) -> str:
        """Who can open this node's web UI, for `status`."""
        if UnpairedNode.line() is not None:
            return "none while the node waits to be paired"
        reach = "the local network, after signing in" if shared else "this machine only"
        if elsewhere := NodeSettings.web_elsewhere_line():
            return f"sends browsers to the primary ({reach}). {elsewhere}"
        return reach

    # -- what `server start` and `server stop` report ----------------------------------------------

    @classmethod
    def on_server_starting(cls, model_key: str, port: int) -> None:
        """Called when a model load begins.

        the machine is a node from here on, and an advertised node says `loading`, because a refused
        connection looks the same for a stopped node and a loading one.

        Args:
            model_key: The model being loaded.
            port: The model server's port.
        """
        NodeIdentity.ensure()
        cls._report(
            NodeServiceFile.update(
                state="loading",
                port=port,
                version=cls.version(),
                main=cls.is_main_model(model_key),
                advisor=cls.is_advisor_model(model_key),
                platform=cls.node_platform() or KEEP,
            )
        )

    @classmethod
    def on_server_ready(cls) -> None:
        """Called when the model server first answers."""
        cls._report(NodeServiceFile.update(state="ready"))

    @classmethod
    def on_server_stopped(cls, port: int | None = None) -> None:
        """Advertise a stopped server if its port matches the advertised server."""
        cls._report(NodeServiceFile.update(state="stopped", expected_port=port))

    @classmethod
    def on_server_start_failed(
        cls, previous: dict[str, str] | None, port: int, *, replaced: bool
    ) -> None:
        """Restore the live advertisement when an attempt left its engine in place."""
        if (
            previous is None
            or previous.get("state") not in {"ready", "loading"}
            or (replaced and previous["port"] == str(port))
        ):
            cls.on_server_stopped()
            return
        cls._report(
            NodeServiceFile.update(
                state=previous["state"],
                port=int(previous["port"]),
                main=MAIN_RECORD in previous,
                advisor=ADVISOR_RECORD in previous,
                expected_port=port,
            )
        )

    @classmethod
    def on_searxng_started(cls) -> None:
        """Called when `ragon-admin searxng start` has SearXNG running: an advertised node offers it."""
        if NodeSettings.advertised():
            cls._report(NodeServiceFile.update(search_port=cls.search_port()))

    @classmethod
    def ragon_executable(cls) -> str | None:
        """Find the installed `ragon`.

        Returns:
        Optional[str]: The installed `ragon`, which serves `ragon web`, or None.
        """
        from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

        path = CodexBrandedBuilder.executable_path()
        candidate = pathlib.Path(path)
        if not candidate.is_file():
            return None
        if os.name == WINDOWS_OS_NAME:
            return path if candidate.suffix.lower() in WINDOWS_EXECUTABLE_SUFFIXES else None
        return path if os.access(path, os.X_OK) else None

    @classmethod
    def ragon_web_available(cls) -> bool:
        """Tell whether `ragon web` can be served here.

        Returns:
        bool: True if this machine can serve the Ragon web UI (`ragon web`, part of `ragon`).
        """
        return cls.ragon_executable() is not None

    @classmethod
    def _user_bus_environment(cls) -> dict[str, str]:
        """Returns: dict[str, str]: The environment in which `systemctl --user` finds the user's manager.

        A fresh account that was just given lingering (or a shell without a PAM session, such as
        `sudo -iu`) has no `XDG_RUNTIME_DIR`, so `ragon web start --lan` died with "No medium
        found" although the manager runs. The variable is set from the uid; with lingering on, the
        bus socket is waited for a few seconds, since lingering starts the manager asynchronously.
        """
        environment = dict(os.environ)
        uid = os.getuid() if hasattr(os, "getuid") else 0
        runtime = f"{RUNTIME_ROOT}/{uid}"
        if not environment.get("XDG_RUNTIME_DIR") and pathlib.Path(runtime).is_dir():
            environment["XDG_RUNTIME_DIR"] = runtime
        bus = pathlib.Path(environment.get("XDG_RUNTIME_DIR", runtime)) / "bus"
        lingering = pathlib.Path(LINGER_DIR, getpass.getuser()).exists()
        for _ in range(BUS_WAIT_S * 2 if lingering else 0):
            if bus.exists():
                break
            time.sleep(0.5)
        return environment

    @classmethod
    def serve_web(cls, shared: bool) -> bool:
        """Puts `ragon web` where the settings say.

        on the local network for an advertised node that shares its web UI (`ragon web start --lan`,
        which refuses on any other machine), and back on loopback when a unit this command started
        on the network is no longer wanted there. A machine that never ran `ragon web` is left alone
        when nothing is shared.

        Args:
            shared: Whether the web UI is shared with the network.

        Returns:
            bool: True when `ragon web` was (re)started.
        """
        ragon = cls.ragon_executable()
        if ragon is None:
            return False
        if shared:
            command = [ragon, "web", "start", "--lan"]
        else:
            try:
                with pathlib.Path(WEB_UNIT).open() as handle:
                    on_lan = LAN_FLAG in handle.read()
            except OSError:
                on_lan = False
            if not on_lan:
                return False
            command = [ragon, "web", "start"]
        try:
            result = subprocess.run(
                command,
                capture_output=True,
                text=True,
                timeout=120,
                check=False,
                env=cls._user_bus_environment(),
            )
        except (OSError, subprocess.TimeoutExpired) as error:
            _say(f"⚠️  Could not run `ragon {' '.join(command[1:])}`: {error}")
            return False
        if result.returncode != 0:
            reason = (result.stderr or result.stdout).strip()
            _say(f"⚠️  `ragon {' '.join(command[1:])}` failed{': ' + reason if reason else ''}")
            return False
        return True

    @classmethod
    def _report(cls, outcome: bool | None) -> None:
        if outcome is False:
            _say(
                f"⚠️  Could not update {NodeServiceFile.service_path}; clients may see a stale state. "
                "Run `ragon-admin node enable` again."
            )

    # -- pieces, each a seam for the tests ---------------------------------------------------------

    @classmethod
    def apply_binds(cls) -> bool:
        """Publish the web UI and SearXNG where the settings say.

        A container is recreated only when its address changes. `ragon web` is started on the
        network for a node that shares its web UI (`serve_web`); SearXNG is not installed or
        started by this: a node without it simply does not offer it.

        Returns:
            bool: True when the web UI is shared with the network.
        """
        from dreamference.chat.searxng_sidecar import SEARXNG_CONTAINER_NAME, SearxngSidecar
        from dreamference.chat.sidecar_network import SidecarNetwork

        shared = NodeSettings.advertised() and NodeSettings.web_bind_address() != LOOPBACK
        cls.serve_web(shared)
        if SidecarNetwork.network_mode(SEARXNG_CONTAINER_NAME):
            SearxngSidecar.start()
        return shared

    @classmethod
    def serve_as_paired_or_not(cls) -> None:
        """Restarts a running web page and moves a running search service to its address.

        Called when this machine starts or stops to wait for a primary. A service that is stopped
        stays stopped. A failure is said and changes nothing else. Nothing goes to standard output:
        the primary reads it during a pairing.
        """
        cls.restart_running_web()
        cls._follow("search service", cls._move_search)

    @classmethod
    def restart_running_web(cls) -> None:
        """Restarts a running web page; a failure is said on the standard error."""
        cls._follow("web page", cls._restart_web)

    @staticmethod
    def _follow(service: str, step: Callable[[], str]) -> None:
        """Runs one step for a service that runs here, and says when it did not work."""
        with contextlib.redirect_stdout(sys.stderr):
            try:
                problem = step()
            except (OSError, subprocess.SubprocessError) as error:
                problem = str(error)
            if problem:
                _say(f"⚠️  The {service} that runs here did not follow: {problem}")

    @classmethod
    def _restart_web(cls) -> str:
        """Restarts `ragon web` when its unit runs; returns the problem, or an empty string."""
        if not (pathlib.Path.home() / WEB_UNIT_PATH).is_file():
            return ""
        restarted = subprocess.run(
            ["systemctl", "--user", "--no-block", "try-restart", WEB_UNIT_PATH.name],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
            env=cls._user_bus_environment(),
        )
        return "" if restarted.returncode == 0 else restarted.stderr.strip() or "systemctl failed"

    @classmethod
    def _move_search(cls) -> str:
        """Publishes a running SearXNG at its address of now; returns the problem, or nothing."""
        if not NodeSettings.advertised() or shutil.which("docker") is None:
            return ""
        from dreamference.chat.searxng_sidecar import SearxngSidecar

        if SearxngSidecar.follow_bind_address():
            return ""
        return f"it is not on {NodeSettings.search_bind_address()} yet"

    @classmethod
    def avahi_installed(cls) -> bool:
        """Tell whether the Avahi daemon is installed.

        Returns:
        bool: True if the Avahi daemon, which publishes the service file, is installed.
        """
        return shutil.which("avahi-daemon") is not None or pathlib.Path(AVAHI_DAEMON).exists()

    @classmethod
    def install_service_file(cls, text: str, yes: bool = False) -> bool:
        """Puts the service file in place.

        written directly when it is already this user's, created through sudo (owned by this user,
        so later updates need no root) otherwise.

        Args:
            text: The file's content.
            yes: Never wait for a password (`sudo -n` only).

        Returns:
            bool: True when the file is installed with this content.
        """
        if NodeServiceFile.write(text):
            return True
        path = NodeServiceFile.service_path
        with tempfile.NamedTemporaryFile("w", suffix=".service", delete=False) as staged:
            staged.write(text)
        try:
            user = getpass.getuser()
            command = ["install", "-m", "644", "-o", user, staged.name, str(path)]
            if cls.run_privileged(
                command, "advertise the node (Avahi publishes files in this folder)", yes=yes
            ):
                return True
        finally:
            pathlib.Path(staged.name).unlink()
        _say(
            f"💡 To advertise the node, save the following as {path}, owned by {getpass.getuser()}:\n"
        )
        _say(text)
        return False

    @classmethod
    def run_privileged(cls, command: list[str], purpose: str, yes: bool = False) -> bool:
        """Runs one command as root, visibly: it is printed first and sudo prompts on the terminal.

        With no terminal it runs only if sudo needs no password; otherwise it is only printed.

        Args:
            command: The argv, without `sudo`.
            purpose: What it is for, for the message.
            yes: Never wait for input: `sudo -n` or nothing, terminal or not.

        Returns:
            bool: True if the command ran and succeeded.
        """
        from dreamference.vllm_server.host_safety_setup import HostSafetySetup

        line = "sudo " + " ".join(command)
        mode = HostSafetySetup.root_mode(yes)
        if mode is None:
            _say(f"💡 Run this to {purpose}:\n   {line}")
            if yes:
                _say("   (sudo needs a password, and --yes never waits for one)")
            return False
        _say(f"🔑 Needs root once, to {purpose}:\n   {line}")
        try:
            return (
                subprocess.run(
                    HostSafetySetup.root_argv(command, mode),
                    check=False,
                    stdin=None if mode == SUDO_MODE else subprocess.DEVNULL,
                ).returncode
                == 0
            )
        except OSError:
            return False

    @classmethod
    def remote_name(cls) -> str | None:
        """The node's overlay name, for the advert's `remote` record (REMOTE_ACCESS §7).

        Returns:
            str | None: The name when remote access is set up, else None.
        """
        from dreamference.remote.remote_settings import RemoteSettings

        record = RemoteSettings.read_or_log("The node is announced without its overlay name.")
        return record.get("overlay_name") if record else None

    @classmethod
    def model_port(cls) -> int:
        """Return the model server's port.

        Returns:
        int: The model server's port, from the configured host.
        """
        from dreamference.config import DreamferenceConfig

        return urlparse(DreamferenceConfig().vllm_host).port or DEFAULT_MODEL_PORT

    @classmethod
    def model_answers(cls, port: int) -> bool:
        """Args: port: The model server's port.

        Returns:
            bool: True if `/v1/models` answers on loopback.
        """
        try:
            with urllib.request.urlopen(
                f"http://127.0.0.1:{port}/v1/models", timeout=2
            ) as response:
                return response.status == HTTP_OK
        except (OSError, ValueError):
            return False

    @classmethod
    def search_port(cls) -> int | None:
        """Return SearXNG's host port.

        Returns:
        Optional[int]: SearXNG's host port when its container exists, else None. None too on a
            node that accepts only its primary, as no other machine can use it, and on an advisor
            machine, where it is off.
        """
        from dreamference.advisor.serve_only import AdvisorServeOnly
        from dreamference.chat.searxng_sidecar import SEARXNG_CONTAINER_NAME, SEARXNG_HOST_PORT
        from dreamference.chat.sidecar_network import SidecarNetwork
        from dreamference.node.node_primary_only import NodePrimaryOnly

        if NodePrimaryOnly.on() or AdvisorServeOnly.on():
            return None
        return SEARXNG_HOST_PORT if SidecarNetwork.network_mode(SEARXNG_CONTAINER_NAME) else None

    @classmethod
    def serves_main_model(cls) -> bool:
        """Tell whether this node's model suits a coding client.

        Returns:
        bool: True if the model assigned to this node is one a coding client can use.
        """
        from dreamference.config import DreamferenceConfig

        return cls.is_main_model(DreamferenceConfig().model)

    @classmethod
    def is_main_model(cls, model_key: str) -> bool:
        """Args: model_key: A model matrix key.

        Returns:
            bool: True for a chat model; False for a diffusion model or an unknown key. It is a
            property of the matrix entry, so nobody sets it.
        """
        from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry

        return (
            model_key in ModelMatrixRegistry.MATRIX
            and not ModelMatrixRegistry.is_diffusion(model_key)
            and ModelMatrixRegistry.role_of(model_key) == _ROLE_MAIN
        )

    @classmethod
    def serves_advisor_model(cls) -> bool:
        """Tell whether this node's assigned model has role `advisor`.

        Returns:
        bool: True if the model assigned to this node is an advisor model.
        """
        from dreamference.config import DreamferenceConfig

        return cls.is_advisor_model(DreamferenceConfig().model)

    @classmethod
    def is_advisor_model(cls, model_key: str) -> bool:
        """Args: model_key: A model matrix key.

        Returns:
            bool: True when the matrix entry's role is `advisor`; nobody sets it.
        """
        from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry

        return model_key in ModelMatrixRegistry.MATRIX and (
            ModelMatrixRegistry.role_of(model_key) == _ROLE_ADVISOR
        )

    @classmethod
    def is_gb10(cls) -> bool:
        """Tell whether this machine is a GB10.

        Returns:
        bool: True if the hardware detection qualifies this machine as a GB10.
        """
        try:
            from dreamference.hardware.hardware_manager import HardwareManager

            return bool(HardwareManager.detect_gb10_hardware().is_gb10)
        except Exception:  # noqa: BLE001 - a failed probe means "not a GB10"
            return False

    @classmethod
    def node_platform(cls) -> str | None:
        """Return this machine's node platform (`gb10`, `strix-halo-linux`), or None.

        Returns:
            str | None: The qualified platform name, or None on any other machine.
        """
        if cls.is_gb10():
            return PLATFORM_GB10
        try:
            from dreamference.hardware.hardware_manager import HardwareManager

            detect = getattr(HardwareManager, "detect_platform", None)
            if detect is not None:
                detected = detect()
                if detected and detected != PLATFORM_GB10:
                    return str(detected)
        except Exception:  # noqa: BLE001 - a failed probe means "not a recognized node"
            return None
        return None

    @classmethod
    def version(cls) -> str:
        """Return Ragon's version.

        Returns:
        str: Ragon's version on this node.
        """
        from dreamference import __version__

        return __version__

    @classmethod
    def searxng_published_address(cls) -> str:
        """Return the address SearXNG publishes on.

        Returns:
        str: The address SearXNG's container publishes on, or "" when there is none.
        """
        from dreamference.chat.searxng_sidecar import SearxngSidecar

        return SearxngSidecar.published_address()

    @classmethod
    def summary(cls) -> dict[str, object]:
        """Return the settings and node id.

        Returns:
        Dict[str, object]: The settings and the node id, for `ragon-admin status`.
        """
        return {"node": NodeIdentity.read(), **NodeSettings.load()}
