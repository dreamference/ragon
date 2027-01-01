"""The Admin Host page in a real browser: a health check, a fix, its job and the changed result.

Tracker #759. The built `ragon` serves the page, and the installed `ragon-admin` checks and fixes
through the root helper it renders itself. Only the system's own commands are stand-ins, in one
folder: `sudo`, `id`, `apt-get`, `sed`, `systemctl` and `sar`, the program whose absence is the fault.
`sudo` runs the helper as this user and for no verb but `probe` and `sysstat`, so whatever else is
wrong with the machine that runs the test stays as it is. Gated like
tests/test_accounts_page_browser.py; Linux only, as the root helper is.
"""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

import pytest

from tests.test_accounts_page_browser import (  # noqa: F401 - the gate and the shared helpers
    NODE,
    PASSWORD,
    PLAYWRIGHT_DIR,
    RAGON,
    pytestmark,
    stack,
)

DRIVER = Path(__file__).with_name("admin_host_driver.js")
# One fix, on a machine where nothing else is wrong and on one where steps are left for a person: the
# page words the two differently.
RESULT = r"Applied 1 (host )?fix\(es\)[.;]"

# `ragon-admin` with the machine's fixed places in the test's folder: the root helper's file and its
# owner, and where `sar` is looked for (the machine that runs the test may have a real one).
ADMIN = """#!{python}
import os, shutil, sys
from pathlib import Path
from dreamference.vllm_server import host_root_helper
bin_dir, helper = {bin_dir!r}, {helper!r}
which = shutil.which
shutil.which = lambda name, *rest, **named: (
    which(name, path=bin_dir) if name == "sar" else which(name, *rest, **named)
)
host_root_helper.TEMPLATE = host_root_helper.TEMPLATE.replace("\\nPATH=", "\\nPATH=" + bin_dir + ":", 1)
host_root_helper.HostRootHelper.helper_path = helper
host_root_helper.HostRootHelper.trust_root = os.path.dirname(helper)
host_root_helper.HostRootHelper.root_uid = os.getuid()
if sys.argv[1:] == ["place-the-root-helper"]:
    Path(helper).write_text(host_root_helper.HostRootHelper.render())
    Path(helper).chmod(0o755)
    sys.exit()
from dreamference.cli import main
main()
"""

COMMANDS = {
    "sudo": 'echo "sudo $*" >> "{calls}"\n'
    '[ "$1" = -n ] && [ "$2" = "{helper}" ] || exit 1\n'
    'case "$3" in probe | sysstat) shift; STAND_IN_ROOT=1 exec "$@" ;; esac\n'
    "exit 1\n",
    # The helper refuses to run unless it is root: what the stand-in `sudo` runs is told so.
    "id": '[ "$*" = -u ] && [ -n "${{STAND_IN_ROOT:-}}" ] && echo 0 && exit\n'
    'exec /usr/bin/id "$@"\n',
    "apt-get": 'echo "apt-get $*" >> "{calls}"\n'
    '[ "$*" = "install -y sysstat" ] || exit 100\n'
    'printf "#!/bin/sh\\n" > "{bin_dir}/sar"\n'
    'chmod 755 "{bin_dir}/sar"\n'
    'echo "Setting up sysstat"\n',
    "sed": 'case "$*" in\n'
    '*/etc/default/sysstat) echo "sed $*" >> "{calls}" ;;\n'
    '*) exec /usr/bin/sed "$@" ;;\n'
    "esac\n",
    # An Admin job is a `systemd --user` unit; the real user manager may not be touched by a test.
    "systemctl": 'case "$1 $2" in\n'
    '"--user start") id=${{4#*@}}; exec "{admin}" admin-exec --job "${{id%.service}}" ;;\n'
    '"--user is-active" | "--user show") echo inactive ;;\n'
    '"enable --now") echo "systemctl $*" >> "{calls}" ;;\n'
    "esac\n",
}


@pytest.fixture
def machine(tmp_path, monkeypatch):
    """The stand-in commands and the root helper, in place before the web server starts."""
    if sys.platform != "linux":
        pytest.skip("the root helper is Linux only")
    assert os.getuid() != 0, "run this as a user: as root the helper could change this machine"
    root = tmp_path / "machine"
    bin_dir = root / "bin"
    helper = root / "sbin" / "ragon-node-root"
    admin = root / "ragon-admin"
    calls = root / "calls"
    for folder in (root, bin_dir, helper.parent):
        folder.mkdir()
        folder.chmod(0o755)
    calls.touch()
    places = {"bin_dir": bin_dir, "helper": helper, "admin": admin, "calls": calls}
    for name, body in COMMANDS.items():
        (bin_dir / name).write_text("#!/bin/sh\n" + body.format(**places))
        (bin_dir / name).chmod(0o755)
    admin.write_text(ADMIN.format(python=sys.executable, bin_dir=str(bin_dir), helper=str(helper)))
    admin.chmod(0o755)
    subprocess.run([str(admin), "place-the-root-helper"], check=True, timeout=60)
    monkeypatch.setenv("RAGON_ADMIN_BIN", str(admin))
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")
    return places


def test_host_page_fixes_a_failed_check_and_shows_the_job_and_the_new_result(
    machine,
    stack,  # noqa: F811
) -> None:
    home = stack["store"].path.parent / "home"
    # Asked for the air-gap level, the node runs the installed `ragon`; none reads as on, and an
    # air-gapped node downloads no package.
    installed = home / ".local" / "share" / "dreamference" / "ragon" / "bin" / "ragon"
    installed.parent.mkdir(parents=True)
    installed.symlink_to(RAGON)
    config = home / ".config" / "dreamference"
    config.mkdir(parents=True)
    (config / "node-id").write_text("00000000-0000-4000-8000-000000000001\n")
    (config / "node-advertise.json").write_text(json.dumps({"name": "box", "auth": "primary"}))
    env = dict(
        os.environ,
        BASE=stack["base"],
        USER="alice",
        PASSWORD=PASSWORD,
        CHECK="sysstat",
        RESULT=RESULT,
        NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
    )
    done = subprocess.run([NODE, str(DRIVER)], env=env, capture_output=True, text=True, timeout=300)
    assert done.returncode == 0, done.stdout[-500:] + done.stderr[-3000:]
    seen = json.loads(done.stdout.strip().splitlines()[-1])

    assert seen["before"]["state"] == "fail", seen
    assert "Needs attention" in seen["before"]["text"], seen
    assert seen["helper"] == "Installed and verified", seen
    assert "verified root helper" in seen["confirm"], seen
    assert seen["jobs"] == 1, seen
    assert "Fix automated checks on box" in seen["drawer"], seen
    assert "Completed" in seen["drawer"], seen
    assert re.search(RESULT, seen["drawer"]), seen
    assert "Setting up sysstat" in seen["drawer"], seen
    assert seen["after"]["state"] == "ok", seen
    assert "sar is installed" in seen["after"]["text"], seen

    calls = machine["calls"].read_text().splitlines()
    helper = machine["helper"]
    assert f"sudo -n {helper} sysstat" in calls
    fix = [line for line in calls if not line.startswith("sudo ")]
    assert fix == [
        "apt-get install -y sysstat",
        'sed -i s/^ENABLED=.*/ENABLED="true"/ /etc/default/sysstat',
        "systemctl enable --now sysstat",
    ]
