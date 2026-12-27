"""Scratch node for the emergency browser test. The CLI and backup store are real."""

import contextlib
import getpass
import http.client
import json
import os
import runpy
import select
import shlex
import shutil
import socket
import subprocess
import sys
import time
from collections.abc import Iterator
from http import HTTPStatus
from pathlib import Path
from typing import Any, BinaryIO
from unittest.mock import patch

# Isolated Python is used so the runner cannot import another checkout's CLI.
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from dreamference.accounts.accounts_migrate import AccountsMigrate
from dreamference.accounts.accounts_service import LISTEN_HOST, AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.admin.backups import OWN_NAME, AdminBackups
from dreamference.cli import emergency_cmds
from dreamference.node.emergency import Emergency
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_primary_only import NodePrimaryOnly
from dreamference.node.node_serve import NodeServe
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server import host_root_helper
from dreamference.vllm_server.host_root_helper import HostRootHelper

PASSPHRASE = "synthetic emergency café backup"
PASSWORD = "synthetic account password"
MODEL_PORT = 43123


def _executable(path: Path, text: str) -> None:
    path.write_text(text, encoding="utf-8")
    path.chmod(0o700)


def _pair(home: Path, primary_home: Path, primary: str, member: str) -> None:
    root = home / "root"
    primary_config = primary_home / ".config" / "dreamference"
    # Keep both ends of a confirmed pairing. Only scratch keys are installed.
    management = primary_home / ".ssh" / NodePairing.key_path().name
    management.parent.mkdir()
    for path in (root / "host", root / "stranger", management):
        subprocess.run(
            ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(path)],
            check=True,
        )
    with socket.socket() as reserve:
        reserve.bind((LISTEN_HOST, 0))
        port = reserve.getsockname()[1]
    records = primary_config / "nodes"
    records.mkdir()
    (records / f"{member}.json").write_text(
        json.dumps(
            {
                "node": member,
                "name": "member",
                "user": getpass.getuser(),
                "ssh_port": port,
                "address_fixed": True,
                "address": LISTEN_HOST,
                "old_way": False,
            }
        )
    )
    host_key = (root / "host.pub").read_text().strip()
    (records / "known_hosts").write_text(f"{NodePairing.host_alias(member)} {host_key}\n")
    key = management.with_suffix(".pub").read_text()
    tag = NodeServe.key_tag(key)
    command = f"{home / 'ragon-admin-fixture'} node serve-job --key {tag}"
    line = NodePairing.authorized_line(key, command, primary=primary)
    auth = NodeServe.authorized_keys()
    auth.parent.mkdir(exist_ok=True)
    auth.write_text(line + "\n")


def _prepare(home: Path, member: str, primary: str, *, start_source: bool = False) -> None:
    root = home / "root"
    state = root / "state"
    bin_dir = root / "bin"
    bin_dir.mkdir(parents=True)
    _executable(bin_dir / "systemctl", "#!/bin/sh\nexit 0\n")
    if not start_source:
        _executable(bin_dir / "ssh", "#!/bin/sh\nexit 255\n")
    _executable(bin_dir / "logger", "#!/bin/sh\nexit 0\n")

    config = home / ".config" / "dreamference"
    config.mkdir(parents=True)
    (config / "node-id").write_text(member, encoding="utf-8")
    NodeSettings.set_pinned_primary(primary)

    primary_home = home / "primary"
    primary_config = primary_home / ".config" / "dreamference"
    primary_config.mkdir(parents=True)
    (primary_config / "node-id").write_text(primary, encoding="utf-8")
    if start_source:
        _pair(home, primary_home, primary, member)
    backup = AdminBackups(primary_home, node_id=primary)
    backup.accounts_path.parent.mkdir(parents=True)
    AccountsStore(backup.accounts_path, primary_name="fixture").create_user("fixture", PASSWORD)
    backup.set_destination(OWN_NAME, PASSPHRASE)
    if start_source:
        subprocess.run(
            [sys.executable, "-I", str(Path(__file__)), "before-promotion", str(home)],
            env={"HOME": str(primary_home), "PATH": os.defpath},
            check=True,
            timeout=45,
        )
    backup.run()
    (name,) = backup.backups()
    member_backups = AdminBackups(home).check_destination(OWN_NAME)
    shutil.copyfile(backup.own_folder / name, member_backups / name)

    # Scope the rendered helper's state to the scratch home. Stand-ins for root identity and
    # install ownership let its shell, stdin parsing, lock and code consumption run unprivileged.
    _executable(bin_dir / "id", '#!/bin/sh\n[ "$#" = 1 ] && [ "$1" = -u ] || exit 2\necho 0\n')
    _executable(
        bin_dir / "install",
        '#!/bin/sh\n[ "$#" = 8 ] && [ "$*" = "-d -m 0700 -o root -g root $8" ] || exit 2\n'
        'exec /usr/bin/install -d -m 0700 "$8"\n',
    )
    helper = root / "ragon-node-root"
    with (
        patch.object(host_root_helper, "STATE_DIR", str(state)),
        patch.object(host_root_helper, "EMERGENCY_FILE", str(state / "emergency-code")),
        patch.object(host_root_helper, "EMERGENCY_FAILS", str(state / "emergency-fails")),
    ):
        script = HostRootHelper.render()
    old_path = "PATH=/usr/sbin:/usr/bin:/sbin:/bin"
    assert old_path in script
    _executable(helper, script.replace(old_path, f"PATH={shlex.quote(str(bin_dir))}:/usr/bin:/bin"))

    command = [sys.executable, "-I", str(Path(__file__).resolve()), "admin"]
    _executable(
        home / "ragon-admin-fixture",
        "#!/bin/sh\nexec /usr/bin/env -i HOME="
        + shlex.quote(str(home))
        + " PATH="
        + shlex.quote(f"{bin_dir}:/usr/bin:/bin")
        + ' PYTHONUTF8=1 SSH_ORIGINAL_COMMAND="$SSH_ORIGINAL_COMMAND" '
        + shlex.join(command)
        + ' "$@"\n',
    )
    sys.stdout.write(json.dumps({"code": _emergency(home).mint(euid=0), "passphrase": PASSPHRASE}))


