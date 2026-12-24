"""Scratch node for the emergency browser test. The CLI and backup store are real."""

import json
import runpy
import shlex
import shutil
import subprocess
import sys
from pathlib import Path
from unittest.mock import patch

# Isolated Python is used so the runner cannot import another checkout's CLI.
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from dreamference.accounts.accounts_migrate import AccountsMigrate
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.admin.backups import OWN_NAME, AdminBackups
from dreamference.cli import emergency_cmds
from dreamference.node.emergency import Emergency
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server import host_root_helper
from dreamference.vllm_server.host_root_helper import HostRootHelper

PASSPHRASE = "synthetic emergency café backup"
PASSWORD = "synthetic account password"
MODEL_PORT = 43123


def _executable(path: Path, text: str) -> None:
    path.write_text(text, encoding="utf-8")
    path.chmod(0o700)


def _prepare(home: Path, member: str, primary: str) -> None:
    config = home / ".config" / "dreamference"
    config.mkdir(parents=True)
    (config / "node-id").write_text(member, encoding="utf-8")
    NodeSettings.set_pinned_primary(primary)

    backup = AdminBackups(home / "primary", node_id=primary)
    backup.accounts_path.parent.mkdir(parents=True)
    AccountsStore(backup.accounts_path, primary_name="fixture").create_user("fixture", PASSWORD)
    backup.set_destination(OWN_NAME, PASSPHRASE)
    backup.run()
    (name,) = backup.backups()
    member_backups = AdminBackups(home).check_destination(OWN_NAME)
    shutil.copyfile(backup.own_folder / name, member_backups / name)

    # Scope the rendered helper's state to the scratch home. Stand-ins for root identity and
    # install ownership let its shell, stdin parsing, lock and code consumption run unprivileged.
    root = home / "root"
    state = root / "state"
    bin_dir = root / "bin"
    bin_dir.mkdir(parents=True)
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
        + " PATH=/usr/bin:/bin PYTHONUTF8=1 "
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


def _main() -> None:
    home = Path.home()
    match sys.argv.pop(1):
        case "prepare":
            _prepare(home, *sys.argv[1:])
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
            assert AccountsStore(store, primary_name="fixture").verify_password("fixture", PASSWORD)
        case "admin":
            # Load the installed console entry point, with its normal parser and dispatch. Only host
            # operations are replaced: the CLI still checks the code, restores and selects the role.
            admin = Path(sys.executable).with_name("ragon-admin")
            sys.argv[0] = str(admin)
            with (
                patch.object(emergency_cmds, "Emergency", lambda: _emergency(home)),
                patch.object(AdminBackups, "run_systemctl", return_value=0),
                patch.object(AccountsMigrate, "advertise"),
                patch.object(AccountsMigrate, "follow_role"),
                patch.object(AccountsMigrate, "provision_service_key"),
            ):
                runpy.run_path(str(admin), run_name="__main__")
        case mode:
            raise ValueError(mode)


if __name__ == "__main__":
    _main()
