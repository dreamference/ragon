"""An update never takes the memory guard away in silence (tracker #4260).

A model server that 0.9.11.1 started left no record of its container. The guard acts on nothing else, so
from its next start on that server has none. The update's own output and the node's status say so, with
the command that repairs it. An update that starts the server again leaves a record and says nothing.
"""

from __future__ import annotations

import shlex
import subprocess
import sys
from pathlib import Path

import pytest
from psi_threads import write_record

from dreamference.admin.update_power_actions import AdminUpdatePowerActions
from dreamference.cli import dreamference_cli_controller as controller
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server import psi_guard_unit, psi_watchdog
from dreamference.vllm_server.container_record import ContainerRecord
from tests import test_release_install as release
from tests.test_linux_node_update import (
    INSTALL_OPTIONS,
    _add_ci_imports,
    _installer_environment,
    _node_bundle,
    _OfflineRelease,
)
from tests.test_psi_guard_unit import RELEASED_UNIT
from tests.test_release_install import release_keys  # noqa: F401 - installer fixture

NAME = "dreamference-vllm-8000"
OLD, OTHER, NEW = "0c" * 32, "0d" * 32, "0e" * 32
INSPECT = "`docker ps -a --no-trunc`"
SAID = "has no memory guard"


def _unit(home: Path, name: str = NAME) -> None:
    unit = home / ".config/systemd/user/ragon-psi-guard.service"
    unit.parent.mkdir(parents=True, exist_ok=True)
    unit.write_text(RELEASED_UNIT.replace("psi_watchdog c1", f"psi_watchdog {name}"))


@pytest.fixture
def node(monkeypatch):
    """A node with the guard's unit; `holds` says which container has the name, None for no answer."""
    _unit(Path.home())
    holds = {"id": OLD, "running": "true"}

    def docker(argv, **_kwargs):
        if argv[0] != "docker" or holds["id"] is None:
            return subprocess.CompletedProcess(argv, 1, stdout="", stderr="no answer")
        return subprocess.CompletedProcess(argv, 0, f"{holds['id']} {holds['running']}\n", "")

    monkeypatch.setattr(psi_guard_unit.subprocess, "run", docker)
    monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", lambda: (0.0, 0.0))
    return holds


def test_the_installers_own_question_is_answered_on_a_guarded_and_an_unguarded_node(
    node, tmp_path, capsys
):
    ask = ["--config", str(tmp_path / "d.toml"), "server", "guard"]
    DreamferenceCLIController.run_cli(ask)
    said = capsys.readouterr().out
    assert SAID in said and INSPECT in said
    write_record(OLD, NAME)
    DreamferenceCLIController.run_cli(ask)
    assert capsys.readouterr().out == ""


def _command(tmp_path, capsys, *words):
    with pytest.raises(SystemExit) as ended:
        DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), *words])
    assert not ended.value.code
    return capsys.readouterr().out


@pytest.mark.parametrize("role", ["alone", "follows a primary", "waits for its primary"])
def test_the_notice_after_an_update_names_the_lost_guard_on_every_machine(
    node, tmp_path, capsys, role
):
    """`ragon update` and the installer both end with `node upgrade --notice`."""
    NodeIdentity.ensure()
    if role == "follows a primary":
        NodeSettings.write_value("primary", "9a0c1f5e-3f2b-4c4d-9f43-0d4a8f1f7c11")
    if role == "waits for its primary":
        NodeSettings.write_value("unpaired", True)
    said = _command(tmp_path, capsys, "node", "upgrade", "--notice")
    assert SAID in said and INSPECT in said and NAME in said


@pytest.mark.parametrize("words", [("node", "status"), ("status",)])
def test_the_nodes_status_names_the_lost_guard_until_the_server_was_started_again(
    node, monkeypatch, capsys, words
):
    def shown():
        if words == ("status",):
            config = controller.DreamferenceConfig()
            offline = {"healthy": True, "models": ["m"]}
            from rich.console import Console

            Console(width=400).print(DreamferenceCLIController._agent_status_table(config, offline))
            return capsys.readouterr().out
        from dreamference.node import NodeAdvertiser

        return NodeAdvertiser.status()

    assert SAID in shown() and INSPECT in shown()
    write_record(OLD, NAME)
    assert SAID not in shown()