def _emergency(home: Path) -> Emergency:
    helper = str(home / "root" / "ragon-node-root")
    state = home / "root" / "state"

    def run(argv: list[str], **kwargs):
        # The sudo boundary only forwards these two verbs to this scratch script.
        assert argv[:3] == ["sudo", "-n", helper] and argv[3:] in (
            ["probe"],
            ["emergency-check"],
        ), argv
        return subprocess.run(argv[2:], **kwargs)

    def restart(argv: list[str]) -> None:
        # Capture the requested restart at the process boundary, without starting a model.
        (home / "restart.json").write_text(json.dumps(argv), encoding="utf-8")

    return Emergency(
        helper_path=helper,
        code_file=str(state / "emergency-code"),
        fails_file=str(state / "emergency-fails"),
        run=run,
        reachable=lambda _host, _port: False,
        locate=lambda _primary: None,
        spawn=restart,
        model_port=lambda: MODEL_PORT,
    )


def _accounts_port(stderr: BinaryIO) -> int:
    prefix = b"accounts service on "
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        ready, _, _ = select.select([stderr], [], [], max(0, deadline - time.monotonic()))
        if not ready:
            break
        line = stderr.readline()
        if not line:
            break
        if line.startswith(prefix):
            return int(line.rsplit(b":", 1)[1])
    raise AssertionError("scratch accounts service did not start")


@contextlib.contextmanager
def _accounts(home: Path, bin_dir: Path, *args: str) -> Iterator[int]:
    command = [sys.executable, "-I", str(Path(__file__).resolve()), "serve-accounts", *args]
    env = {"HOME": str(home), "PATH": f"{bin_dir}:/usr/bin:/bin"}
    with subprocess.Popen(
        command,
        env=env,
        stderr=subprocess.PIPE,
        bufsize=0,
    ) as service:
        try:
            assert service.stderr is not None
            yield _accounts_port(service.stderr)
        finally:
            service.terminate()
            try:
                service.wait(timeout=5)
            except subprocess.TimeoutExpired:
                service.kill()
                service.wait()


def _account_request(port: int, path: str, **fields: str) -> tuple[int, dict[str, Any]]:
    connection = http.client.HTTPConnection("localhost", port, timeout=5)
    try:
        connection.request("POST", path, json.dumps(fields), {"Content-Type": "application/json"})
        response = connection.getresponse()
        return response.status, json.loads(response.read())
    finally:
        connection.close()


def _sign_in(port: int, username: str) -> tuple[int, dict[str, Any]]:
    return _account_request(
        port,
        "/oauth/token",
        grant_type="password",
        client_id="ragon",
        username=username,
        password=PASSWORD,
    )


