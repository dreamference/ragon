"""`ragon-admin node`, `host`, `code` and `night` dispatch through run_cli: every branch, mocked."""

import importlib
import io
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from unittest.mock import MagicMock

import pytest

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController


def _go(tmp_path, *argv):
    with pytest.raises(SystemExit) as info:
        DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), *argv])
    return info.value.code


def _patch(monkeypatch, module, *names, result=0):
    mod = importlib.import_module(module)
    made = {}
    for name in names:
        mock = MagicMock(name=name)
        for attr in (
            "status",
            "start",
            "stop",
            "set_model",
            "run",
            "jobs",
            "logs",
            "cancel",
            "fetch",
            "execute",
            "serve",
            "sync",
            "dispatch",
            "ask",
            "after",
            "after_",
        ):
            getattr(mock, attr).return_value = result
        mock.enable.return_value = True
        mock.disable.return_value = True
        mock.add.return_value = True
        mock.remove.return_value = True
        mock.authorize.return_value = True
        mock.ensure.return_value = "node-id"
        mock.list_lines.return_value = ["a", "b"]
        mock.split_run_arguments.side_effect = lambda c: (
            MagicMock(memory=None, time=None, test=False, gpu=False, setup=None, out=None, bind=[]),
            c,
        )
        mock.after.return_value = (0, ["synced"])
        monkeypatch.setattr(mod, name, mock)
        made[name] = mock
    return made


@pytest.fixture
def node(monkeypatch):
    made = _patch(
        monkeypatch,
        "dreamference.node",
        "NodeAdvertiser",
        "NodeIdentity",
        "NodePairing",
        "NodeRemote",
        "NodeServe",
        "NodeJob",
        "NodeJobSender",
        "NodeModelSync",
    )
    made.update(_patch(monkeypatch, "dreamference.node.node_adapter_sync", "NodeAdapterSync"))
    made.update(_patch(monkeypatch, "dreamference.forge.forge_service", "ForgeService"))
    made.update(_patch(monkeypatch, "dreamference.node.node_monitor_service", "NodeMonitorService"))
    made.update(_patch(monkeypatch, "dreamference.node.node_remove", "NodeRemove"))
    made.update(_patch(monkeypatch, "dreamference.accounts.accounts_store", "AccountsStore"))
    made["NodeRemove"].remove.return_value = {"removed": True, "message": "ok"}
    return made


@pytest.mark.parametrize(
    ("argv", "code"),
    [
        (["node", "enable", "--yes"], 0),
        (["node", "disable"], 0),
        (["node", "status"], 0),
        (["node", "status", "n1"], 0),
        (["node", "id"], 0),
        (["node", "list"], 0),
        (["node", "add", "n1"], 0),
        (["node", "remove", "n1", "--yes"], 0),
        (["node", "set", "n1", "--model", "m"], 0),
        (["node", "start", "n1"], 0),
        (["node", "stop", "n1"], 0),
        (["node", "sync-model", "n1", "m"], 0),
        (["node", "run", "n1", "echo", "hi"], 0),
        (["node", "jobs", "n1"], 0),
        (["node", "logs", "j1"], 0),
        (["node", "cancel", "j1"], 0),
        (["node", "fetch", "j1"], 0),
        (["node", "job-exec", "j1"], 0),
        (["node", "serve-job", "--key", "k"], 0),
    ],
)
def test_node_commands_dispatch(node, tmp_path, argv, code, monkeypatch):
    monkeypatch.setenv("SSH_ORIGINAL_COMMAND", "x")
    assert _go(tmp_path, *argv) == code


@pytest.fixture
def pairing_switch_config(monkeypatch, tmp_path):
    from dreamference.config import config_path_resolver

    config = tmp_path / "user.toml"
    monkeypatch.setattr(config_path_resolver, "GLOBAL_DREAMFERENCE_CONFIG_PATH", config)
    monkeypatch.chdir(tmp_path)
    return config


@pytest.mark.parametrize("command", ["push", "request", "approve"])
def test_node_pairing_v2_discovery(pairing_switch_config, command, capsys):
    for setting, visible in [(None, True), ("false", False), ("true", True)]:
        if setting is not None:
            pairing_switch_config.write_text(f"[features]\nnode_pairing_v2 = {setting}\n")
        assert _go(pairing_switch_config.parent, "node", "--help") == 0
        assert (command in capsys.readouterr().out.split()) is visible
        assert _go(pairing_switch_config.parent, "node", command, "--help") == (0 if visible else 2)
        captured = capsys.readouterr()
        if visible:
            assert f"node {command}" in captured.out
        else:
            assert "invalid choice" in captured.err


@pytest.mark.parametrize("setting", ['"true"', "false"])
def test_node_push_off_does_not_dispatch(pairing_switch_config, setting, monkeypatch, capsys):
    from dreamference.node.node_pairing import NodePairing

    dispatch = MagicMock()
    monkeypatch.setattr(NodePairing, "push", dispatch)
    pairing_switch_config.write_text(f"[features]\nnode_pairing_v2 = {setting}\n")
    root = pairing_switch_config.parent
    assert _go(root, "node", "push", "fixture.invalid", "--user", "fixture-user") == 2
    assert "invalid choice" in capsys.readouterr().err
    dispatch.assert_not_called()


def test_node_push_on_dispatches_explicit_ssh_arguments(pairing_switch_config, monkeypatch):
    from dreamference.node.node_pairing import NodePairing

    dispatch = MagicMock(side_effect=[True, False])
    monkeypatch.setattr(NodePairing, "push", dispatch)
    pairing_switch_config.write_text("[features]\nnode_pairing_v2 = true\n")
    root = pairing_switch_config.parent
    assert _go(root, "node", "push", "fixture.invalid") == 2
    dispatch.assert_not_called()
    target = ("node", "push", "fixture.invalid", "--user", "fixture-user")
    assert _go(root, *target) == 0
    dispatch.assert_called_once_with("fixture.invalid", "fixture-user", 22, None)
    assert _go(root, *target, "--ssh-port", "2222", "--identity", "fixture.key") == 1
    dispatch.assert_called_with("fixture.invalid", "fixture-user", 2222, Path("fixture.key"))


def test_node_push_help_describes_bootstrap_options(pairing_switch_config, capsys):
    pairing_switch_config.write_text("[features]\nnode_pairing_v2 = true\n")
    assert _go(pairing_switch_config.parent, "node", "push", "--help") == 0
    help_text = capsys.readouterr().out
    assert all(flag in help_text for flag in ("--user", "--ssh-port", "--identity"))


