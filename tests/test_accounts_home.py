"""`ragon-admin node user home`: a further account's own Unix user, home and `ragon web`."""

import argparse
import json
import os
import shutil
import subprocess
import sys

import pytest

from dreamference.accounts import AccountsAdmin, AccountsStore
from dreamference.accounts.accounts_home import AccountsHome
from dreamference.accounts.accounts_store import AccountsError


def _parse(*argv):
    parser = argparse.ArgumentParser()
    AccountsAdmin.add_parser(parser.add_subparsers(dest="node_command"))
    return parser.parse_args(["user", *argv])


def _install(tmp_path):
    install = tmp_path / "install"
    (install / "bin").mkdir(parents=True, exist_ok=True)
    (install / "bin" / "ragon").write_text("#!/bin/sh\n", encoding="utf-8")
    return install


def _user():
    return {"user_id": "9F3A-77c1d2e8b4aa0011", "username": "dora"}


def test_the_layout_names_one_user_one_home_one_unit(tmp_path):
    layout = AccountsHome.layout(_user(), 3141, _install(tmp_path))
    assert layout["id"] == "9f3a77c1d2e8"
    assert layout["unix_user"] == "ragon-acct-9f3a77c1d2e8"
    assert layout["home"] == "/var/lib/ragon-accounts/9f3a77c1d2e8"
    assert layout["codex_home"] == layout["home"] + "/.ragon"
    assert layout["unit"] == "ragon-web-acct-9f3a77c1d2e8.service"
    for bad in (80, 70000):
        with pytest.raises(AccountsError, match="port"):
            AccountsHome.layout(_user(), bad, _install(tmp_path))
    with pytest.raises(AccountsError, match="No Ragon install"):
        AccountsHome.layout(_user(), 3141, tmp_path / "nowhere")
    with pytest.raises(AccountsError, match="too short"):
        AccountsHome.short_id("--")


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="AccountsHome generates Linux-only systemd system units and useradd scripts",
)
def test_the_unit_runs_as_the_account_with_the_owners_home_hidden(tmp_path):
    install = _install(tmp_path)
    unit = AccountsHome.unit_text(AccountsHome.layout(_user(), 3141, install))
    lines = unit.splitlines()
    assert "User=ragon-acct-9f3a77c1d2e8" in lines
    assert "ProtectHome=yes" in lines and "ProtectSystem=strict" in lines
    assert "ReadWritePaths=/var/lib/ragon-accounts/9f3a77c1d2e8" in lines
    assert f"BindReadOnlyPaths={install}:/opt/ragon-node" in lines
    assert "ExecStart=/opt/ragon-node/bin/ragon web serve --port 3141" in lines
    assert "Environment=PATH=/opt/ragon-node/bin:/usr/local/bin:/usr/bin:/bin" in lines, (
        "its sessions run `ragon threads`"
    )
    assert "--lan" not in unit, "the account's web listens on loopback only"
    assert "%" not in unit and "\\" not in unit


def test_home_writes_the_files_and_runs_nothing(tmp_path, capsys):
    store = AccountsStore(tmp_path / "a.db", primary_name="box", audit_sink=lambda _l: None)
    store.create_user("owner", "pw")
    store.create_user("dora", "pw2")
    out = tmp_path / "out"
    argv = (
        "home",
        "dora",
        "--port",
        "3141",
        "--install",
        str(_install(tmp_path)),
        "--out",
        str(out),
    )
    assert AccountsAdmin.run(_parse(*argv), store) == 0
    said = capsys.readouterr().out
    script = next(out.glob("home-*.sh"))
    assert f"sudo bash {script}" in said
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert script.is_file() and is_private_path(out)
    else:
        assert (script.stat().st_mode & 0o777) == 0o700
        assert (out.stat().st_mode & 0o777) == 0o700
    served = json.loads((out / "served-account.json").read_text(encoding="utf-8"))
    assert served == {"user_id": str(store.user_by_name("dora")["user_id"]), "username": "dora"}
    text = script.read_text(encoding="utf-8")
    assert "useradd --system" in text and "install -d -m 0700" in text
    assert "cmp -s" in text, "the unit is replaced (and the service restarted) only when it changed"
    if shutil.which("bash"):
        subprocess.run(["bash", "-n", str(script)], check=True)
    assert AccountsAdmin.run(_parse("home", "ghost", "--port", "3141"), store) == 1


def test_the_script_refuses_to_run_without_root(tmp_path):
    if not shutil.which("bash"):
        pytest.skip("no bash")
    done = AccountsHome.render(_user(), 3141, _install(tmp_path), tmp_path / "out")
    run = subprocess.run(["bash", done["script"]], capture_output=True, text=True, check=False)
    if run.returncode == 0:
        pytest.skip("running as root")
    assert "Run it as root" in run.stdout