def _before_promotion(primary: Path, secondary: Path) -> None:
    NodeSettings.set_self_primary()
    bin_dir = secondary / "root" / "bin"
    with (
        _accounts(primary, bin_dir) as old_port,
        _accounts(secondary, bin_dir, "--primary-url", f"http://localhost:{old_port}") as port,
    ):
        status, reply = _sign_in(port, "fixture")
        assert status == HTTPStatus.OK and reply.get("access_token"), (
            f"initial sign-in through the secondary: HTTP {status}"
        )


def verify_promoted_writer(port: int) -> None:
    """Check that the restored writer can sign in and create a scratch account."""
    status, reply = _sign_in(port, "fixture")
    assert status == HTTPStatus.OK and reply.get("access_token"), (
        f"restored account sign-in through the promoted node: HTTP {status}"
    )
    created, _ = _account_request(
        port, "/ragon/v1/users", username="after-promotion", password=PASSWORD
    )
    signed_in, _ = _sign_in(port, "after-promotion")
    assert created == signed_in == HTTPStatus.OK, (
        f"promoted node persists account writes: create HTTP {created}, sign-in HTTP {signed_in}"
    )


def _await_listener(server: subprocess.Popen, port: int) -> None:
    deadline = time.monotonic() + 10
    while server.poll() is None and time.monotonic() < deadline:
        with contextlib.suppress(OSError):
            socket.create_connection((LISTEN_HOST, port), timeout=1).close()
            return
        time.sleep(0.05)
    raise AssertionError("the scratch sshd did not start")


@contextlib.contextmanager
def ssh_server(home: Path, *, host_key: str = "host", keys: Path | None = None) -> Iterator[None]:
    """Run the promoted node's sshd on loopback, as the user of this process."""
    root = home / "root"
    (record,) = (home / "primary/.config/dreamference/nodes").glob("*.json")
    port = json.loads(record.read_text())["ssh_port"]
    config = root / "sshd_config"
    config.write_text(
        f"ListenAddress {LISTEN_HOST}\nPort {port}\nHostKey {root / host_key}\n"
        f"AuthorizedKeysFile {keys or home / '.ssh/authorized_keys'}\n"
        "PidFile none\nStrictModes no\nUsePAM no\nPasswordAuthentication no\n"
        "KbdInteractiveAuthentication no\n"
    )
    with subprocess.Popen(
        ["/usr/sbin/sshd", "-D", "-e", "-f", str(config)], stderr=subprocess.DEVNULL
    ) as server:
        try:
            _await_listener(server, port)
            yield
        finally:
            server.terminate()
            server.wait(timeout=10)


def _main() -> None:
    home = Path.home()
    match sys.argv.pop(1):
        case "prepare-return":
            _prepare(home, *sys.argv[1:], start_source=True)
        case "prepare":
            _prepare(home, *sys.argv[1:])
        case "serve-accounts":
            from dreamference.accounts import accounts_service

            accounts_service.WRITER_CHECK_SECONDS = 0.25
            raise SystemExit(AccountsService.main(["--port", "0", *sys.argv[1:]]))
        case "before-promotion":
            _before_promotion(home, Path(sys.argv[1]))
        case "after-promotion":
            with _accounts(home, home / "root" / "bin") as port:
                verify_promoted_writer(port)
        case "mint":
            assert not Path(_emergency(home).code_file).exists(), "restart must consume the code"
            sys.stdout.write(_emergency(home).mint(euid=0))
        case "verify":
            assert not Path(_emergency(home).code_file).exists(), "promote must consume the code"
            assert NodeSettings.auth_primary() and NodeSettings.pinned_primary() is None
            argv = json.loads((home / "restart.json").read_text(encoding="utf-8"))
            assert argv[:2] == ["/bin/sh", "-c"] and argv[-1] == str(MODEL_PORT), argv
            store = AdminBackups(home).accounts_path
            assert store.is_file()
            with _accounts(home, home / "root" / "bin") as port:
                assert _sign_in(port, "fixture")[0] == HTTPStatus.OK
        case "admin":
            # Load the installed console entry point, with its normal parser and dispatch. Only host
            # operations are replaced: the CLI still checks the code, restores and selects the role.
            admin = Path(sys.executable).with_name("ragon-admin")
            sys.argv[0] = str(admin)
            with (
                patch.object(emergency_cmds, "Emergency", lambda: _emergency(home)),
                patch.object(AdminBackups, "run_systemctl", return_value=0),
                patch.object(AccountsMigrate, "advertise"),
                patch.object(NodePrimaryOnly, "apply", return_value=None),
                patch.object(AccountsMigrate, "provision_service_key"),
            ):
                runpy.run_path(str(admin), run_name="__main__")
        case mode:
            raise ValueError(mode)


if __name__ == "__main__":
    _main()