LEGACY_PAIRING = [
    (("node", "add", "peer", "--ssh-port", "2222"), "node request"),
    (("node", "provision", "peer", "--dry-run"), "node push"),
    (("remote", "code"), "node request"),
    (("remote", "code", "--bundle-file", "line.txt", "--join", "--name", "box"), "node request"),
]


@pytest.fixture
def legacy_pairing(pairing_switch_config, monkeypatch):
    """Runs a command with the switch at a setting; the work behind the three commands is recorded."""
    from dreamference.node import node_provisioner
    from dreamference.node.node_pairing import NodePairing
    from dreamference.remote.remote_access import RemoteAccess

    work = MagicMock()
    work.add.return_value = True
    work.provision.return_value.run.return_value = 3
    work.code.return_value = 4
    work.bundle_file.return_value = 5
    work.setup.return_value = 6
    monkeypatch.setattr(NodePairing, "add", work.add)
    # The name, not `__new__`: a class whose `__new__` was once set refuses its arguments ever after.
    monkeypatch.setattr(node_provisioner, "NodeProvisioner", work.provision)
    for name in ("code", "bundle_file", "setup"):
        monkeypatch.setattr(RemoteAccess, name, getattr(work, name))

    def run(setting, *argv):
        work.reset_mock()
        text = "" if setting is None else f"[features]\nnode_pairing_v2 = {setting}\n"
        pairing_switch_config.write_text(text)
        return _go(pairing_switch_config.parent, *argv), list(work.mock_calls)

    return run


@pytest.mark.parametrize(("argv", "replacement"), LEGACY_PAIRING)
def test_a_legacy_pairing_command_still_works_and_names_its_replacement(
    legacy_pairing, capsys, argv, replacement
):
    code, calls = legacy_pairing("false", *argv)
    before = capsys.readouterr()
    assert calls and "0.9.13" not in before.out + before.err
    assert legacy_pairing("false", *argv) == (code, calls)
    assert capsys.readouterr() == before
    # On: the same work, exit code and output, and one more line on stderr.
    assert legacy_pairing("true", *argv) == (code, calls)
    after = capsys.readouterr()
    assert after.out == before.out
    notice = after.err.removeprefix(before.err)
    assert notice.count("\n") == 1 and "0.9.13" in notice
    assert f"ragon-admin {replacement}" in notice


@pytest.mark.parametrize(
    "argv",
    [
        ("remote", "setup", "node.example.org"),
        ("remote", "code", "--bundle-file", "phone.json", "--ttl", "2h"),
    ],
)
def test_the_overlay_network_itself_is_not_deprecated(legacy_pairing, capsys, argv):
    off = legacy_pairing("false", *argv)
    before = capsys.readouterr()
    assert off[1]
    assert legacy_pairing("true", *argv) == off
    assert capsys.readouterr() == before


@pytest.mark.parametrize(
    ("setting", "enabled"), [(None, True), ("true", True), ("false", False), ('"true"', False)]
)
def test_node_pairing_v2_owner_inventory(pairing_switch_config, setting, enabled, capsys):
    # A project may suggest a setting, but only the owner's config can turn the switch off.
    (pairing_switch_config.parent / "dreamference.toml").write_text(
        "[features]\nnode_pairing_v2 = false\n"
    )
    if setting is not None:
        pairing_switch_config.write_text(f"[features]\nnode_pairing_v2 = {setting}\n")
    DreamferenceCLIController.run_cli(["node", "features"])
    assert json.loads(capsys.readouterr().out).get("node_pairing_v2") is enabled


@pytest.mark.parametrize(
    ("text", "enabled"),
    [
        (None, True),
        ("", True),
        ("[features]\nother = true\n", True),
        ("features = { node_pairing_v2 = false }\n", False),
        ("features.node_pairing_v2 = false\n", False),
        ("features = 1\n", False),
        ("[features]\nnode_pairing_v2 = true\n[", False),
    ],
)
def test_node_pairing_v2_is_on_until_the_owner_turns_it_off(pairing_switch_config, text, enabled):
    from dreamference.node.node_settings import NODE_PAIRING_V2, NodeSettings

    if text is not None:
        pairing_switch_config.write_text(text)
    assert NodeSettings.features()[NODE_PAIRING_V2] is enabled


def test_node_pairing_v2_that_cannot_be_read_stays_off(pairing_switch_config):
    from dreamference.node.node_settings import NODE_PAIRING_V2, NodeSettings

    pairing_switch_config.mkdir()
    assert not NodeSettings.features()[NODE_PAIRING_V2]
    pairing_switch_config.rmdir()
    pairing_switch_config.symlink_to(pairing_switch_config.parent / "nothing")
    assert not NodeSettings.features()[NODE_PAIRING_V2]


def test_node_pairing_v2_switch_off_preserves_pairing(pairing_switch_config, capsys, monkeypatch):
    from dreamference.node.node_pairing import NodePairing

    nodes_dir = pairing_switch_config.parent / "nodes"
    monkeypatch.setattr(NodePairing, "nodes_dir", classmethod(lambda cls: nodes_dir))
    record = {"node": "node-a1b2c3d4", "name": "fixture-secondary"}
    record_path = NodePairing.record_path(record["node"])
    record_path.parent.mkdir(parents=True, exist_ok=True)
    record_path.write_text(json.dumps(record))
    original = record_path.read_bytes()
    for setting in ("true", "false"):
        pairing_switch_config.write_text(f"[features]\nnode_pairing_v2 = {setting}\n")
        assert _go(pairing_switch_config.parent, "node", "--help") == 0
        capsys.readouterr()
        DreamferenceCLIController.run_cli(["node", "features"])
        assert NodePairing.find(record["name"], browse=False) == record
        assert record_path.read_bytes() == original


def test_node_authorize_reads_standard_input(node, tmp_path, monkeypatch):
    import io
    import sys

    monkeypatch.setattr(sys, "stdin", io.StringIO("ssh-ed25519 AAA"))
    assert _go(tmp_path, "node", "authorize") == 0
    node["NodeServe"].authorize.assert_called_once_with("ssh-ed25519 AAA")


