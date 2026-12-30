"""NetworkManager's retry limit and the reconnect watchdog (dreamference/vllm_server/network_retry_forever.py).

Every reading and every file is mocked: the suite never touches the real network settings.
"""

import os
import subprocess

import pytest

from dreamference.node import NodePrepare
from dreamference.vllm_server import HostSafetySetup, NetworkRetryForever
from dreamference.vllm_server import network_retry_forever as module
from dreamference.vllm_server.network_retry_forever import (
    DAEMON_RELOAD_COMMAND,
    ENABLE_TIMER_COMMAND,
    OLD_CONF_PATH,
    REMOVE_OLD_CONF_COMMAND,
    SCRIPT_PATH,
    SCRIPT_TEXT,
    SERVICE_PATH,
    SERVICE_TEXT,
    STEP_NAME,
    TIMER_PATH,
    TIMER_TEXT,
    WRITE_SCRIPT_COMMAND,
    WRITE_SERVICE_COMMAND,
    WRITE_TIMER_COMMAND,
)

WIFI = "11111111-2222-3333-4444-555555555555"
ETH = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
VPN = "99999999-8888-7777-6666-555555555555"
FILES = {SCRIPT_PATH: SCRIPT_TEXT, SERVICE_PATH: SERVICE_TEXT, TIMER_PATH: TIMER_TEXT}


def modify(uuid):
    return ["nmcli", "connection", "modify", uuid, "connection.autoconnect-retries", "0"]


@pytest.fixture
def network(monkeypatch):
    state = {
        "nm": True,
        "files": {},
        "timer": False,
        "retries": {WIFI: "-1 (default)", ETH: "-1 (default)", VPN: "3"},
    }

    def read(cls, argv):
        if not state["nm"]:
            return None
        if "RUNNING" in argv:
            return "running\n"
        if argv[0] == "systemctl":
            return "ok\n" if state["timer"] else None
        if argv[-2:] == ["connection", "show"]:
            return f"{WIFI}:802-11-wireless\n{ETH}:802-3-ethernet\n{VPN}:vpn\n"
        if module.SETTING in argv:
            return state["retries"][argv[-1]] + "\n"
        raise AssertionError(f"unexpected reading {argv!r}")

    monkeypatch.setattr(NetworkRetryForever, "_read", classmethod(read))
    monkeypatch.setattr(
        NetworkRetryForever, "_read_file", classmethod(lambda cls, path: state["files"].get(path))
    )
    return state


def installed(state):
    state["files"].update(FILES)
    state["timer"] = True
    state["retries"][WIFI] = state["retries"][ETH] = "0 (forever)"


def test_a_fresh_host_gets_profiles_set_and_the_watchdog_installed_without_a_restart(network):
    step = NetworkRetryForever.step()
    assert step["name"] == STEP_NAME
    assert step["commands"] == [
        modify(WIFI),
        modify(ETH),
        WRITE_SCRIPT_COMMAND,
        WRITE_SERVICE_COMMAND,
        WRITE_TIMER_COMMAND,
        DAEMON_RELOAD_COMMAND,
        ENABLE_TIMER_COMMAND,
    ]
    assert not any("restart" in part for command in step["commands"] for part in command)


def test_a_profile_with_its_own_number_is_modified_and_other_types_are_left(network):
    installed(network)
    network["retries"][WIFI] = "4"
    network["retries"][VPN] = "1"
    assert NetworkRetryForever.step()["commands"] == [modify(WIFI)]


def test_the_old_drop_in_is_removed(network):
    installed(network)
    network["files"][OLD_CONF_PATH] = "[connection]\nconnection.autoconnect-retries=0\n"
    assert NetworkRetryForever.step()["commands"] == [REMOVE_OLD_CONF_COMMAND]


def test_a_stopped_timer_is_enabled_without_rewriting_files(network):
    installed(network)
    network["timer"] = False
    assert NetworkRetryForever.step()["commands"] == [ENABLE_TIMER_COMMAND]


def test_a_changed_script_is_rewritten_and_systemd_reloaded(network):
    installed(network)
    network["files"][SCRIPT_PATH] = "#!/bin/sh\nexit 0\n"
    assert NetworkRetryForever.step()["commands"] == [
        WRITE_SCRIPT_COMMAND,
        DAEMON_RELOAD_COMMAND,
        ENABLE_TIMER_COMMAND,
    ]


def test_a_host_that_is_done_has_no_step_and_is_idempotent(network):
    installed(network)
    assert NetworkRetryForever.step() is None


def test_without_networkmanager_there_is_no_step(network):
    network["nm"] = False
    assert NetworkRetryForever.step() is None


