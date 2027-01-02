"""Test a Linux node package upgrade and rollback end to end.

Run install.sh --role node with real Python, virtualenv and pip, from release N-1 to N and back.

The test_release_install.py harness is reused (a signed release bundle, the stand-in root tools and
`uname`), but its stand-in python3 is removed: the venv is made by python3 itself and the wheel is
installed by pip itself, with no package index (the bundle's own empty wheelhouse). The wheels are
built here and carry only a `ragon-admin` console script that prints its version; the installer, the
checksum and signature checks, the venv and pip are the shipped ones.
"""

import base64
import hashlib
import io
import subprocess
import sys
import zipfile
from pathlib import Path

import pytest

from tests import test_release_install as harness

release_keys = harness.release_keys
release_server = harness.release_server

pytestmark = pytest.mark.skipif(
    sys.platform == "win32", reason="install.sh is the Linux/macOS POSIX shell installer"
)

OPTIONS = ("--role", "node", "--no-advertise", "--no-host-setup", "--no-model", "--no-app")
# Of different lengths, so that the two sources differ in size: Python takes a cached module for
# current when its source has the same size and modification second (ragon-tracker#1272).
OLD, NEW = "9.8.10", "9.9.9"


def _wheel(version: str) -> bytes:
    """A real wheel of a `dreamference` package whose `ragon-admin` prints its version."""
    dist = f"dreamference-{version}.dist-info"
    files = {
        "dreamference/__init__.py": f"VERSION = '{version}'\n",
        "dreamference/stub_admin.py": (
            "import sys\n"
            "from dreamference import VERSION\n\n"
            "def main():\n"
            "    if sys.argv[1:] == ['--version']:\n"
            "        print('ragon-admin ' + VERSION)\n"
            "    elif sys.argv[1:3] == ['node', 'id']:\n"
            "        print('0123456789abcdef')\n"
            "    else:\n"
            "        import os\n"
            "        with open(os.path.expanduser('~/admin-calls.log'), 'a') as log:\n"
            "            log.write(' '.join(sys.argv[1:]) + '\\n')\n"
        ),
        f"{dist}/METADATA": f"Metadata-Version: 2.1\nName: dreamference\nVersion: {version}\n",
        f"{dist}/WHEEL": "Wheel-Version: 1.0\nGenerator: test\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
        f"{dist}/entry_points.txt": "[console_scripts]\nragon-admin = dreamference.stub_admin:main\n",
    }
    record = []
    for name, text in files.items():
        digest = base64.urlsafe_b64encode(hashlib.sha256(text.encode()).digest()).rstrip(b"=")
        record.append(f"{name},sha256={digest.decode()},{len(text.encode())}")
    record.append(f"{dist}/RECORD,,")
    files[f"{dist}/RECORD"] = "\n".join(record) + "\n"
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as archive:
        for name, text in files.items():
            archive.writestr(name, text)
    return buffer.getvalue()


def _bundle(root: Path, version: str, *, tamper: bool = False, invalid: bool = False) -> Path:
    """The release as an install.sh --from folder: the signed assets, the wheel, an empty wheelhouse."""
    launcher = f"#!/bin/sh\necho ragon {version}\n".encode()
    assets = harness.binaries(signed=False, node_fit=True, launcher=launcher)
    wheel = b"invalid wheel" if invalid else _wheel(version)
    assets[f"dreamference-{version}-py3-none-any.whl"] = wheel
    assets["VERSION"] = f"{version}\n".encode()
    harness.sign(assets)
    if tamper:
        assets[f"dreamference-{version}-py3-none-any.whl"] = wheel + b"\0"
    folder = root / f"bundle-{version}"
    (folder / "wheelhouse").mkdir(parents=True, exist_ok=True)
    for name, body in assets.items():
        (folder / name).write_bytes(body)
    return folder


@pytest.fixture
def real_python(monkeypatch):
    # The installed CLI must import the wheel, even when the proof runner adds the checkout.
    monkeypatch.delenv("PYTHONPATH", raising=False)
    tools = dict(harness.FAKE_TOOLS)
    tools.pop("python3")
    monkeypatch.setattr(harness, "FAKE_TOOLS", tools)


def _install(home, release_server, bundle):
    return harness.run_install(home, release_server({}), "--from", str(bundle), *OPTIONS)


def _admin_version(home) -> str:
    venv = home / ".local/share/dreamference/venv/bin/ragon-admin"
    return subprocess.run(
        [str(venv), "--version"], capture_output=True, text=True, check=True, timeout=60
    ).stdout.strip()


def test_a_node_upgrades_from_n_minus_1_to_n_and_rolls_back(tmp_path, release_server, real_python):
    first = _install(tmp_path, release_server, _bundle(tmp_path, OLD))
    assert first.returncode == 0, first.stdout + first.stderr
    assert _admin_version(tmp_path) == f"ragon-admin {OLD}"

    upgraded = _install(tmp_path, release_server, _bundle(tmp_path, NEW))
    assert upgraded.returncode == 0, upgraded.stdout + upgraded.stderr
    assert _admin_version(tmp_path) == f"ragon-admin {NEW}"
    # An upgrade over an existing install runs the guarded Night Shift migration.
    assert "night migrate --from-update" in harness.logged(tmp_path, "admin-calls.log")

    # The way back is the installer on the older release; the venv returns to N-1.
    back = _install(tmp_path, release_server, _bundle(tmp_path, OLD))
    assert back.returncode == 0, back.stdout + back.stderr
    assert _admin_version(tmp_path) == f"ragon-admin {OLD}"