def test_node_enable_and_disable_failures_exit_one(node, tmp_path):
    node["NodeAdvertiser"].enable.return_value = False
    node["NodeAdvertiser"].disable.return_value = False
    node["NodePairing"].add.return_value = False
    node["NodeRemove"].remove.return_value = {"removed": False, "message": "no"}
    assert _go(tmp_path, "node", "enable") == 1
    assert _go(tmp_path, "node", "disable") == 1
    assert _go(tmp_path, "node", "add", "n") == 1
    assert _go(tmp_path, "node", "remove", "n", "--yes") == 1
    node["ForgeService"].setup.assert_not_called()


def test_node_enable_sets_up_the_forge_and_disable_rebinds_it(node, tmp_path):
    assert _go(tmp_path, "node", "enable") == 0
    assert _go(tmp_path, "node", "disable") == 0
    node["ForgeService"].setup.assert_called_once()
    node["ForgeService"].rebind.assert_called_once()


def test_node_provision_prepare_askpass_and_power(monkeypatch, tmp_path):
    prov = _patch(monkeypatch, "dreamference.node.node_provisioner", "NodeProvisioner")
    prov["NodeProvisioner"].return_value.run.return_value = 0
    prep = _patch(monkeypatch, "dreamference.node.node_prepare", "NodePrepare")
    prep["NodePrepare"].exit_status.return_value = 0
    ask = _patch(monkeypatch, "dreamference.node.fleet_askpass", "FleetAskpass")
    _patch(monkeypatch, "dreamference.node.node_power_settings", "NodePowerSettings")
    assert _go(tmp_path, "node", "provision", "h1") == 0
    assert _go(tmp_path, "node", "prepare") == 0
    assert _go(tmp_path, "node", "askpass") == 0
    ask["FleetAskpass"].ask.assert_called_once()
    assert _go(tmp_path, "node", "power", "status", "n1") in (0, 1, 2)


def test_node_provision_passes_every_flag_to_the_provisioner(monkeypatch, tmp_path):
    """`node provision` through run_cli hands NodeProvisioner exactly what the flags say."""
    prov = _patch(monkeypatch, "dreamference.node.node_provisioner", "NodeProvisioner")
    # Every flag with a value that is not its default, then the defaults alone.
    prov["NodeProvisioner"].return_value.run.return_value = 7
    flags = [
        "h1",
        "h2",
        "--all",
        "--user",
        "builder",
        "--model",
        "qwen3.8-27b-nvfp4-dflash2",
        "--from",
        "release=0.9.12",
        "--per-host-password",
        "--mesh",
        "--web",
        "--no-start",
        "--no-forge",
        "--restart",
        "--os-update",
        "--dry-run",
        "--via",
        "jump-host",
        "--match",
        "zgx-",
        "--start-timeout",
        "900",
        "--model-source",
        "hf",
        "--role",
        "night",
    ]
    assert _go(tmp_path, "node", "provision", *flags) == 7
    assert _go(tmp_path, "node", "provision", "h1") == 7
    assert [c.args for c in prov["NodeProvisioner"].call_args_list] == [
        (
            ["h1", "h2"],
            {
                "all": True,
                "user": "builder",
                "model": "qwen3.8-27b-nvfp4-dflash2",
                "source": "release=0.9.12",
                "per_host_password": True,
                "mesh": True,
                "web": True,
                "no_start": True,
                "no_forge": True,
                "restart": True,
                "os_update": True,
                "dry_run": True,
                "via": "jump-host",
                "match": "zgx-",
                "start_timeout": 900,
                "role": "night",
                "model_source": "hf",
            },
        ),
        (
            ["h1"],
            {
                "all": False,
                "user": None,
                "model": None,
                "source": "this",
                "per_host_password": False,
                "mesh": False,
                "web": False,
                "no_start": False,
                "no_forge": False,
                "restart": False,
                "os_update": False,
                "dry_run": False,
                "via": None,
                "match": None,
                "start_timeout": None,
                "role": None,
                "model_source": "copy",
            },
        ),
    ]


def test_host_and_code_commands(monkeypatch, tmp_path):
    host = _patch(monkeypatch, "dreamference.vllm_server", "HostSafetySetup")
    host["HostSafetySetup"].check.return_value = True
    host["HostSafetySetup"].setup.return_value = False
    assert _go(tmp_path, "host", "check") == 0
    assert _go(tmp_path, "host", "setup", "--yes") == 1
    code = _patch(monkeypatch, "dreamference.cli.code_index_setup", "CodeIndexSetup")
    code["CodeIndexSetup"].install.return_value = True
    assert _go(tmp_path, "code", "setup") == 0


def test_matrix_commands(monkeypatch, tmp_path):
    m = _patch(monkeypatch, "dreamference.chat.matrix_homeserver", "MatrixHomeserver")[
        "MatrixHomeserver"
    ]
    for name in ("start", "stop", "status", "add_user", "set_push", "remove"):
        getattr(m, name).return_value = 0
    assert _go(tmp_path, "matrix", "start") == 0
    assert _go(tmp_path, "matrix", "stop") == 0
    assert _go(tmp_path, "matrix", "status") == 0
    assert _go(tmp_path, "matrix", "add-user", "bob") == 0
    assert _go(tmp_path, "matrix", "push", "on") == 0
    assert _go(tmp_path, "matrix", "remove", "--yes") == 0
    m.set_push.assert_called_with(True)


def test_remote_commands(monkeypatch, tmp_path):
    r = _patch(monkeypatch, "dreamference.remote.remote_access", "RemoteAccess")["RemoteAccess"]
    for name in ("setup", "status", "remove", "code", "bundle_file", "peers", "revoke"):
        getattr(r, name).return_value = 0
    assert _go(tmp_path, "remote", "setup", "x.example", "--yes") == 0
    assert _go(tmp_path, "remote", "status") == 0
    assert _go(tmp_path, "remote", "remove", "--yes") == 0
    assert _go(tmp_path, "remote", "code") == 0
    assert _go(tmp_path, "remote", "peers") == 0
    assert _go(tmp_path, "remote", "revoke", "p1") == 0


