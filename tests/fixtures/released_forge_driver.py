"""Run one command of a released Ragon on a stand-in machine, with that release's own handlers.

`python released_forge_driver.py TREE WORLD MACHINE admin|serve ARGUMENT...`: TREE holds the release's
`dreamference` package, WORLD is the JSON file of what runs and is announced. Only docker, systemd,
the forge's API and the network browse are stand-ins; HOME is the machine's.
"""

import json
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

tree, world_path, here, kind, *arguments = sys.argv[1:]
sys.path.insert(0, tree)
world = json.loads(Path(world_path).read_text())

import dreamference  # noqa: E402

if not Path(dreamference.__file__).is_relative_to(tree):
    sys.exit(f"not the release's package: {dreamference.__file__}")

from dreamference.forge.forge_accounts import ForgeAccounts  # noqa: E402
from dreamference.forge.forge_bind import ForgeBind  # noqa: E402
from dreamference.forge.forge_container import ForgeContainer  # noqa: E402
from dreamference.forge.forge_repositories import ForgeRepositories  # noqa: E402
from dreamference.forge.forge_service import ForgeService  # noqa: E402
from dreamference.node import NodeAdvertiser  # noqa: E402
from dreamference.node.node_browser import NodeBrowser  # noqa: E402
from dreamference.node.node_monitor_service import NodeMonitorService  # noqa: E402
from dreamference.vllm_server.host_safety_setup import HostSafetySetup  # noqa: E402


def systemctl(*words):
    verb = words[0]
    if verb == "stop" and here in world["running"]:
        world["running"].remove(here)
    if verb in ("start", "restart") and "ragon-forge.service" in words:
        if here not in world["installed"]:
            return SimpleNamespace(returncode=5, stderr="not loaded")
        if world["failing_starts"]:
            world["failing_starts"] -= 1
            return SimpleNamespace(returncode=1, stderr="failed")
        world["running"] = sorted({*world["running"], here})
    return SimpleNamespace(returncode=0, stderr="")


def api(method, path, *_, **__):
    if method == "GET":
        return (200, {}) if path.removeprefix("/repos/") in world["mirrored"] else (404, {})
    if world["failing_migrations"]:
        world["failing_migrations"] -= 1
        return 500, {"message": "no route to the record"}
    world["mirrored"].append("owner/app")
    return 201, {}


def stub(owner, name, value):
    setattr(owner, name, classmethod(lambda cls, *a, **k: value(*a, **k)))


def runs(*_, **__):
    return here in world["running"]


stub(ForgeService, "systemctl", systemctl)
stub(ForgeService, "install_units", lambda: world["installed"].append(here))
stub(ForgeService, "host_name", lambda: here)
stub(ForgeService, "advertise", lambda role: world["advertised"].update({here: role}))
stub(ForgeService, "ensure_phone", lambda: None)
stub(ForgeService, "ensure_oauth", lambda: False)
stub(ForgeContainer, "ensure_image", lambda: True)
stub(ForgeContainer, "ensure_network", lambda: True)
stub(ForgeContainer, "running", runs)
stub(ForgeContainer, "wait_until_answering", runs)
stub(ForgeContainer, "api", api)
stub(ForgeBind, "advertised_addresses", list)
stub(ForgeRepositories, "install_hooks", lambda **_: 0)
stub(ForgeRepositories, "all", lambda *_: [])
stub(ForgeAccounts, "ensure", lambda: (True, None))
stub(ForgeAccounts, "owner_is_admin", lambda: False)
stub(ForgeAccounts, "mirror_token", lambda: "read-token")
stub(ForgeAccounts, "admin_token", lambda: "t" if here in world["installed"] else None)
stub(NodeBrowser, "browse_service", lambda _kind: world["announced"])
stub(NodeAdvertiser, "enable", lambda **_: True)
stub(NodeMonitorService, "setup", lambda: True)
stub(HostSafetySetup, "sandbox_works", lambda: True)


def refuse(*words, **_):
    raise AssertionError(f"a real command: {words}")


subprocess.Popen = refuse
try:
    if kind == "serve":
        from dreamference.forge.forge_serve import ForgeServe

        code = ForgeServe.serve(arguments[0], arguments[1:])
    else:
        from dreamference.cli import main

        sys.argv = ["ragon-admin", *arguments]
        code = main()
finally:
    Path(world_path).write_text(json.dumps(world))
sys.exit(code)