def test_a_wheel_that_fails_its_checksum_leaves_the_installed_release_alone(
    tmp_path, release_server, real_python
):
    assert _install(tmp_path, release_server, _bundle(tmp_path, OLD)).returncode == 0
    install = tmp_path / ".local/share/dreamference/ragon"
    installed_files = [install / name for name in ("VERSION", "bin/ragon", "ragon-install-record")]
    before = [path.read_bytes() for path in installed_files]

    bad = _install(tmp_path, release_server, _bundle(tmp_path, NEW, tamper=True))
    assert bad.returncode != 0, bad.stdout
    assert "checksum" in bad.stdout + bad.stderr
    assert _admin_version(tmp_path) == f"ragon-admin {OLD}"

    assert [path.read_bytes() for path in installed_files] == before


def test_a_wheel_that_pip_rejects_leaves_the_old_version_stamp(
    tmp_path, release_server, real_python
):
    first = _install(tmp_path, release_server, _bundle(tmp_path, OLD))
    assert first.returncode == 0, first.stdout + first.stderr
    stamp = tmp_path / ".local/share/dreamference/ragon/VERSION"
    assert stamp.read_text().strip() == OLD

    bad = _install(tmp_path, release_server, _bundle(tmp_path, NEW, invalid=True))
    assert bad.returncode != 0, bad.stdout
    # Older pip reports the archive error directly; newer pip labels the wheel invalid.
    assert "invalid" in bad.stderr.lower() or "BadZipFile: File is not a zip file" in bad.stderr, (
        bad.stdout + bad.stderr
    )
    assert _admin_version(tmp_path) == f"ragon-admin {OLD}"
    assert stamp.read_text().strip() == OLD


def test_fresh_node_schedules_certificate_renewal_even_without_model_or_advertising(
    tmp_path, release_server, real_python
):
    installed = _install(tmp_path, release_server, _bundle(tmp_path, NEW))
    assert installed.returncode == 0, installed.stdout + installed.stderr
    # The real user wheel entry point logged the command as the installing user.
    assert (
        harness.logged(tmp_path, "admin-calls.log").splitlines().count("certificates schedule") == 1
    )


def test_node_from_0912_schedules_certificate_renewal_on_update(
    tmp_path, release_server, real_python
):
    installed = _install(tmp_path, release_server, _bundle(tmp_path, "0.9.12"))
    assert installed.returncode == 0, installed.stdout + installed.stderr
    (tmp_path / "admin-calls.log").write_text("")
    upgraded = _install(tmp_path, release_server, _bundle(tmp_path, NEW))
    assert upgraded.returncode == 0, upgraded.stdout + upgraded.stderr
    calls = harness.logged(tmp_path, "admin-calls.log").splitlines()
    assert calls.count("certificates schedule") == 1
    assert calls.index("certificates schedule") < calls.index("node upgrade")