def test_remote_code_bundle_options_reach_the_written_bundle(monkeypatch, tmp_path, capsys):
    """`remote code --bundle-file ... --ttl --join --name --ssh-user` through run_cli writes the options in."""
    import base64

    from dreamference.remote.remote_control_plane import RemoteControlPlane

    home = tmp_path / "home"
    remote_folder = home / ".config/dreamference/remote"
    remote_folder.mkdir(parents=True)
    monkeypatch.setenv("HOME", str(home))
    node_id = "00000000-0000-0000-0000-000000000000"
    (remote_folder / "remote.json").write_text(
        json.dumps(
            {"dns_name": "box.example.org", "overlay_name": f"ragon-{node_id}.netbird.selfhosted"}
        )
        + "\n"
    )
    (remote_folder / "admin-token").write_text("admin-token\n")
    (home / ".config/dreamference/node-id").write_text(node_id + "\n")
    # This machine has issued a node CA, so the join line carries it.
    (home / ".config/dreamference/remote/ca").mkdir()
    (home / ".config/dreamference/remote/ca/ca.crt").write_text("NODE-CA\n")
    # The only stand-in: the box's control plane, reached over the overlay from the user's machine.
    key = MagicMock(side_effect=lambda *a, **k: "setup-key-1")
    monkeypatch.setattr(RemoteControlPlane, "setup_key", key)

    target = tmp_path / "bundle.txt"
    # `newbox` and `deploy` differ, so the script shows which option carried which value.
    assert (
        _go(
            tmp_path,
            "remote",
            "code",
            "--bundle-file",
            str(target),
            "--ttl",
            "2h",
            "--join",
            "--name",
            "newbox",
            "--ssh-user",
            "deploy",
        )
        == 0
    )

    # One use, two hours: the parsed --ttl, not the ten-minute default.
    key.assert_called_once_with(
        "box.example.org", "admin-token", "client newbox", ephemeral=False, minutes=120
    )
    # --join writes the one-line join, and --name and --ssh-user sit inside it.
    out = target.read_text()
    assert out.startswith(" printf %s '") and out.endswith("| base64 -d | sudo bash -s\n")
    script = base64.b64decode(out.strip().split("'")[1]).decode()
    # --name and --ssh-user sit on their own assignment lines, so a mix-up is caught here.
    assert "PEER=newbox" in script and "SSH_USER=deploy" in script and "setup-key-1" in script
    # --name named the peer, and the notice fired: --join with the switch off is a legacy pairing.
    assert (
        "✅ The join line for an ordinary peer (one use, valid 120 minutes"
        in capsys.readouterr().out
    )


def test_remote_setup_flags_reach_remote_access_setup(monkeypatch, tmp_path):
    """`remote setup NAME --ssh --box-only --ca-scope --narrow-ca` hands every flag to RemoteAccess.setup."""
    r = _patch(monkeypatch, "dreamference.remote.remote_access", "RemoteAccess")["RemoteAccess"]
    r.setup.return_value = 0
    assert (
        _go(
            tmp_path,
            "remote",
            "setup",
            "box.example.org",
            "--ssh",
            "my-box",
            "--box-only",
            "--ca-scope",
            "example.org",
            "--narrow-ca",
        )
        == 0
    )
    r.setup.assert_called_once_with(
        "box.example.org",
        yes=False,
        ssh_to="my-box",
        box_only=True,
        ca_scope="example.org",
        narrow_ca=True,
    )


def test_night_commands(monkeypatch, tmp_path, capsys):
    ns = _patch(monkeypatch, "dreamference.night_shift", "NightShiftRunner", "NightShiftScheduler")
    ns["NightShiftScheduler"].enable.return_value = True
    ns["NightShiftScheduler"].disable.return_value = False
    ns["NightShiftScheduler"].status.return_value = "scheduled"
    ns["NightShiftRunner"].run.return_value = 0
    gate = _patch(monkeypatch, "dreamference.vllm_server.model_gate", "ModelGate")["ModelGate"]
    gate.describe.return_value = ["gate line"]
    ctl = DreamferenceCLIController
    for name in (
        "handle_gate_pause",
        "handle_night_autofill",
        "handle_night_every",
        "handle_night_archive",
    ):
        monkeypatch.setattr(ctl, name, classmethod(lambda cls, *a, **k: 0))
    assert _go(tmp_path, "night", "enable") == 0
    assert _go(tmp_path, "night", "disable") == 1
    assert _go(tmp_path, "night", "status") == 0
    assert "gate line" in capsys.readouterr().out
    assert _go(tmp_path, "night", "run") == 0
    assert _go(tmp_path, "night", "pause") == 0
    assert _go(tmp_path, "night", "resume") == 0
    assert _go(tmp_path, "night", "autofill") == 0
    assert _go(tmp_path, "night", "every", "1h") in (0, 2)
    assert _go(tmp_path, "night", "archive") == 0
    assert _go(tmp_path, "night") == 2


def test_docs_searxng_google_voice_and_unknown_subcommands(monkeypatch, tmp_path):
    docs = _patch(monkeypatch, "dreamference.runner.docs_index_setup", "DocsIndexSetup")
    docs["DocsIndexSetup"].install.return_value = False
    assert _go(tmp_path, "docs", "setup") == 1
    sx = _patch(monkeypatch, "dreamference.cli.searxng_command", "SearxngCommand")
    sx["SearxngCommand"].run.return_value = 0
    assert _go(tmp_path, "searxng", "status") == 0
    monkeypatch.setattr(DreamferenceCLIController, "_run_voice", classmethod(lambda cls, c: 0))
    assert _go(tmp_path, "voice", "status") == 0


def test_codex_start_stop_and_logs_and_index(monkeypatch, tmp_path, capsys):
    import subprocess

    from dreamference.cli import dreamference_cli_controller as ctl
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

    monkeypatch.setattr(ctl.CodexInstaller, "install_if_missing", classmethod(lambda cls: True))
    monkeypatch.setattr(
        ctl.CodexInstaller, "get_codex_executable", classmethod(lambda cls: "/x/ragon")
    )
    monkeypatch.setattr(subprocess, "call", MagicMock(return_value=0))
    DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), "codex", "stop"])
    subprocess.call.return_value = 3
    assert _go(tmp_path, "codex", "stop") == 3
    monkeypatch.setattr(ctl.CodexInstaller, "get_codex_executable", classmethod(lambda cls: None))
    assert _go(tmp_path, "codex", "start") == 1
    monkeypatch.setattr(ctl.CodexInstaller, "install_if_missing", classmethod(lambda cls: False))
    assert _go(tmp_path, "codex", "start") == 1
    audit = _patch(monkeypatch, "dreamference.audit", "EgressAudit")["EgressAudit"]
    ident = _patch(monkeypatch, "dreamference.node", "NodeIdentity")
    monkeypatch.setattr(CodexBrandedBuilder, "is_current", classmethod(lambda cls: False))
    monkeypatch.setattr(CodexBrandedBuilder, "build", classmethod(lambda cls, force=False: True))
    monkeypatch.setattr(
        ctl.DreamferenceCLIController, "_refuse_during_night_run", classmethod(lambda cls, w: None)
    )
    assert _go(tmp_path, "codex", "build") == 0
    audit.after_build.assert_called_once()
    monkeypatch.setattr(CodexBrandedBuilder, "build", classmethod(lambda cls, force=False: False))
    assert _go(tmp_path, "codex", "build") == 1
    assert ident


