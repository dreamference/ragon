"""`sudo ragon-admin node prepare`.

every root step of a node install, and nothing else (specs/DREAMFERENCE_RAGON_FLEET.md §7.3).

It is the one command a person types once on a new GB10, and the one `node provision` runs there
with `sudo`. It acts for the user who invoked sudo (`SUDO_USER`), reads each setting before it
changes it, prints every command before running it, and changes only what is missing:

- the host settings a model load is refused without (`HostSafetySetup.steps()`), and with them
  Wi-Fi power saving turned off on a connected Wi-Fi connection, which loses the multicast mDNS
  clients find a node by (`WifiPowerSave`; the one NetworkManager setting this command changes,
  decided);
- the user in the `docker` group, which NVIDIA's first-boot wizard does not do;
- lingering, which jobs and Night Shift need;
- the Avahi service file, created empty and owned by the user, so `node enable` (run as the user)
  fills it with no root;
- the AppArmor profile that lets bubblewrap sandbox (`SandboxPrerequisite.fix_commands()`);
- NVIDIA's telemetry service, disabled always (decided), as Ragon disables vLLM's.

What it never touches: sshd, netplan, NetworkManager beyond that one Wi-Fi setting, the firewall,
users and passwords, APT sources, kernel parameters other than the host settings' two sysctls, and
NVIDIA's services other than the telemetry one. A step that can lock someone out of a machine is not
automated: the Wi-Fi change is `nmcli connection modify <connection> 802-11-wireless.powersave 2`,
which takes effect at the next reconnect, and `iw dev <interface> set power_save off`, which takes
effect now; neither reconnects, so an SSH session that runs it survives.
"""

import os
import subprocess
import sys
from pathlib import Path
from typing import Any, Final

try:  # POSIX only: a node never runs on Windows yet, so its account helpers fail there, not at import
    import grp
    import pwd
except ImportError:  # pragma: no cover
    grp = None  # type: ignore[assignment]
    pwd = None  # type: ignore[assignment]

ROOT_USER: Final[str] = "root"
DOCKER_GROUP: Final[str] = "docker"
GPU_GROUPS: Final[tuple[str, ...]] = ("video", "render")
PLATFORM_STRIX_HALO_LINUX: Final[str] = "strix-halo-linux"
UNIT_ACTIVE: Final[str] = "active"
BUBBLEWRAP_STEP: Final[str] = "let bubblewrap create its sandbox"
TELEMETRY_UNIT: Final[str] = "nvidia-dgx-telemetry"
LINGER_DIR: Final[str] = "/var/lib/systemd/linger"
AVAHI_SERVICES_DIR: Final[str] = "/etc/avahi/services"

# The words a prepare command may never contain: the things provisioning promises not to touch.
# The two Wi-Fi power-saving commands and the three retry-forever ones are the exceptions, matched
# whole (`WifiPowerSave.is_fix_command`, `NetworkRetryForever.is_fix_command`); every other nmcli command is refused.
FORBIDDEN: Final[tuple] = (
    "sshd",
    "ssh.service",
    "ssh.socket",
    "netplan",
    "NetworkManager",
    "nmcli",
    "ufw",
    "iptables",
    "nft",
    "passwd",
    "chpasswd",
    "useradd",
    "userdel",
    "sources.list",
    "visudo",
    "sudoers",
)


def _say(text: str) -> None:
    """Writes one line for the person preparing the machine, and shows it at once."""
    sys.stdout.write(text + "\n")
    sys.stdout.flush()