@pytest.mark.parametrize(
    ("recorded", "holder", "running", "told"),
    [
        (None, OLD, "true", True),
        (None, OTHER, "true", True),  # The name has moved: it proves nothing either way.
        (None, None, "", True),  # Docker does not answer.
        (OLD, OLD, "true", False),
        (OLD, OTHER, "true", True),  # Made again by hand, or the name was given away.
        (OLD, OTHER, "false", False),  # What does not run needs no guard.
        (OLD, None, "", False),
        (OLD[:12], OLD, "true", True),
    ],
)
def test_only_a_server_that_the_guard_can_act_on_goes_without_the_notice(
    node, recorded, holder, running, told
):
    node["id"], node["running"] = holder, running
    if recorded is not None:
        write_record(recorded, NAME)
    notice = psi_guard_unit.PsiGuardUnit.notice()
    assert (notice is not None) is told
    if told:
        assert "ragon-admin server start" not in notice
        assert SAID in notice and INSPECT in notice and "\n" not in notice
    # Asking changes nothing: a name alone never makes a record.
    assert ContainerRecord.read(NAME) == (recorded if recorded == OLD else None)


def test_node_status_shows_the_unpaired_and_guard_notices_once(node):
    from dreamference.node import NodeAdvertiser
    from dreamference.node.unpaired_node import UnpairedNode

    NodeSettings.write_value("unpaired", True)
    unpaired = UnpairedNode.line()
    assert unpaired
    status = NodeAdvertiser.status()
    assert status.count(unpaired) == status.count(SAID) == 1
    assert status.index(unpaired) < status.index(SAID) < status.index("SearXNG published on")


@pytest.mark.parametrize("without", ["unit", "PSI"])
def test_a_machine_that_never_had_a_guard_is_not_told_of_one(node, monkeypatch, without):
    if without == "unit":
        psi_guard_unit.PsiGuardUnit.unit_file().unlink()
    else:
        monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", lambda: None)
    assert psi_guard_unit.PsiGuardUnit.notice() is None


def test_the_notice_identifies_the_name_on_a_nondefault_port(node):
    _unit(Path.home(), "dreamference-vllm-8001")
    notice = psi_guard_unit.PsiGuardUnit.notice()
    assert "dreamference-vllm-8001" in notice and INSPECT in notice


def test_an_update_from_the_admin_page_answers_with_the_notice(node, monkeypatch):
    monkeypatch.setattr(AdminUpdatePowerActions, "_installed_version", classmethod(lambda c: "2"))
    answer = AdminUpdatePowerActions._updated(True, "Installed 2.", "1")
    assert answer["summary"].startswith("Installed 2.") and INSPECT in answer["summary"]
    assert SAID not in AdminUpdatePowerActions._updated(False, "No network.", "1")["summary"]
    write_record(OLD, NAME)
    assert AdminUpdatePowerActions._updated(True, "Installed 2.", "1")["summary"] == "Installed 2."


# The real installer over a real older install, and its real `ragon-admin`

DOCKER = r"""#!/bin/sh
box="$HOME/boxes"; mkdir -p "$box"; echo "$*" >> "$HOME/docker.log"
for last in "$@"; do :; done
case "$1" in
    inspect)
        [ -f "$box/$last" ] || { echo "Error: No such object: $last" >&2; exit 1; }
        case "$*" in *State.Running*) echo "$(cat "$box/$last") true";; *) cat "$box/$last";; esac;;
    rm|stop) rm -f "$box/$last";;
    rename) mv "$box/$2" "$box/$3";;
    run)
        while [ $# -gt 0 ]; do [ "$1" = --cidfile ] && record="$2"; shift; done
        [ ! -e "$record" ] || { echo "container ID file found" >&2; exit 125; }
        printf %s NEW_ID > "$box/dreamference-vllm-8000"
        [ -z "$record" ] || printf %s NEW_ID > "$record";;
    ps)
        if [ "$*" = "ps -a --no-trunc" ]; then
            for entry in "$box"/*; do [ ! -f "$entry" ] || echo "$(cat "$entry") ${entry##*/}"; done
        fi;;
    logs|info|version) ;;
    *) echo "Error: No such object" >&2; exit 1;;
esac
"""