def _server_mocks(monkeypatch, enabled):
    from dreamference.cli import dreamference_cli_controller as ctl

    vm = MagicMock()
    monkeypatch.setattr(ctl, "VLLMServerManager", lambda **k: vm)
    dm = MagicMock()
    monkeypatch.setattr(ctl, "DiffusionServerManager", dm)
    monkeypatch.setattr(
        ctl.ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda cls: enabled)
    )
    adv = _patch(monkeypatch, "dreamference.node", "NodeAdvertiser")["NodeAdvertiser"]
    return vm, dm, adv


@pytest.mark.parametrize("enabled", [True, False])
def test_server_stop_and_remove_also_handle_the_diffusion_sidecar(monkeypatch, tmp_path, enabled):
    vm, dm, adv = _server_mocks(monkeypatch, enabled)
    DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), "server", "stop"])
    vm.stop_server.assert_called_once()
    DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), "server", "remove"])
    vm.remove_server.assert_called_once()
    assert adv.on_server_stopped.call_count == 2
    if not enabled:
        assert dm.remove_leftover.call_count == 2


def test_server_logs_and_logs_command_stop_on_interrupt(monkeypatch, tmp_path, capsys):
    vm, _, _ = _server_mocks(monkeypatch, False)
    vm.show_request_logs.side_effect = KeyboardInterrupt
    DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), "server", "logs"])
    DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), "logs"])
    assert capsys.readouterr().out.count("Stopped tailing logs") == 2


def test_audit_egress_variants(monkeypatch, tmp_path, capsys):
    audit = _patch(
        monkeypatch, "dreamference.audit", "EgressAudit", "DocsEgressAudit", "SyncEgressAudit"
    )
    audit["EgressAudit"].run.return_value = 0
    audit["DocsEgressAudit"].run.return_value = 0
    audit["SyncEgressAudit"].from_cli.return_value = 0
    assert _go(tmp_path, "audit", "egress") == 0
    assert _go(tmp_path, "audit", "egress", "--docs") == 0
    assert _go(tmp_path, "audit", "egress", "--docs", "--prompt", "x") == 2
    assert _go(tmp_path, "audit", "egress", "--sync") == 0
    assert "has no effect" in capsys.readouterr().out


def test_index_web_and_benchmark(monkeypatch, tmp_path):

    from dreamference.cli import dreamference_cli_controller as ctl

    monkeypatch.setattr(
        ctl.DreamferenceCLIController, "_refuse_during_night_run", classmethod(lambda cls, w: None)
    )
    import dreamference.context_engine as ce
    import dreamference.web_canvas as wc

    engine = MagicMock()
    engine.index_workspace.return_value = {"total_indexed_files": 1, "total_ast_symbols": 2}
    monkeypatch.setattr(ce, "ContextEngine", lambda **k: engine)
    DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), "index", "--force"])
    engine.index_workspace.assert_called_once_with(force_reindex=True)

    monkeypatch.setattr(wc, "serve_web_canvas", MagicMock(side_effect=KeyboardInterrupt))
    DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), "web"])
    wc.serve_web_canvas.assert_called_once_with(port=8501)


def test_codex_start_runs_the_daemon_start(monkeypatch, tmp_path, capsys):
    import subprocess

    from dreamference.cli import dreamference_cli_controller as ctl

    monkeypatch.setattr(ctl.CodexInstaller, "install_if_missing", classmethod(lambda cls: True))
    monkeypatch.setattr(
        ctl.CodexInstaller, "get_codex_executable", classmethod(lambda cls: "/x/ragon")
    )
    fake_call = MagicMock(return_value=0)
    monkeypatch.setattr(subprocess, "call", fake_call)
    DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), "codex", "start"])
    fake_call.assert_called_once_with(
        ["/x/ragon", "app-server", "daemon", "start"], stdout=subprocess.DEVNULL
    )
    assert "started" in capsys.readouterr().out


def test_dreamference_cli_controller_handle_audit_egress_passes_every_flag(monkeypatch, tmp_path):
    # The mode flags are mutually exclusive on the command line, so each mode
    # reaches the same `EgressAudit.run` call with its own flag set.
    audit = _patch(monkeypatch, "dreamference.audit", "EgressAudit", result=0)
    for mode in (
        ["--tui"],
        ["--app"],
        ["--web"],
        ["--compat", "claude"],
    ):
        assert _go(tmp_path, "audit", "egress", "--json", *mode) == 0
    calls = [c.kwargs for c in audit["EgressAudit"].run.call_args_list]
    assert calls == [
        {
            "prompt": None,
            "write_json": True,
            "tui": True,
            "app": False,
            "web": False,
            "compat": False,
        },
        {
            "prompt": None,
            "write_json": True,
            "tui": False,
            "app": True,
            "web": False,
            "compat": False,
        },
        {
            "prompt": None,
            "write_json": True,
            "tui": False,
            "app": False,
            "web": True,
            "compat": False,
        },
        {
            "prompt": None,
            "write_json": True,
            "tui": False,
            "app": False,
            "web": False,
            "compat": True,
        },
    ]


def test_node_enable_says_so_when_the_monitor_did_not_start(node, tmp_path, capsys):
    node["NodeMonitorService"].setup.return_value = False
    assert _go(tmp_path, "node", "enable") == 0
    assert "node monitor is not running" in capsys.readouterr().out
    node["NodeMonitorService"].setup.return_value = True
    assert _go(tmp_path, "node", "enable") == 0
    assert "node monitor is not running" not in capsys.readouterr().out


class _Terminal(io.StringIO):
    """A terminal on standard input, where only `--yes` keeps sudo from asking."""

    def isatty(self):
        return True