def test_the_watchdog_skips_a_cabled_host_and_only_connects_wifi_devices_that_are_disconnected():
    assert 'grep -q "^ethernet:connected" && exit 0' in SCRIPT_TEXT
    assert '$2=="wifi" && $3=="disconnected"' in SCRIPT_TEXT
    assert 'nmcli device connect "$d"' in SCRIPT_TEXT
    assert "OnUnitActiveSec=1min" in TIMER_TEXT and "ExecStart=" + SCRIPT_PATH in SERVICE_TEXT


def test_the_step_is_in_host_check_and_setup(network, monkeypatch):
    for other in (
        "_sysstat_step",
        "_oom_step",
        "_swap_step",
        "_container_step",
        "_sandbox_step",
        "_wifi_step",
    ):
        monkeypatch.setattr(HostSafetySetup, other, classmethod(lambda cls: None))
    monkeypatch.setattr(HostSafetySetup, "_sysctl_steps", classmethod(lambda cls: []))
    assert STEP_NAME in [step["name"] for step in HostSafetySetup.steps()]


@pytest.mark.parametrize(
    "command, allowed",
    [
        (WRITE_SCRIPT_COMMAND, True),
        (WRITE_SERVICE_COMMAND, True),
        (WRITE_TIMER_COMMAND, True),
        (REMOVE_OLD_CONF_COMMAND, True),
        (DAEMON_RELOAD_COMMAND, True),
        (ENABLE_TIMER_COMMAND, True),
        (modify(WIFI), True),
        (["nmcli", "connection", "modify", WIFI, "connection.autoconnect-retries", "5"], False),
        (["nmcli", "connection", "modify", "--help", "connection.autoconnect-retries", "0"], False),
        (["nmcli", "connection", "modify", WIFI, "ipv4.method", "manual"], False),
        (["nmcli", "general", "reload"], False),
        (["systemctl", "restart", "NetworkManager"], False),
        (["systemctl", "enable", "--now", "sshd.service"], False),
        (["sh", "-c", "echo x > /etc/NetworkManager/conf.d/x.conf"], False),
    ],
)
def test_node_prepare_runs_only_the_exact_commands(command, allowed):
    if not allowed:
        assert not NetworkRetryForever.is_fix_command(command)
    else:
        assert NetworkRetryForever.is_fix_command(command)
        assert NodePrepare.allowed(command) is True


def reconnects(tmp_path, devices, gateways):
    """Runs the installed script under `sh` with a stand-in nmcli; the devices it reconnects."""
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    listing = "".join(f"{name}:{kind}:{state}\n" for name, kind, state in devices)
    cases = "".join(
        f"  *' device show {name}') printf '%s\\n%s\\n' '{v4}' '{v6}' ;;\n"
        for name, (v4, v6) in gateways.items()
    )
    (bin_dir / "nmcli").write_text(
        "#!/bin/sh\n"
        'case " $*" in\n'
        f"  *' -f TYPE,STATE dev') printf '%s' '{listing}' | cut -d: -f2,3 ;;\n"
        f"  *' -f DEVICE,TYPE,STATE dev') printf '%s' '{listing}' ;;\n"
        f"{cases}"
        "  ' device connect '*) echo \"$3\" >>\"$CONNECTED\" ;;\n"
        "  *) exit 2 ;;\n"
        "esac\n"
    )
    (bin_dir / "logger").write_text("#!/bin/sh\n")
    for stand_in in bin_dir.iterdir():
        stand_in.chmod(0o755)
    connected = tmp_path / "connected"
    env = {"PATH": f"{bin_dir}:{os.environ['PATH']}", "CONNECTED": str(connected)}
    subprocess.run(["sh", "-c", SCRIPT_TEXT], env=env, check=True, timeout=30)
    return connected.read_text().split() if connected.exists() else []


WIFI_DOWN = ("wlan0", "wifi", "disconnected")
CABLE = ("eth0", "ethernet", "connected")


@pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #6058: any cable stops the Wi-Fi recovery"
)
def test_a_direct_ethernet_link_does_not_skip_wifi_recovery(tmp_path):
    assert reconnects(tmp_path, [CABLE, WIFI_DOWN], {"eth0": ("", "")}) == ["wlan0"]


@pytest.mark.parametrize(
    "gateway", [("192.0.2.1", ""), ("", "fe80\\:\\:1")], ids=["ipv4", "ipv6 only"]
)
def test_a_wired_uplink_still_skips_wifi_recovery(tmp_path, gateway):
    assert reconnects(tmp_path, [CABLE, WIFI_DOWN], {"eth0": gateway}) == []


def test_a_wired_uplink_beside_a_direct_link_still_skips_wifi_recovery(tmp_path):
    devices = [CABLE, ("eth1", "ethernet", "connected"), WIFI_DOWN]
    gateways = {"eth0": ("", ""), "eth1": ("192.0.2.1", "")}
    assert reconnects(tmp_path, devices, gateways) == []
