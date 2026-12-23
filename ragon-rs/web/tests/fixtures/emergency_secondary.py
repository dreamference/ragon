"""Disposable Linux secondary for the emergency browser test."""

import argparse
import os
import shlex
import socket
import subprocess
import sys
from pathlib import Path

# The checkout beside this fixture, wherever the test binary was built.
sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from dreamference.cli.emergency_cmds import EmergencyCommand
from dreamference.node import emergency
from dreamference.vllm_server.host_root_helper import HostRootHelper

HOME = Path.home()
ROOT = HOME / "root"
HELPER = ROOT / "helper.sh"
ADMIN = HOME / ".local/bin/ragon-admin"
PORT = HOME / "model-port"
PRIMARY = "11111111-1111-4111-8111-111111111111"
MEMBER = "22222222-2222-4222-8222-222222222222"


def run_helper(argv: list[str], **kwargs) -> subprocess.CompletedProcess[str]:
    """Run only the two emergency helper verbs, directly and without privilege."""
    if argv[:3] != ["sudo", "-n", str(HELPER)] or argv[3:] not in (
        ["probe"],
        ["emergency-check"],
    ):
        raise ValueError("unexpected emergency helper command")
    return subprocess.run(["/bin/sh", *argv[2:]], **kwargs)


def secondary() -> emergency.Emergency:
    """Wire production status, authentication and detached restart to scratch resources."""
    return emergency.Emergency(
        helper_path=str(HELPER),
        code_file=str(ROOT) + emergency.EMERGENCY_FILE,
        fails_file=str(ROOT) + emergency.EMERGENCY_FAILS,
        run=run_helper,
        advertisement=lambda: {"primary": PRIMARY},
        locate=lambda _: None,
        own_id=lambda: MEMBER,
        model_port=lambda: int(PORT.read_text()),
    )


def init(port: str) -> None:
    """Prepare the helper and fixture launcher, then mint the browser's one-time code."""
    if os.geteuid() == 0:
        sys.exit("run the disposable secondary as an unprivileged user")
    ROOT.mkdir()
    PORT.write_text(port)
    rendered = HostRootHelper.render()
    # Relocate the helper's system paths as in tests/test_admin_root.py.
    for prefix in ("/etc/", "/var/lib/", "/run/", "/usr/local/lib/"):
        rendered = rendered.replace(prefix, f"{ROOT}{prefix}")
    # The helper refuses a non-root caller and gives its state folder to root: answer its
    # `id -u` as tests/test_admin_root.py does, and drop the ownership from `install`.
    fakes = ROOT / "bin"
    fakes.mkdir()
    (fakes / "id").write_text('#!/bin/sh\n[ "$*" = -u ] && exec echo 0\nexec /usr/bin/id "$@"\n')
    (fakes / "id").chmod(0o700)
    (fakes / "install").write_text('#!/bin/sh\nexec /usr/bin/install -d -m 0700 "$7"\n')
    (fakes / "install").chmod(0o700)
    path = "PATH=/usr/sbin:/usr/bin:/sbin:/bin"
    if path not in rendered:
        sys.exit("the root helper no longer sets the expected PATH")
    HELPER.write_text(rendered.replace(path, f"PATH={fakes}:/usr/bin:/bin"))

    ADMIN.parent.mkdir(parents=True)
    command = shlex.join([sys.executable, str(Path(__file__).resolve())])
    ADMIN.write_text(f'#!/bin/sh\nexec {command} "$@"\n')
    ADMIN.chmod(0o700)
    print(secondary().mint(euid=0))


def main(argv: list[str]) -> int:
    """Run the emergency CLI or the synthetic model service's transport."""
    if argv[0] == "init":
        init(argv[1])
        return 0
    if argv in (
        ["server", "stop", "--port", PORT.read_text()],
        ["server", "start", "--port", PORT.read_text()],
    ):
        with socket.socket(socket.AF_UNIX) as control:
            control.settimeout(8)
            control.connect(str(HOME / "model.sock"))
            control.sendall(argv[1].encode("ascii"))
            control.shutdown(socket.SHUT_WR)
            return 0 if control.recv(16) == b"ok" else 1

    parser = argparse.ArgumentParser()
    node = parser.add_subparsers(dest="command", required=True).add_parser("node")
    EmergencyCommand.add_parser(node.add_subparsers(dest="node_command", required=True))
    args = parser.parse_args(argv)
    if args.node_command != "emergency" or args.emergency_verb not in ("status", "restart"):
        parser.error("this fixture only serves emergency status and restart")
    return EmergencyCommand.run(args, secondary())


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