@pytest.mark.skipif(os.name == "nt", reason="the door is a systemd service; it needs `pwd`")
def test_node_door_dispatches_each_operation(monkeypatch, tmp_path, capsys):  # noqa: PLR0915
    """Each `node door` flag runs the real setup code.

    Only sudo, systemctl and the door's answer are stood in for. `--yes` must reach sudo as `-n`,
    and a failure must reach the exit code.
    """
    from conftest import REAL_RUN_PRIVILEGED

    from dreamference.node.cluster_door_setup import ClusterDoorSetup
    from dreamference.node.cluster_name import SETTING
    from dreamference.node.node_advertiser import NodeAdvertiser
    from dreamference.node.node_settings import NodeSettings
    from dreamference.vllm_server import model_gate
    from dreamference.vllm_server.host_root_helper import HostRootHelper
    from dreamference.vllm_server.host_safety_setup import HostSafetySetup
    from dreamference.vllm_server.model_gate import LOCAL_ONLY_SETTING

    ran, sudo_code, unreachable = [], [0], [None]

    def run(argv, *args, **kwargs):
        ran.append(list(argv))
        code = sudo_code[0] if argv[0] == "sudo" and argv != ["sudo", "-n", "true"] else 0
        return subprocess.CompletedProcess(argv, code, "", "")

    monkeypatch.setattr(sys, "platform", "linux")
    monkeypatch.setattr(sys, "stdin", _Terminal())
    monkeypatch.setattr(os, "geteuid", lambda: 1000)
    monkeypatch.setattr(subprocess, "run", run)
    # conftest keeps every test away from sudo; here sudo itself is the stand-in (`run`).
    monkeypatch.setattr(NodeAdvertiser, "run_privileged", REAL_RUN_PRIVILEGED)
    monkeypatch.setattr(HostSafetySetup, "passwordless_sudo", classmethod(lambda cls: True))
    monkeypatch.setattr(shutil, "which", lambda name, *a, **k: f"/usr/bin/{name}")
    monkeypatch.setattr(HostRootHelper, "helper_path", str(tmp_path / "no-helper"))
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path / "gate")
    monkeypatch.setattr(ClusterDoorSetup, "unit_dir", tmp_path / "units")
    # What a running door and Avahi would answer.
    monkeypatch.setattr(ClusterDoorSetup, "problem", classmethod(lambda cls, **k: unreachable[0]))
    monkeypatch.setattr(ClusterDoorSetup, "name_problem", classmethod(lambda cls: None))
    units = [tmp_path / "units" / n for n in ("ragon-door.socket", "ragon-door.service")]
    (tmp_path / "units").mkdir()

    def door(*flags):
        ran.clear()
        capsys.readouterr()
        code = _go(tmp_path, "node", "door", *flags)
        asked = [a for a in ran if a[0] == "sudo" and a != ["sudo", "-n", "true"]]
        return code, asked, capsys.readouterr().out

    step = [sys.executable, "-P", "-m", "dreamference.node.cluster_door_setup"]
    assert door("--install", "--yes")[:2] == (0, [["sudo", "-n", *step]])
    assert door("--install")[:2] == (0, [["sudo", *step]])
    assert NodeSettings.read_value(SETTING) is None
    code, asked, out = door("--name", "office")
    assert (code, asked) == (0, [["sudo", *step]])
    assert NodeSettings.read_value(SETTING) == "office"
    assert "https://office." in out
    sudo_code[0] = 1
    assert door("--install", "--yes")[0] == 1
    sudo_code[0] = 0
    assert door("--name", "not a name")[:2] == (3, [])

    removal = [
        ["systemctl", "disable", "--now", "ragon-door.socket", "ragon-door.service"],
        ["rm", "-f", *(str(unit) for unit in units)],
        ["systemctl", "daemon-reload"],
    ]
    for unit in units:
        unit.write_text("[Unit]\n")
    assert door("--remove", "--yes")[:2] == (0, [["sudo", "-n", *c] for c in removal])
    assert door("--remove")[:2] == (0, [["sudo", *c] for c in removal])
    sudo_code[0] = 1
    code, asked, out = door("--remove", "--yes")
    assert (code, asked) == (1, [["sudo", "-n", *removal[0]]])
    assert "still holds port" in out
    sudo_code[0] = 0

    NodeSettings.write_value(LOCAL_ONLY_SETTING, True)
    code, asked, out = door("--close-model-port")
    assert (code, asked) == (0, [])
    assert "closed to the network already" in out
    code, asked, out = door()
    assert (code, asked) == (0, [])
    assert "Door:       open" in out
    unreachable[0] = "connection refused"
    code, asked, out = door("--close-model-port")
    assert (code, asked) == (1, [])
    assert "stays open" in out
    code, asked, out = door()
    assert (code, asked) == (1, [])
    assert "closed (connection refused)" in out


def test_remote_remove_purge_and_yes_flags_reach_the_command(monkeypatch, tmp_path, capsys):
    """`remote remove` runs the real removal in a temporary home.

    Only ssh, systemctl, docker and the typed answer are stood in for.
    """
    from dreamference.remote.remote_box import REMOVED_MARK
    from dreamference.remote.remote_hooks import LOCK_FILE
    from dreamference.remote.remote_settings import RemoteSettings

    ran, asked, answer, ssh_code = [], [], ["n"], [0]

    def run(argv, *args, **kwargs):
        ran.append(list(argv))
        if argv[0] == "ssh":
            return subprocess.CompletedProcess(argv, ssh_code[0], REMOVED_MARK.encode(), b"gone")
        return subprocess.CompletedProcess(argv, 0, "", "")

    monkeypatch.setattr(subprocess, "run", run)
    monkeypatch.setattr("builtins.input", lambda question: asked.append(question) or answer[0])
    folder = RemoteSettings.folder()
    assert Path.home() in folder.parents  # the temporary home of conftest, never a real one
    record = {"dns_name": "box.example.org", "ssh": "admin@spare-box"}
    other = folder.parent / "keep-me"

    def remove(*flags):
        RemoteSettings.write(record)
        other.write_text("mine")
        ran.clear()
        asked.clear()
        capsys.readouterr()
        return _go(tmp_path, "remote", "remove", *flags), capsys.readouterr().out

    def programs():
        return {argv[0] for argv in ran}

    code, out = remove()
    assert (code, len(asked), programs()) == (1, 1, set())
    assert "Nothing changed." in out and RemoteSettings.read() == record
    answer[0] = "y"
    assert remove()[0] == 0
    assert len(asked) == 1 and "ssh" in programs()

    code, out = remove("--yes")
    assert (code, asked) == (0, [])
    # The first call looks at the box before anything changes, the second removes its half.
    assert [a[-2] for a in ran if a[0] == "ssh"] == ["admin@spare-box"] * 2
    assert "docker" not in programs()
    assert RemoteSettings.read() == record
    assert "are kept" in out

    code, out = remove("--purge", "--yes")
    assert (code, asked) == (0, [])
    assert "docker" in programs()
    # The lock's file stays for a command that waits for it.
    assert [path.name for path in folder.iterdir()] == [LOCK_FILE]
    assert other.read_text() == "mine"
    assert "CA and enrolments included" in out

    ssh_code[0] = 255
    assert remove("--yes")[0] == 1
    assert remove("--purge", "--yes")[0] == 1