class NodePrepare:
    """The root half of setting up a node, for `SUDO_USER`."""

    @classmethod
    def user(cls) -> str | None:
        """Returns the account the steps are for.

        Returns:
            str | None: The account the steps are for: the user who ran sudo.
        """
        name = os.environ.get("SUDO_USER")
        return name if name and name != ROOT_USER else None

    @classmethod
    def steps(cls, user: str) -> list[dict[str, Any]]:
        """Lists what has to change on this machine for `user`.

        Args:
            user: The account the node runs as.

        Returns:
            List[Dict[str, Any]]: In order, each with `name`, `why`, and `commands` (argv lists,
            run as root) or `manual` (what to do by hand). Empty when the machine is ready.
        """
        found: list[dict[str, Any]] = []
        for step in (
            *cls._host_steps(user),
            cls._docker_step(user),
            *cls._gpu_group_steps(user),
            cls._linger_step(user),
            cls._avahi_step(user),
            cls._sandbox_step(),
            cls._telemetry_step(),
            cls._door_step(user),
        ):
            if step is not None:
                found.append(step)
        return found

    @classmethod
    def run(cls) -> bool:
        """Applies every missing step as root, printing each command first.

        Returns:
            bool: True when nothing is left to do afterwards.
        """
        return cls.exit_status() == 0

    @classmethod
    def exit_status(cls) -> int:
        """Does what `run` does; returns the command's exit status.

        Returns:
            int: 0 when nothing is left to do, 1 when something is, and as `node door --install`
            does when only the cluster's name is left: another machine holds it.
        """
        if not hasattr(os, "geteuid") or os.geteuid() != 0:
            _say(
                "❌ node prepare changes the machine outside your home folder; run it as "
                "`sudo ragon-admin node prepare`."
            )
            return 1
        user = cls.user()
        if user is None:
            _say(
                "❌ node prepare acts for the user who ran sudo, and SUDO_USER is not set "
                "(run it with sudo from your own account, not from a root shell)."
            )
            return 1
        steps = cls.steps(user)
        if not steps:
            return cls._verdict(user, [], "nothing to do; ")
        for number, step in enumerate(steps, 1):
            _say(f"{number}. {step['name']}: {step['why']}.")
            if step.get("manual"):
                _say(f"   {step['manual']}")
                continue
            for command in step["commands"]:
                if not cls._execute(command):
                    _say(f'❌ That command failed; the rest of "{step["name"]}" was skipped.')
                    break
        return cls._verdict(user, [step["name"] for step in cls.steps(user)])

    @classmethod
    def _verdict(cls, user: str, remaining: list[str], done: str = "") -> int:
        """Says what is left, or that the machine is ready; returns the exit status."""
        door = cls._door_answers(user)
        if remaining:
            _say(f"⚠️  Still to do: {'; '.join(remaining)}.")
            return 1
        if not door:
            _say(f"✅ node prepare: {done}this machine is ready for {user}.")
        return door

    @classmethod
    def _door_answers(cls, user: str) -> int:
        """Looks at `user`'s door as `node door --install` does; 0 when there is none to look at."""
        from dreamference.node.cluster_door import ClusterDoor
        from dreamference.node.cluster_door_setup import ClusterDoorSetup

        try:
            home = pwd.getpwnam(user).pw_dir
        except KeyError:
            return 0
        if not ClusterDoorSetup.installed(user):
            return 0
        # The node's settings are the user's, not root's.
        os.environ["HOME"] = home
        return ClusterDoorSetup.opened() if ClusterDoor.open_here() else 0

    # -- the steps ------------------------------------------------------------------------------

    @classmethod
    def _host_steps(cls, user: str) -> list[dict[str, Any]]:
        from dreamference.vllm_server.host_safety_setup import HostSafetySetup

        # The sandbox check of `HostSafetySetup` runs bubblewrap from the invoking user's systemd,
        # which root does not have; this class checks the profile itself (`_sandbox_step`). Wi-Fi
        # power saving stays in: a node on Wi-Fi with it on is one clients cannot find.
        return [
            step
            for step in HostSafetySetup.steps(airgap_user=user)
            if step["name"] != BUBBLEWRAP_STEP
        ]

    @classmethod
    def _docker_step(cls, user: str) -> dict[str, Any] | None:
        try:
            members = grp.getgrnam("docker").gr_mem
        except KeyError:
            return {
                "name": "Docker without sudo",
                "why": "there is no `docker` group on this machine",
                "manual": "install Docker (NVIDIA's DGX OS ships it), then run node prepare again",
            }
        if user in members or cls._primary_group(user) == DOCKER_GROUP:
            return None
        return {
            "name": "Docker without sudo",
            "why": f"{user} is not in the docker group, which the first-boot wizard does not add",
            "commands": [["usermod", "-aG", "docker", user]],
        }

    @classmethod
    def _is_strix_halo(cls) -> bool:
        """Tell whether this machine is an AMD Strix Halo Linux node."""
        try:
            from dreamference.hardware.hardware_manager import HardwareManager

            detect = getattr(HardwareManager, "detect_platform", None)
            return bool(detect is not None and detect() == PLATFORM_STRIX_HALO_LINUX)
        except Exception:  # noqa: BLE001 - a failed probe means not Strix Halo
            return False

    @classmethod
    def _gpu_group_steps(cls, user: str) -> list[dict[str, Any]]:
        """Add `user` to `video` and `render` on Strix Halo, where they own `/dev/kfd` and `/dev/dri`."""
        if not cls._is_strix_halo():
            return []
        steps: list[dict[str, Any]] = []
        primary = cls._primary_group(user)
        for group_name in GPU_GROUPS:
            try:
                members = grp.getgrnam(group_name).gr_mem
            except KeyError:
                steps.append(
                    {
                        "name": f"{group_name} group",
                        "why": f"there is no `{group_name}` group on this machine",
                        "manual": f"create `{group_name}` (`sudo groupadd {group_name}`), then run node prepare again",
                    }
                )
                continue
            if user in members or primary == group_name:
                continue
            steps.append(
                {
                    "name": f"{group_name} group",
                    "why": f"{user} is not in `{group_name}`, which owns the AMD GPU device nodes",
                    "commands": [["usermod", "-aG", group_name, user]],
                }
            )
        return steps

    @classmethod
    def _linger_step(cls, user: str) -> dict[str, Any] | None:
        if Path(LINGER_DIR, user).exists():
            return None
        return {
            "name": "lingering",
            "why": "a job or a model load started over SSH stops with the connection without it",
            "commands": [["loginctl", "enable-linger", user]],
        }

    @classmethod
    def _avahi_step(cls, user: str) -> dict[str, Any] | None:
        from dreamference.node.node_service_file import NodeServiceFile

        path = NodeServiceFile.service_path
        if not Path(AVAHI_SERVICES_DIR).is_dir() and path.parent == Path(AVAHI_SERVICES_DIR):
            return {
                "name": "advertising",
                "why": "Avahi is not installed (no /etc/avahi/services)",
                "manual": "install avahi-daemon, which DGX OS ships, then run node prepare again",
            }
        try:
            if path.stat().st_uid == pwd.getpwnam(user).pw_uid:
                return None
        except (OSError, KeyError):
            pass
        group = cls._primary_group(user) or user
        return {
            "name": "advertising",
            "why": f"the service file must be {user}'s, so `node enable` and `server start` "
            f"rewrite it with no root",
            "commands": [["install", "-m", "644", "-o", user, "-g", group, "/dev/null", str(path)]],
        }

    @classmethod
    def _sandbox_step(cls) -> dict[str, Any] | None:
        from dreamference.vllm_server.sandbox_prerequisite import PROFILE_PATH, SandboxPrerequisite

        if Path(PROFILE_PATH).is_file() and cls._profile_loaded():
            return None
        commands = SandboxPrerequisite.fix_commands()
        if commands is None:
            return None
        return {
            "name": "let bubblewrap create its sandbox",
            "why": "Ubuntu refuses user namespaces to programs without an AppArmor profile, so "
            "`ragon`'s command sandbox, Night Shift and the code indexers would fail",
            "commands": commands,
        }

    @classmethod
    def _telemetry_step(cls) -> dict[str, Any] | None:
        enabled = cls._systemctl("is-enabled", TELEMETRY_UNIT)
        active = cls._systemctl("is-active", TELEMETRY_UNIT)
        if enabled not in ("enabled", "static", "enabled-runtime") and active != UNIT_ACTIVE:
            return None
        return {
            "name": "NVIDIA's telemetry",
            "why": f"{TELEMETRY_UNIT} reports to NVIDIA; Ragon turns telemetry off, as it did "
            f"for vLLM and the web UI (NVIDIA's service: `systemctl enable --now "
            f"{TELEMETRY_UNIT}` puts it back)",
            "commands": [["systemctl", "disable", "--now", TELEMETRY_UNIT]],
        }

    @classmethod
    def _door_step(cls, user: str) -> dict[str, Any] | None:
        from dreamference.node.cluster_door_setup import ClusterDoorSetup

        try:
            if not ClusterDoorSetup.missing(user):
                return None
        except KeyError:
            return None
        return {
            "name": "the cluster's door",
            "why": "clients reach the web page, sign-in and the models at https://ragon.local, and "
            "port 443 is root's to open",
            "commands": [ClusterDoorSetup.command()],
        }

    # -- readings and the one place commands run --------------------------------------------------

    @classmethod
    def _primary_group(cls, user: str) -> str | None:
        try:
            return grp.getgrgid(pwd.getpwnam(user).pw_gid).gr_name
        except KeyError:
            return None

    @classmethod
    def _profile_loaded(cls) -> bool:
        from dreamference.vllm_server.sandbox_prerequisite import PROFILE_NAME

        try:
            return any(
                line.split(" ")[0] == PROFILE_NAME
                for line in Path("/sys/kernel/security/apparmor/profiles").read_text().splitlines()
            )
        except OSError:
            return False

    @classmethod
    def _systemctl(cls, verb: str, unit: str) -> str:
        try:
            result = subprocess.run(
                ["systemctl", verb, unit], capture_output=True, text=True, timeout=15, check=False
            )
        except (OSError, subprocess.SubprocessError):
            return ""
        return result.stdout.strip()

    @classmethod
    def allowed(cls, command: list[str]) -> bool:
        """Whether node prepare may run a command.

        one of the two Wi-Fi power-saving commands, matched whole, or a command with none of the
        `FORBIDDEN` words in it.

        Args:
            command: The command, as root, without `sudo`.

        Returns:
            bool: False for anything that would touch sshd, the network beyond that Wi-Fi setting,
            the firewall, accounts or APT sources.
        """
        from dreamference.vllm_server.network_retry_forever import NetworkRetryForever
        from dreamference.vllm_server.wifi_power_save import WifiPowerSave

        if WifiPowerSave.is_fix_command(command) or NetworkRetryForever.is_fix_command(command):
            return True
        if command and Path(str(command[0])).name in ("nmcli", "iw"):
            return False
        return not any(word in str(part) for part in command for word in FORBIDDEN)

    @classmethod
    def _execute(cls, command: list[str]) -> bool:
        if not cls.allowed(command):
            _say(f"❌ Refused, node prepare never runs this: {' '.join(command)}")
            return False
        _say(f"🔑 {' '.join(command)}")
        try:
            return subprocess.run(command, check=False).returncode == 0
        except OSError as error:
            _say(f"❌ {error}")
            return False