def test_piped_sudo_install_schedules_as_the_node_account(tmp_path, release_server, monkeypatch):
    sudo = harness.FAKE_TOOLS["sudo"]
    monkeypatch.setitem(
        harness.FAKE_TOOLS,
        "id",
        'if [ -n "${SUDO_USER:-}" ]; then case "$1" in -u) echo 0;; -un) echo root;; esac; exit; fi\n'
        + harness.FAKE_TOOLS["id"],
    )
    monkeypatch.setitem(
        harness.FAKE_TOOLS,
        "sudo",
        """if [ "$1 $2 $3 $4 $5" = "-n -u tester -H --" ]; then
    echo "$3" > "$HOME/installer-account.log"
    shift 5
    unset SUDO_USER SUDO_UID
    exec "$@"
fi
"""
        + sudo,
    )
    monkeypatch.setitem(
        harness.FAKE_TOOLS,
        "python3",
        (
            'if [ "$1 $2" = "-m venv" ]; then '
            'printf "%s|%s\\n" "${XDG_RUNTIME_DIR:-}" "${DBUS_SESSION_BUS_ADDRESS:-}" '
            '> "$HOME/installer-bus.log"; fi\n'
        )
        + harness.FAKE_TOOLS["python3"],
    )
    result = harness.run_install(
        tmp_path,
        release_server({}),
        "--from",
        str(_bundle(tmp_path, NEW)),
        *OPTIONS,
        gpu="NVIDIA GB10",
        piped=True,
        env_extra={
            "SUDO_USER": "tester",
            "SUDO_UID": "1000",
            "XDG_RUNTIME_DIR": "/run/user/0",
            "DBUS_SESSION_BUS_ADDRESS": "unix:path=/run/user/0/bus",
        },
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert harness.logged(tmp_path, "installer-account.log").strip() == "tester"
    assert harness.logged(tmp_path, "installer-bus.log").strip() == "/run/user/1000|"
    assert "certificates schedule" in harness.logged(tmp_path, "admin.log")


@pytest.fixture
def sudo_node(tmp_path, monkeypatch):
    root_home = tmp_path / "root"
    user_home = tmp_path / "invoking"
    root_home.mkdir()
    user_home.mkdir()
    monkeypatch.setitem(
        harness.FAKE_TOOLS,
        "id",
        '''
if [ "$HOME" != "$INVOKING_HOME" ]; then
    case "$1" in -u) echo 0; exit;; -un) echo root; exit;; esac
fi
'''
        + harness.FAKE_TOOLS["id"],
    )
    monkeypatch.setitem(
        harness.FAKE_TOOLS,
        "sudo",
        '''
if [ "$1 $2 $3 $4 $5" = "-n -u tester -H --" ]; then
    shift 5
    export HOME="$INVOKING_HOME"
    unset SUDO_USER SUDO_UID RAGON_VENV RAGON_INSTALL_DIR https_proxy
    exec "$@"
fi
'''
        + harness.FAKE_TOOLS["sudo"],
    )
    return root_home, user_home, {
        "INVOKING_HOME": str(user_home),
        "SUDO_USER": "tester",
        "SUDO_UID": "1000",
    }


@pytest.mark.parametrize("existing", [False, True], ids=["first-install", "update"])
def test_piped_sudo_node_install_keeps_root_home(
    tmp_path, release_server, real_python, sudo_node, existing
):
    root_home, user_home, environment = sudo_node
    install_dir = root_home / ".local/share/dreamference/ragon"
    if existing:
        seeded = harness.run_install(
            root_home,
            release_server({}),
            "--from",
            str(_bundle(tmp_path, "0.9.12")),
            *OPTIONS,
            gpu="NVIDIA GB10",
            env_extra={"INVOKING_HOME": str(user_home)},
        )
        assert seeded.returncode == 0, seeded.stdout + seeded.stderr
        assert _admin_version(root_home) == "ragon-admin 0.9.12"
        assert (install_dir / "VERSION").read_text().strip() == "0.9.12"

    installed = harness.run_install(
        root_home,
        release_server({}),
        "--from",
        str(_bundle(tmp_path, NEW)),
        *OPTIONS,
        gpu="NVIDIA GB10",
        piped=True,
        env_extra=environment,
    )
    assert installed.returncode == 0, installed.stdout + installed.stderr
    stamp = install_dir / "VERSION"
    assert stamp.is_file()
    assert stamp.read_text().strip() == NEW
    assert _admin_version(root_home) == f"ragon-admin {NEW}"
    assert not (user_home / ".local/share/dreamference").exists()


def test_piped_sudo_node_install_keeps_overrides(tmp_path, release_server, monkeypatch, sudo_node):
    root_home, user_home, environment = sudo_node
    venv = root_home / "custom-venv"
    install_dir = root_home / "custom-install"
    proxy = "http://proxy.invalid:3128"
    monkeypatch.setitem(
        harness.FAKE_TOOLS,
        "python3",
        (
            'if [ "$1 $2" = "-m venv" ]; then '
            'printf "%s\n" "${https_proxy:-}" > "$HOME/installer-proxy.log"; fi\n'
        )
        + harness.FAKE_TOOLS["python3"],
    )
    installed = harness.run_install(
        root_home,
        release_server({}),
        "--from",
        str(_bundle(tmp_path, NEW)),
        *OPTIONS,
        gpu="NVIDIA GB10",
        piped=True,
        env_extra=environment | {
            "RAGON_VENV": str(venv),
            "RAGON_INSTALL_DIR": str(install_dir),
            "https_proxy": proxy,
        },
    )
    assert installed.returncode == 0, installed.stdout + installed.stderr
    assert (venv / "bin/ragon-admin").is_file()
    assert (install_dir / "VERSION").read_text().strip() == NEW
    assert harness.logged(root_home, "installer-proxy.log").strip() == proxy
    assert not (user_home / ".local/share/dreamference").exists()


def test_root_installer_names_manual_renewal_when_user_units_fail(
    tmp_path, release_server, monkeypatch
):
    monkeypatch.setitem(
        harness.FAKE_TOOLS,
        "id",
        'case "$1" in -u) echo 0; exit;; -un) echo root; exit;; esac\n' + harness.FAKE_TOOLS["id"],
    )
    result = harness.run_install(
        tmp_path,
        release_server({}),
        "--from",
        str(_bundle(tmp_path, NEW)),
        *OPTIONS,
        gpu="NVIDIA GB10",
        env_extra={"FAKE_ADMIN_FAIL": "certificates schedule"},
    )
    assert result.returncode == 0, result.stdout + result.stderr
    lines = [line for line in result.stdout.splitlines() if "no daily certificate renewal" in line]
    assert len(lines) == 1
    assert "ragon-admin certificates renew" in lines[0]