# What `model download` and `server start` need of a real node: the weights, the GPU and the image.
# `start_server` itself, the record and the guard's unit are the product's.
MACHINE = '''"""Imported by every Python of this test's venv; only `ragon-admin` gets the stand-ins."""
import sys
from pathlib import Path
from types import SimpleNamespace

words = " ".join(sys.orig_argv)


def local_only(event, args):
    """Refuses the network and writes down who asked for it, because the product may hide the error."""
    if event == "socket.getaddrinfo":
        host = args[0]
    elif event == "socket.connect" and isinstance(args[1], tuple):
        host = args[1][0]
    else:
        return
    host = host.decode() if isinstance(host, bytes) else host
    if host not in (None, "", "localhost", "::1") and not host.startswith("127."):
        with (Path.home() / "network.log").open("a") as log:
            log.write(f"{event} {host}: {words}\\n")
        raise OSError("this test reaches no network")


if "ragon-admin" in words:
    sys.addaudithook(local_only)
if "ragon-admin node upgrade" in words:  # It looks for other machines on the real network.
    from dreamference.node.node_browser import NodeBrowser

    NodeBrowser.browse = classmethod(lambda cls, *args, **kwargs: [])
if "ragon-admin model download" in words:
    from dreamference.cli import dreamference_cli_controller as cli

    cli.download_model_with_drafter = lambda *args, **kwargs: True
if "ragon-admin server start" in words:
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli
    from dreamference.hardware import model_disk_check
    from dreamference.hardware.hardware_manager import HardwareManager
    from dreamference.hardware.release_asset_downloader import ReleaseAssetDownloader
    from dreamference.hardware.hardware_telemetry import HardwareTelemetry
    from dreamference.vllm_server import DEFAULT_VLLM_IMAGE
    from dreamference.vllm_server.adapter_serving import AdapterServing
    from dreamference.vllm_server.model_gate import ModelGate
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager as Server

    import dreamference.hardware
    from dreamference.node.node_job import NodeJob

    NodeJob.node_airgap_level = classmethod(lambda cls: "off")
    dreamference.hardware.download_model = lambda *args, **kwargs: None
    box = HardwareTelemetry(is_gb10=True, gpu_name="NVIDIA GB10", driver_version="0", arch="aarch64",
        total_unified_memory_gb=128.0, available_memory_gb=128.0, used_memory_gb=0.0, vram_gb=0.0)
    ready = SimpleNamespace(server_ready=True, fatal=None, stop=lambda: None)
    HardwareManager.detect_gb10_hardware = classmethod(lambda cls: box)
    model_disk_check.check_model_disk = lambda model: None
    ReleaseAssetDownloader.ensure = classmethod(lambda cls, *args: True)  # 1.7 GB otherwise.
    AdapterServing.prepare = classmethod(lambda cls, *args: False)
    ModelGate.start = classmethod(lambda cls, *args: True)
    Server.is_docker_available = lambda self: True
    Server.ensure_docker_image = lambda self, *args: True
    Server.check_host_safety = classmethod(lambda cls: None)
    Server.ragon_serve_plan = lambda self, *args: None
    Server._evict_model_page_cache = staticmethod(lambda model: 0.0)
    Server.build_launch_command = lambda self, **kwargs: ["docker", "run", DEFAULT_VLLM_IMAGE]
    Cli._prepare_model_load = classmethod(lambda cls, *args: (None, ready))
    Cli._wait_for_model_server = classmethod(lambda cls, *args: None)
    Cli._after_server_ready = classmethod(lambda cls, *args: None)
'''


@pytest.fixture
def old_node(tmp_path, monkeypatch):
    """A node of an older release, installed by the installer, whose model server runs."""
    if sys.platform != "linux" or psi_watchdog.read_memory_pressure_full() is None:
        pytest.skip("the memory guard of a Linux node needs a kernel with PSI")
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))
    env = _installer_environment(tmp_path, home, monkeypatch)
    for name, text in (("docker", DOCKER.replace("NEW_ID", NEW)), ("systemctl", "#!/bin/sh\n")):
        (home / "fakebin" / name).write_text(text, encoding="utf-8")
        (home / "fakebin" / name).chmod(0o755)

    def install(version, *options, **extra):
        bundle = _node_bundle(tmp_path / version, version)
        words = ("--from", str(bundle), *options)
        return release.run_install(home, _OfflineRelease(), *words, env_extra={**env, **extra})

    first = install("9.9.8", *INSTALL_OPTIONS)
    assert first.returncode == 0, first.stdout + first.stderr
    assert SAID not in first.stdout
    venv = home / ".local/share/dreamference/venv"
    _add_ci_imports(venv)
    (site,) = venv.glob("lib/python*/site-packages")
    (site / "machine_of_this_test.py").write_text(MACHINE, encoding="utf-8")
    with (site / "fixture-imports.pth").open("a", encoding="utf-8") as lines:
        lines.write("import machine_of_this_test\n")
    _unit(home)
    (home / "boxes").mkdir(exist_ok=True)
    (home / "boxes" / NAME).write_text(OLD)
    yield home, install
    asked = home / "network.log"
    assert not asked.exists(), asked.read_text()