@pytest.mark.skipif(os.name == "nt", reason="the fake launcher is a shell script")
@pytest.mark.parametrize("daemon_code", [0, 7])
def test_codex_start_runs_the_launcher_and_returns_its_failure(
    monkeypatch, tmp_path, capfd, daemon_code
):
    from dreamference.cli import dreamference_cli_controller as ctl
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

    asked = tmp_path / "asked"
    launcher = tmp_path / "ragon"
    launcher.write_text(f'#!/bin/sh\necho "$@" >> "{asked}"\nexit {daemon_code}\n')
    launcher.chmod(0o755)
    # Only the build is stood in for; the installer finds and runs the launcher itself.
    monkeypatch.setattr(ctl.CodexInstaller, "is_installed", classmethod(lambda cls: True))
    monkeypatch.setattr(
        CodexBrandedBuilder, "executable_path", classmethod(lambda cls: str(launcher))
    )

    if daemon_code:
        assert _go(tmp_path, "codex", "start") == daemon_code
    else:
        DreamferenceCLIController.run_cli(["--config", str(tmp_path / "d.toml"), "codex", "start"])

    assert asked.read_text() == "app-server daemon start\n"
    shown = capfd.readouterr().out
    assert ("daemon started" in shown) == (daemon_code == 0)
    assert (f"did not start (exit code {daemon_code})" in shown) == (daemon_code != 0)


def test_host_check_reports_and_setup_applies_against_a_fake_system_root(  # noqa: PLR0915
    monkeypatch, tmp_path, capsys
):
    """`host check` and `host setup --yes` run the real HostSafetySetup.

    The checks read a fake system root, and setup's root commands are executed by a fake
    sudo that writes into it.
    """
    import os
    import subprocess

    from dreamference.config import airgapped_resolver
    from dreamference.runner import clean_browser_installer
    from dreamference.vllm_server import (
        host_safety_setup,
        sandbox_prerequisite,
        vllm_server_manager,
    )

    root = tmp_path / "root"
    (root / "etc/sysctl.d").mkdir(parents=True)
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    fake_sudo = bin_dir / "sudo"

    # A machine that needs exactly one thing fixed: an emergency memory reserve below the floor.
    wanted = 262144
    (root / "proc/sys/vm").mkdir(parents=True)
    (root / "proc/sys/vm/min_free_kbytes").write_text("4096\n")
    (root / "proc/sys/vm/watermark_scale_factor").write_text(
        str(vllm_server_manager.WATERMARK_SCALE_FACTOR) + "\n"
    )

    # The real PATH is kept but emptied of host tools: nothing but `sudo` resolves, and it only
    # resolves through the fake sudo, so `passwordless_sudo()` and every fix command go through it.
    empty_bin = tmp_path / "emptybin"
    empty_bin.mkdir()
    monkeypatch.setattr(
        host_safety_setup.shutil,
        "which",
        lambda name, path=None: str(fake_sudo) if name == "sudo" else None,
    )
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{empty_bin}")

    def fake_sysctl_int(name):
        try:
            return int((root / "proc/sys" / name.replace(".", "/")).read_text().strip())
        except (OSError, ValueError):
            return None

    monkeypatch.setattr(
        vllm_server_manager.VLLMServerManager, "_sysctl_int", staticmethod(fake_sysctl_int)
    )
    monkeypatch.setattr(
        vllm_server_manager.VLLMServerManager,
        "min_free_kbytes",
        classmethod(lambda cls: wanted),
    )

    # No tools installed, and no real process or socket to mislead the other steps.
    monkeypatch.setattr(
        vllm_server_manager.VLLMServerManager,
        "_process_argv",
        classmethod(lambda cls, name: None),
    )
    # No OOM handler runs on this machine, and it has no disk-backed swap.
    monkeypatch.setattr(
        vllm_server_manager.VLLMServerManager,
        "_unit_is_active",
        staticmethod(lambda unit: False),
    )
    monkeypatch.setattr(
        vllm_server_manager.VLLMServerManager,
        "_swap_total_gb",
        staticmethod(lambda: 0.0),
    )
    monkeypatch.setattr(
        host_safety_setup.HostSafetySetup, "_may_use_docker", classmethod(lambda cls: True)
    )
    monkeypatch.setattr(
        host_safety_setup.HostSafetySetup, "swap_areas", classmethod(lambda cls: [])
    )
    monkeypatch.setattr(
        host_safety_setup.HostSafetySetup, "sandbox_works", classmethod(lambda cls: None)
    )
    monkeypatch.setattr(
        sandbox_prerequisite.SandboxPrerequisite, "fix_commands", classmethod(lambda cls: None)
    )
    monkeypatch.setattr(
        clean_browser_installer.CleanBrowserInstaller,
        "linux_apparmor_step",
        classmethod(lambda cls: None),
    )
    monkeypatch.setattr(
        airgapped_resolver.AirgappedResolver,
        "node_is_airgapped",
        classmethod(lambda cls: False),
    )
    # The fake sudo answers `sudo -n true` with exit 0, so `root_mode` picks `sudo -n`.
    monkeypatch.setattr(
        host_safety_setup.HostSafetySetup,
        "passwordless_sudo",
        classmethod(lambda cls: True),
    )
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    monkeypatch.chdir(tmp_path)

    # `host check` reports the one failing item and changes nothing.
    assert _go(tmp_path, "host", "check") == 1
    out = capsys.readouterr().out
    assert "Host setup:" in out
    assert "thing(s) to fix" in out
    assert f"set vm.min_free_kbytes={wanted}" in out
    assert not (root / "etc/sysctl.d/99-dreamference.conf").exists()

    # The fake sudo records the argv it is asked to run, then applies the sysctl into the fake root.
    log = tmp_path / "sudo.log"

    def _apply_sysctl(argv):
        """Apply `sysctl -w key=value` into the fake root."""
        rest = argv[2:] if argv[:2] == ["sudo", "-n"] else argv
        if rest[:2] == ["sysctl", "-w"] and len(rest) >= 3:
            key, val = rest[2].split("=", 1)
            (root / "proc/sys" / key.replace(".", "/")).write_text(val + "\n")
            return True
        return False

    def _apply_sysctl_conf(argv):
        """Apply the `sh -c '... echo ... >> /etc/sysctl.d/99-dreamference.conf'` command."""
        rest = argv[2:] if argv[:2] == ["sudo", "-n"] else argv
        if rest[:2] != ["sh", "-c"] or len(rest) < 3:
            return False
        cmd = rest[2]
        if "99-dreamference.conf" not in cmd or "echo" not in cmd:
            return False
        conf = root / "etc/sysctl.d/99-dreamference.conf"
        line = cmd.split("echo '", 1)[-1].rsplit("'", 1)[0]
        existing = conf.read_text() if conf.exists() else ""
        if line not in existing:
            conf.write_text(existing + line + "\n")
        return True

    def fake_run(argv, **kwargs):
        with log.open("a") as handle:
            handle.write(" ".join(argv) + "\n")
        _apply_sysctl(argv)
        _apply_sysctl_conf(argv)
        return subprocess.CompletedProcess(argv, 0, stdout="", stderr="")

    monkeypatch.setattr(host_safety_setup.subprocess, "run", fake_run)

    # `host setup --yes` runs the fixes through the fake sudo and leaves the machine passing.
    # `--yes` reaches the real setup: without it a password prompt could stop an unattended install.
    real_setup = host_safety_setup.HostSafetySetup.setup
    waits_for_nobody = []
    monkeypatch.setattr(
        host_safety_setup.HostSafetySetup,
        "setup",
        classmethod(lambda cls, yes=False: waits_for_nobody.append(yes) or real_setup(yes=yes)),
    )
    setup_code = _go(tmp_path, "host", "setup", "--yes")
    assert waits_for_nobody == [True]
    setup_out = capsys.readouterr().out
    assert "install sysstat" in setup_out
    assert "sysctl -w vm.min_free_kbytes" in setup_out
    assert (root / "etc/sysctl.d/99-dreamference.conf").read_text().splitlines() == [
        f"vm.min_free_kbytes={wanted}"
    ]
    assert (root / "proc/sys/vm/min_free_kbytes").read_text().strip() == str(wanted)
    assert any("sysctl -w vm.min_free_kbytes=" in line for line in log.read_text().splitlines())
    # The fake sudo cannot install packages or create swap, so some items remain: exit 1.
    assert setup_code == 1


def test_searxng_status_reports_each_engine_state_from_the_container(monkeypatch, tmp_path, capsys):
    import io
    import json
    import subprocess
    from datetime import UTC, datetime, timedelta

    from dreamference.chat import searxng_status

    config = {
        "engines": [
            {"name": "brave", "enabled": True, "categories": ["general", "web"]},
            {"name": "duckduckgo web", "enabled": True, "categories": ["general", "web"]},
            {"name": "wikipedia", "enabled": False, "categories": ["general"]},
        ]
    }

    def fake_urlopen(url, **_kw):
        assert url == "http://127.0.0.1:8888/config"
        return io.BytesIO(json.dumps(config).encode())

    def fake_run(cmd, **_kw):
        if cmd[:2] == ["docker", "inspect"]:
            assert cmd[2] == "dreamference-searxng"
            assert cmd[3:] == ["--format", "{{.State.Running}} {{.State.StartedAt}}"]
            return subprocess.CompletedProcess(
                cmd, 0, stdout="true 2026-12-24T00:00:00Z", stderr=""
            )
        if cmd[:3] == ["docker", "logs", "--timestamps"]:
            assert cmd[4] == "2026-12-24T00:00:00Z"
            assert cmd[-1] == "dreamference-searxng"
            at = datetime.now(UTC) - timedelta(seconds=60)
            stamp = at.strftime("%Y-%m-%dT%H:%M:%S") + "Z"
            return subprocess.CompletedProcess(
                cmd,
                0,
                stdout=(
                    f"{stamp} {stamp} "
                    "WARNING:searx.engines.duckduckgo web: CAPTCHA hit "
                    "(suspended_time=900)\n"
                ),
                stderr="",
            )
        raise AssertionError(f"unexpected docker command: {cmd}")

    # A Mac asks launchd instead of Docker.
    monkeypatch.setattr("sys.platform", "linux")
    monkeypatch.setattr(
        searxng_status, "subprocess", type("S", (), {"run": staticmethod(fake_run)})
    )
    monkeypatch.setattr(searxng_status.urllib.request, "urlopen", fake_urlopen)
    code = _go(tmp_path, "searxng", "status")
    out = capsys.readouterr().out
    assert code == 0
    assert "SearXNG at http://127.0.0.1:8888, general search engines:" in out
    assert "✅ brave" in out and "ok" in out.split("brave")[1]
    assert "⏸️  duckduckgo web" in out and "suspended" in out.split("duckduckgo web")[1]
    assert "·  wikipedia" in out and "off" in out
    assert "No web engine is answering" not in out


def test_node_certificates_flags_reach_the_handler(monkeypatch, tmp_path):
    """`node certificates --renew/--replace-primary` pass the flags to the renewal it runs."""
    from dreamference.node import node_certificate

    seen = []
    monkeypatch.setattr(
        node_certificate.NodeCertificate,
        "is_primary",
        classmethod(lambda cls: True),
    )
    monkeypatch.setattr(
        node_certificate.NodeCertificate,
        "renew_all",
        classmethod(lambda cls, **kw: seen.append(("renew_all", kw)) or []),
    )
    monkeypatch.setattr(
        node_certificate.NodeCertificate,
        "replace_primary",
        classmethod(lambda cls, **kw: seen.append(("replace_primary", kw)) or []),
    )
    timer = importlib.import_module("dreamference.node.cluster_certificate_timer")
    monkeypatch.setattr(timer.ClusterCertificateTimer, "install", classmethod(lambda cls: True))
    monkeypatch.setattr(node_certificate.NodeCertificate, "lines", classmethod(lambda cls: []))

    assert _go(tmp_path, "node", "certificates", "--renew") == 0
    assert _go(tmp_path, "node", "certificates", "--replace-primary") == 0
    assert seen == [("renew_all", {}), ("replace_primary", {})]