@pytest.mark.parametrize("way", ["by hand", "sent by the primary"])
@pytest.mark.parametrize("holder", [OLD, OTHER], ids=["its name", "name moved"])
def test_an_update_that_leaves_the_old_server_running_says_that_its_guard_is_lost(
    old_node, way, holder
):
    home, install = old_node
    boxes = home / "boxes"
    if holder == OTHER:
        (boxes / NAME).rename(boxes / "model-server")
    (boxes / NAME).write_text(holder)
    extra = {"RAGON_JOINS_CLUSTER": "1"} if way == "sent by the primary" else {}
    updated = install("9.9.9", *INSTALL_OPTIONS, **extra)
    assert updated.returncode == 0, updated.stdout + updated.stderr
    assert updated.stdout.count(SAID) == 1 and INSPECT in updated.stdout
    notice = next(line for line in updated.stdout.splitlines() if SAID in line)
    assert "ragon-admin server start" not in notice
    # Follow the notice using the install's Docker client. Identify the holder without changing it.
    commands = notice.split("`")[1::2]
    assert commands == [INSPECT.strip("`")]
    checked = subprocess.run(
        [home / "fakebin" / "docker", *shlex.split(commands[0])[1:]],
        capture_output=True,
        text=True,
        check=True,
    )
    assert f"{holder} {NAME}" in checked.stdout
    # The old server still runs, and nobody made it a target by its name.
    if holder == OTHER:
        assert f"{OLD} model-server" in checked.stdout
        assert (boxes / "model-server").read_text() == OLD
    assert (boxes / NAME).read_text() == holder
    assert not (home / ".local/state/ragon/containers" / f"{NAME}.cid").exists()


def test_who_follows_the_advice_keeps_the_container_that_took_the_name(old_node):
    """Bug #4389: the start that the notice names removes whatever container has the name."""
    home, install = old_node
    boxes = home / "boxes"
    (boxes / NAME).rename(boxes / "model-server")
    (boxes / NAME).write_text(OTHER)
    updated = install("9.9.9", *INSTALL_OPTIONS)
    (notice,) = [line for line in updated.stdout.splitlines() if SAID in line]
    *before, start = re.findall(r"`([^`]+)`", notice)
    assert start == "ragon-admin server start"
    ragon_admin = home / ".local/share/dreamference/venv/bin/ragon-admin"
    assert shutil.which("docker") == str(home / "fakebin/docker")  # Never this machine's own.
    # The notice cannot know the name that the model server has now.
    stop = "docker stop model-server"
    for command in [*before, stop, start.replace("ragon-admin", shlex.quote(str(ragon_admin)))]:
        ran = subprocess.run(["sh", "-c", command], capture_output=True, text=True, check=False)
        assert ran.returncode == 0, ran.stdout + ran.stderr
    assert (boxes / NAME).read_text() == NEW
    assert (home / ".local/state/ragon/containers" / f"{NAME}.cid").read_text() == NEW
    assert sorted(box.read_text() for box in boxes.iterdir()) == [OTHER, NEW]


def test_an_update_that_starts_the_server_again_guards_it_and_says_nothing(old_node):
    home, install = old_node
    options = [option for option in INSTALL_OPTIONS if option != "--no-model"]
    updated = install("9.9.9", *options)
    log = "".join(p.read_text() for p in (home / ".local/state/dreamference").glob("*.log"))
    assert updated.returncode == 0, updated.stdout + updated.stderr + log
    assert "model server started" in updated.stdout, log
    assert (home / "boxes" / NAME).read_text() == NEW
    assert (home / ".local/state/ragon/containers" / f"{NAME}.cid").read_text() == NEW
    assert SAID not in updated.stdout
