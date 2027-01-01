"""The forge's macOS build in CI, its LaunchDaemons and backup (SIDECARS SC9, M1, M2).

Read, never run on a Mac: the workflow's shape is asserted, the scripts run here against stand-ins
(a local git repository for the release, a stub Go archive, stub `make` and `forgejo`), the plists
are parsed with plistlib.
"""

from __future__ import annotations

import hashlib
import io
import json
import os
import plistlib
import re
import shutil
import sqlite3
import subprocess
import sys
import tarfile
from pathlib import Path

import pytest
import sidecar_conformance
import yaml

from dreamference.forge import forge_settings

ROOT = Path(__file__).resolve().parent.parent
FORGE = ROOT / "scripts" / "macos" / "forge"
WORKFLOW = ROOT / ".github" / "workflows" / "forge-mac.yml"
SCRIPTS = sorted(FORGE.glob("*.sh"))
needs_macos_forge_bash = pytest.mark.skipif(
    sys.platform == "win32",
    reason=(
        "scripts/macos/forge/*.sh are macOS-only POSIX bash build, signing, "
        "and LaunchDaemon scripts (Windows forge uses forge/windows/)"
    ),
)


def run(
    args: list[str], env: dict[str, str] | None = None, check: bool = True
) -> subprocess.CompletedProcess[str]:
    merged = {**os.environ, **(env or {})}
    result = subprocess.run(args, capture_output=True, text=True, env=merged)
    if check and result.returncode != 0:
        raise AssertionError(f"{args} -> {result.returncode}\n{result.stdout}\n{result.stderr}")
    return result


def pin(path: Path, **override: str) -> dict[str, str]:
    values = dict(
        line.split("=", 1)
        for line in (FORGE / "forge.pin").read_text(encoding="utf-8").splitlines()
        if line and not line.startswith("#")
    )
    values.update(override)
    path.write_text("".join(f"{k}={v}\n" for k, v in values.items()), encoding="utf-8")
    return {"RAGON_FORGE_PIN": str(path)}


@pytest.mark.skipif(sys.platform == "win32", reason="macOS forge build scripts are POSIX bash")
@pytest.mark.parametrize("script", SCRIPTS, ids=lambda p: p.name)
def test_every_script_parses(script: Path) -> None:
    run(["bash", "-n", str(script)])
    if script.name != "common.sh":
        assert os.access(script, os.X_OK)


@pytest.mark.parametrize("script", SCRIPTS, ids=lambda p: p.name)
def test_no_bare_double_bracket_statement_under_set_e(script: Path) -> None:
    # macOS /bin/bash is 3.2: a failing standalone `[[ ... ]]` does not trip `set -e` there.
    bare = [
        n
        for n, line in enumerate(script.read_text().splitlines(), 1)
        if re.match(r"\s*\[\[.*\]\]\s*$", line)
    ]
    assert not bare, f"{script.name}: bare [[ ]] on lines {bare}; use `if` or `|| exit`"


@pytest.mark.skipif(sys.platform == "win32", reason="macOS forge common.sh requires POSIX bash")
def test_the_pin_is_complete() -> None:
    run(["bash", "-c", f". {FORGE}/common.sh; refuse_unpinned"])
    text = (FORGE / "forge.pin").read_text(encoding="utf-8")
    assert re.search(r"^FORGE_COMMIT=[0-9a-f]{40}$", text, re.M)
    assert re.search(r"^GO_DARWIN_ARM64_SHA256=[0-9a-f]{64}$", text, re.M)


@needs_macos_forge_bash
def test_an_unpinned_value_is_refused(tmp_path: Path) -> None:
    env = pin(tmp_path / "p", FORGE_COMMIT="UNSET")
    result = run(
        ["scripts/macos/forge/build.sh", str(tmp_path / "w"), str(tmp_path / "o")],
        env={**env, "DRY_RUN": "1"},
        check=False,
    )
    assert result.returncode != 0
    assert "FORGE_COMMIT" in result.stdout + result.stderr


@needs_macos_forge_bash
def test_dry_run_prints_the_plan_and_creates_nothing(tmp_path: Path) -> None:
    work, out = tmp_path / "w", tmp_path / "o"
    for name in ("build.sh", "sign.sh", "test_upstream.sh"):
        arg = [str(out)] if name == "sign.sh" else [str(work)]
        if name == "build.sh":
            arg = [str(work), str(out)]
        result = run([str(FORGE / name), *arg], env={"DRY_RUN": "1"})
        assert result.stdout.strip()
    plan = run([str(FORGE / "build.sh"), str(work), str(out)], env={"DRY_RUN": "1"}).stdout
    assert "check sha-256" in plan and "-trimpath" in plan and "sqlite" in plan
    assert not work.exists() and not out.exists()


# ---- a build against a local repository and stub tools ------------------------------------------


def stand_ins(tmp_path: Path, make_body: str = "") -> tuple[dict[str, str], Path]:
    """A local release repository, a stub Go archive, `curl` serving it and a stub `make`."""
    repo = tmp_path / "repo"
    repo.mkdir()
    git = ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid"]
    run([*git, "init", "-q", str(repo)])
    (repo / "README").write_text("forge\n", encoding="utf-8")
    run([*git, "-C", str(repo), "add", "."])
    run(
        [*git, "-C", str(repo), "commit", "-q", "-m", "release"],
        env={
            "GIT_AUTHOR_DATE": "2026-01-01T00:00:00Z",
            "GIT_COMMITTER_DATE": "2026-01-01T00:00:00Z",
        },
    )
    run([*git, "-C", str(repo), "tag", "v1.2.3"])
    commit = run(["git", "-C", str(repo), "rev-parse", "HEAD"]).stdout.strip()
    archive = io.BytesIO()
    with tarfile.open(fileobj=archive, mode="w:gz") as tar:
        data = b"#!/bin/sh\necho go\n"
        info = tarfile.TarInfo("go/bin/go")
        info.size, info.mode = len(data), 0o755
        tar.addfile(info, io.BytesIO(data))
    go = tmp_path / "go.tar.gz"
    go.write_bytes(archive.getvalue())
    env = pin(
        tmp_path / "pin",
        FORGE_REPO=str(repo),
        FORGE_TAG="v1.2.3",
        FORGE_COMMIT=commit,
        GO_VERSION="1.0.0",
        GO_DARWIN_ARM64_SHA256=hashlib.sha256(archive.getvalue()).hexdigest(),
    )
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    curl = bin_dir / "curl"
    curl.write_text(
        f'#!/bin/sh\nwhile [ $# -gt 1 ]; do case "$1" in -o) out="$2";; esac; shift; done\ncp {go} "$out"\n',
        encoding="utf-8",
    )
    make = bin_dir / "make"
    make.write_text(
        '#!/bin/sh\n[ "$1" = -C ] && cd "$2" && shift 2\n'
        + (make_body or 'printf "forge:%s\\n" "$SOURCE_DATE_EPOCH" > gitea\n'),
        encoding="utf-8",
    )
    for tool in (curl, make):
        tool.chmod(0o755)
    env["PATH"] = f"{bin_dir}:{os.environ['PATH']}"
    env["SOURCE_DATE_EPOCH"] = ""
    return env, repo


@needs_macos_forge_bash
def test_two_builds_are_byte_identical_and_reproduce_passes(tmp_path: Path) -> None:
    env, _ = stand_ins(tmp_path)
    for tag in "ab":
        run(
            [str(FORGE / "build.sh"), str(tmp_path / f"w{tag}"), str(tmp_path / f"o{tag}")], env=env
        )
    first = (tmp_path / "oa" / "forgejo").read_bytes()
    assert first == (tmp_path / "ob" / "forgejo").read_bytes()
    assert first == b"forge:1767225600\n"  # the tag commit's time, not the build's
    done = run([str(FORGE / "reproduce.sh"), str(tmp_path / "oa"), str(tmp_path / "ob")])
    assert "Reproducible" in done.stdout


@needs_macos_forge_bash
def test_reproduce_fails_on_a_difference_and_on_no_sum(tmp_path: Path) -> None:
    for name, body in (("a", "x"), ("b", "y")):
        (tmp_path / name).mkdir()
        digest = hashlib.sha256(body.encode()).hexdigest()
        (tmp_path / name / "forgejo.sha256").write_text(f"{digest}  forgejo\n", encoding="utf-8")
    assert (
        run(
            [str(FORGE / "reproduce.sh"), str(tmp_path / "a"), str(tmp_path / "b")], check=False
        ).returncode
        != 0
    )
    (tmp_path / "c").mkdir()
    assert (
        run(
            [str(FORGE / "reproduce.sh"), str(tmp_path / "c"), str(tmp_path / "c")], check=False
        ).returncode
        != 0
    )


@needs_macos_forge_bash
def test_a_moved_tag_fails_the_build(tmp_path: Path) -> None:
    env, _ = stand_ins(tmp_path)
    env.update(pin(tmp_path / "pin2", **{**_read(env), "FORGE_COMMIT": "0" * 40}))
    result = run(
        [str(FORGE / "build.sh"), str(tmp_path / "w"), str(tmp_path / "o")], env=env, check=False
    )
    assert result.returncode != 0 and "pin says" in result.stdout + result.stderr
    assert not (tmp_path / "o" / "forgejo").exists()


@needs_macos_forge_bash
def test_a_wrong_go_sum_fails_the_build(tmp_path: Path) -> None:
    env, _ = stand_ins(tmp_path)
    env.update(pin(tmp_path / "pin2", **{**_read(env), "GO_DARWIN_ARM64_SHA256": "1" * 64}))
    result = run(
        [str(FORGE / "build.sh"), str(tmp_path / "w"), str(tmp_path / "o")], env=env, check=False
    )
    assert result.returncode != 0
    assert not (tmp_path / "o" / "forgejo").exists()


def make_line(tmp_path: Path) -> str:
    """Runs a build against the stand-ins and returns the arguments `build.sh` gave `make`."""
    env, _ = stand_ins(tmp_path, make_body='echo x > gitea\necho "$@" >> "$LOG"\n')
    log = tmp_path / "log"
    run(
        [str(FORGE / "build.sh"), str(tmp_path / "w"), str(tmp_path / "o")],
        env={**env, "LOG": str(log)},
    )
    return log.read_text(encoding="utf-8")


@needs_macos_forge_bash
def test_the_build_puts_the_linux_binarys_tags_into_the_program(tmp_path: Path) -> None:
    # `forgejo --version` in the Linux image lists these four; without `bindata` the program looks
    # for its translations on disk and exits at start.
    assert " TAGS=bindata timetzdata sqlite sqlite_unlock_notify " in make_line(tmp_path)


@needs_macos_forge_bash
def test_the_build_leaves_the_version_to_the_releases_makefile(tmp_path: Path) -> None:
    # Upstream derives the version from the tag and appends the Gitea release it is compatible
    # with; an argument replaces both.
    assert "FORGEJO_VERSION" not in make_line(tmp_path)


def _read(env: dict[str, str]) -> dict[str, str]:
    return dict(
        line.split("=", 1)
        for line in Path(env["RAGON_FORGE_PIN"]).read_text(encoding="utf-8").splitlines()
        if "=" in line
    )


@needs_macos_forge_bash
def test_upstream_tests_run_the_sqlite_target_and_a_failure_fails(tmp_path: Path) -> None:
    env, _ = stand_ins(
        tmp_path, make_body='echo x > gitea\necho "make $@" >> "$LOG"\nexit "${MAKE_EXIT:-0}"\n'
    )
    work = tmp_path / "w"
    run(
        [str(FORGE / "build.sh"), str(work), str(tmp_path / "o")],
        env={**env, "LOG": str(tmp_path / "log")},
    )
    log = tmp_path / "log"
    ok = run([str(FORGE / "test_upstream.sh"), str(work)], env={**env, "LOG": str(log)})
    assert ok.returncode == 0
    assert "test-sqlite" in log.read_text(encoding="utf-8").splitlines()[-1]
    bad = run(
        [str(FORGE / "test_upstream.sh"), str(work)],
        env={**env, "LOG": str(log), "MAKE_EXIT": "2"},
        check=False,
    )
    assert bad.returncode == 2


@needs_macos_forge_bash
def test_the_upstream_tests_get_a_temporary_folder_short_enough_for_a_gpg_agent(
    tmp_path: Path,
) -> None:
    """Tracker #3106: macOS allows a socket path of 104 characters, and gpg refuses a longer one."""
    env, _ = stand_ins(
        tmp_path, make_body='echo x > gitea\ntest -d "$TMPDIR" && echo "$TMPDIR" >> "$LOG"\n'
    )
    log = tmp_path / "log"
    env = {**env, "LOG": str(log), "TMPDIR": str(tmp_path)}
    work = tmp_path / "w"
    run([str(FORGE / "build.sh"), str(work), str(tmp_path / "o")], env=env)
    run([str(FORGE / "test_upstream.sh"), str(work)], env=env)
    given = log.read_text(encoding="utf-8").splitlines()[-1]
    # The longest of upstream's signing tests, under the name macOS resolves /tmp to.
    socket = f"/private{given}/TestInstanceSigningPGP3031199907/001/S.gpg-agent.browser"
    assert len(socket) < 104
    assert not Path(given).exists()


@needs_macos_forge_bash
def test_sign_dry_run_signs_with_the_hardened_runtime_then_notarises(tmp_path: Path) -> None:
    plan = run([str(FORGE / "sign.sh"), str(tmp_path)], env={"DRY_RUN": "1"}).stdout
    lines = [line for line in plan.splitlines() if line.startswith("+")]
    assert "forgejo.unsigned.sha256" in lines[0]
    assert "--options runtime" in lines[1] and "--timestamp" in lines[1]
    assert "--verify" in lines[2]
    assert "entitlements" not in plan
    assert "shasum -a 256" in lines[3]
    assert "ditto" in lines[4] and "--keepParent" not in lines[4] and "notarize.sh" in lines[5]
    refused = run(
        [str(FORGE / "sign.sh"), str(tmp_path)], env={"MAC_SIGN_IDENTITY": ""}, check=False
    )
    assert refused.returncode != 0


# ---- the LaunchDaemons ----------------------------------------------------------------------------


def install(tmp_path: Path, *extra: str) -> subprocess.CompletedProcess[str]:
    return run(
        [
            str(FORGE / "install_daemons.sh"),
            "--bin", "/usr/local/libexec/ragon/forgejo",
            "--data", "/var/lib/ragon/forge",
            "--backups", "/var/lib/ragon/forge-backups",
            "--log", "/var/log/ragon",
            *extra,
        ],
        check=False,
    )  # fmt: skip


@needs_macos_forge_bash
def test_the_daemons_render_to_valid_plists_with_every_placeholder_filled(tmp_path: Path) -> None:
    done = install(tmp_path, "--root", str(tmp_path), "--dry-run")
    assert done.returncode == 0, done.stderr
    folder = tmp_path / "Library" / "LaunchDaemons"
    forge = plistlib.loads((folder / "ai.dreamference.ragon-forge.plist").read_bytes())
    backup = plistlib.loads((folder / "ai.dreamference.ragon-forge-backup.plist").read_bytes())
    for text in (p.read_text(encoding="utf-8") for p in folder.glob("*.plist")):
        assert "@" not in text
    assert forge["UserName"] == backup["UserName"] == "_ragon"  # M1: the role account
    assert forge["KeepAlive"] is True and forge["RunAtLoad"] is True  # C6, the restart rule
    assert forge["HardResourceLimits"]["ResidentSetSize"] == 1 << 30  # the 1 GiB cap
    assert forge["ProgramArguments"][:2] == ["/usr/local/libexec/ragon/forgejo", "web"]
    assert forge["EnvironmentVariables"]["FORGEJO_WORK_DIR"] == "/var/lib/ragon/forge"
    assert backup["StartCalendarInterval"] == {"Hour": 6, "Minute": 30}
    assert backup["ProgramArguments"][0] == "/usr/local/libexec/ragon/backup.sh"
    assert backup["ProgramArguments"][1:] == [
        "/usr/local/libexec/ragon/forgejo", "/var/lib/ragon/forge", "/var/lib/ragon/forge-backups",
    ]  # fmt: skip


@needs_macos_forge_bash
def test_the_installer_without_a_root_only_prints_and_refuses_bad_paths(tmp_path: Path) -> None:
    done = install(tmp_path, "--dry-run")
    assert "launchctl bootstrap system" in done.stdout and done.returncode == 0
    bad = run(
        [
            str(FORGE / "install_daemons.sh"),
            "--bin",
            "rel",
            "--data",
            "/d",
            "--backups",
            "/b",
            "--log",
            "/l",
        ],
        check=False,
    )
    assert bad.returncode == 2
    evil = run(
        [
            str(FORGE / "install_daemons.sh"),
            "--bin",
            "/x</string>",
            "--data",
            "/d",
            "--backups",
            "/b",
            "--log",
            "/l",
        ],
        check=False,
    )
    assert evil.returncode == 2
    dotdot = install(tmp_path, "--root", f"{tmp_path}/../escape", "--dry-run")
    assert dotdot.returncode == 2
    dotdot_bin = run(
        [
            str(FORGE / "install_daemons.sh"),
            "--bin",
            "/usr/local/../etc/forgejo",
            "--data",
            "/d",
            "--backups",
            "/b",
            "--log",
            "/l",
        ],
        check=False,
    )
    assert dotdot_bin.returncode == 2
    victim = tmp_path / "victim"
    victim.write_text("keep\n")
    folder = tmp_path / "Library" / "LaunchDaemons"
    folder.mkdir(parents=True)
    (folder / "ai.dreamference.ragon-forge.plist").symlink_to(victim)
    sym = install(tmp_path, "--root", str(tmp_path), "--dry-run")
    assert sym.returncode == 2 and victim.read_text() == "keep\n"


# ---- the backup --------------------------------------------------------------------------------

needs_sqlite3 = pytest.mark.skipif(shutil.which("sqlite3") is None, reason="needs sqlite3")


def backup_stand_in(tmp_path: Path, dump_exit: int = 0) -> tuple[Path, Path, Path]:
    binary = tmp_path / "forgejo"
    binary.write_text(
        '#!/bin/sh\nwhile [ $# -gt 0 ]; do [ "$1" = --file ] && f="$2"; shift; done\n'
        f'[ {dump_exit} -eq 0 ] && echo dump > "$f"\nexit {dump_exit}\n',
        encoding="utf-8",
    )
    binary.chmod(0o755)
    data = tmp_path / "data"
    (data / "data").mkdir(parents=True)
    with sqlite3.connect(data / "data" / "forgejo.db") as db:
        db.execute("create table user (id integer, lower_name text)")
        db.execute("create table repository (owner_id integer, lower_name text, status integer)")
        db.execute("create table repo (name text)")
        db.execute("insert into repo values ('one')")
    return binary, data, tmp_path / "backups"


@needs_macos_forge_bash
@needs_sqlite3
def test_the_backup_writes_a_set_with_a_consistent_snapshot_and_keeps_three(tmp_path: Path) -> None:
    binary, data, dest = backup_stand_in(tmp_path)
    sets = []
    for stamp in ("20260101T000000Z", "20260102T000000Z", "20260103T000000Z", "20260104T000000Z"):
        (dest / f"forge-{stamp}").mkdir(parents=True, exist_ok=True)
        (dest / f"forge-{stamp}" / "dump.zip").touch()
        sets.append(stamp)
    (dest / "unrelated").mkdir()
    run([str(FORGE / "backup.sh"), str(binary), str(data), str(dest)])
    kept = sorted(p.name for p in dest.iterdir())
    assert "unrelated" in kept and not any(n.startswith(".") for n in kept)
    sets_left = [n for n in kept if n.startswith("forge-")]
    assert len(sets_left) == 3 and "forge-20260101T000000Z" not in sets_left
    newest = dest / sets_left[-1]
    assert (newest / "dump.tar.gz").read_text(encoding="utf-8") == "dump\n"
    with sqlite3.connect(newest / "forgejo.db") as snapshot:
        assert snapshot.execute("select name from repo").fetchall() == [("one",)]
    assert oct(newest.stat().st_mode & 0o777) == "0o700"


@needs_macos_forge_bash
@needs_sqlite3
def test_macos_nightly_forge_set_restores_every_ref(tmp_path, monkeypatch, capsys):
    from test_forge_backup import _build_repositories

    from dreamference.forge.forge_backup import ForgeBackup

    binary, data, dest = backup_stand_in(tmp_path)
    with sqlite3.connect(data / "data" / "forgejo.db") as db:
        db.execute("insert into user values (1, 'owner')")
        db.execute("insert into repository values (1, 'demo', 0)")
    monkeypatch.setattr(forge_settings.ForgeSettings, "data_dir", classmethod(lambda cls: data))
    monkeypatch.setattr(ForgeBackup, "local_dir", classmethod(lambda cls: dest))
    repos, commit = _build_repositories(tmp_path)
    run(["git", "-C", str(repos / "owner/demo.git"), "tag", "checkpoint", commit])
    dump = tmp_path / "dump.tar.gz"
    with tarfile.open(dump, "w:gz") as archive:
        archive.add(repos, arcname="repos")
        for name, contents in (
            ("forgejo-db.sql", b"CREATE TABLE repo (name TEXT);"),
            ("custom/conf/app.ini", b"[server]\n"),
        ):
            member = tarfile.TarInfo(name)
            member.size = len(contents)
            archive.addfile(member, io.BytesIO(contents))
    binary.write_text(
        '#!/bin/sh\nwhile [ "$1" != --file ]; do shift; done\ncp "$FIXTURE_DUMP" "$2"\n',
        encoding="utf-8",
    )
    run(
        [str(FORGE / "backup.sh"), str(binary), str(data), str(dest)],
        env={"FIXTURE_DUMP": str(dump)},
    )

    assert ForgeBackup.check() == 0
    assert "2 refs in 1 repositories match" in capsys.readouterr().out
    folder = ForgeBackup.latest()
    assert folder is not None
    assert json.loads((folder / "manifest.json").read_text())["refs"] == {
        "owner/demo": {"refs/heads/main": commit, "refs/tags/checkpoint": commit}
    }


def test_the_restore_check_discovers_the_installed_macos_backup_directory(tmp_path, monkeypatch):
    from dreamference.forge import forge_backup

    dest = tmp_path / "nightly"
    newest = dest / "forge-20260203-040506"
    newest.mkdir(parents=True)
    # The manifest is the last thing a backup writes; the later set, without one, broke off.
    (newest / "manifest.json").write_text("{}", encoding="utf-8")
    (dest / "forge-20260205-040506").mkdir()
    (dest / "forge-20260204T040506Z").mkdir()
    daemon = tmp_path / "backup.plist"
    daemon.write_bytes(
        plistlib.dumps({"ProgramArguments": ["backup.sh", "forgejo", str(tmp_path), str(dest)]})
    )
    monkeypatch.setattr(forge_backup, "system", lambda: "Darwin")
    monkeypatch.setattr(forge_backup, "MAC_BACKUP_DAEMON", daemon)
    assert forge_backup.ForgeBackup.latest() == newest


@needs_macos_forge_bash
def test_a_failed_dump_leaves_no_set(tmp_path: Path) -> None:
    binary, data, dest = backup_stand_in(tmp_path, dump_exit=1)
    result = run([str(FORGE / "backup.sh"), str(binary), str(data), str(dest)], check=False)
    assert result.returncode != 0
    assert list(dest.iterdir()) == []


@needs_macos_forge_bash
def test_the_backup_dry_run_changes_nothing(tmp_path: Path) -> None:
    binary, data, dest = backup_stand_in(tmp_path)
    plan = run(
        [str(FORGE / "backup.sh"), str(binary), str(data), str(dest)], env={"DRY_RUN": "1"}
    ).stdout
    assert "dump" in plan and ".backup" in plan
    assert not dest.exists()


# ---- the workflow ---------------------------------------------------------------------------------


def workflow() -> dict[str, object]:
    data = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
    assert isinstance(data, dict)
    return data


def test_the_workflow_never_runs_on_a_pull_request() -> None:
    triggers = workflow()[True]  # type: ignore[index]
    assert set(triggers) == {"workflow_dispatch", "workflow_call"}


def forge_job(name: str) -> dict[str, object]:
    return workflow()["jobs"][name]  # type: ignore[index, no-any-return]


def job_steps(name: str) -> list[dict[str, object]]:
    return list(forge_job(name)["steps"])  # type: ignore[call-overload]


def step_names(name: str) -> list[str]:
    return [str(s.get("name") or str(s.get("uses", "")).split("@")[0]) for s in job_steps(name)]


def test_the_workflow_builds_twice_tests_then_signs_in_order() -> None:
    assert forge_job("build")["runs-on"] == "macos-15"
    names = step_names("build")
    order = ["Build", "Build again", "Reproducible", "Upstream tests", "Daemon files",
             "Sum of the unsigned build", "actions/upload-artifact"]  # fmt: skip
    positions = [names.index(n) for n in order]
    assert positions == sorted(positions)
    runs = {s["name"]: s["run"] for s in job_steps("build") if "run" in s and "name" in s}
    assert "build.sh" in runs["Build"] and "test_upstream.sh" in runs["Upstream tests"]
    assert "reproduce.sh" in runs["Reproducible"]
    assert "plutil -lint" in runs["Daemon files"]
    signing = step_names("sign")
    order = ["actions/download-artifact", "The checked build, by its sum", "Apple signing",
             "Import the signing identity", "Sign and notarise", "Remove the signing identity",
             "actions/upload-artifact"]  # fmt: skip
    positions = [signing.index(n) for n in order]
    assert positions == sorted(positions)
    assert signing[-1] == "actions/upload-artifact"
    assert "sign.sh" in next(
        str(s["run"]) for s in job_steps("sign") if s.get("name") == "Sign and notarise"
    )


def test_the_workflow_runs_the_conformance_suite_on_the_built_forge_after_the_smoke() -> None:
    assert "Smoke: boot the built forgejo" in step_names("build")
    assert forge_job("conformance")["needs"] == "build"
    job = forge_job("conformance")
    assert "if" not in job and "continue-on-error" not in job
    steps = job_steps("conformance")
    step = steps[-1]
    assert step["name"] == "Conformance: the built forge on ports 3200 and 2222"
    assert "if" not in step and "continue-on-error" not in step
    lines = [line.strip() for line in str(step["run"]).splitlines()]
    assert lines[0] == "set -euo pipefail"
    assert any("--manifest-path forge/windows/ragon-forge/Cargo.toml" in line for line in lines)
    assert any('"$RUNNER_TEMP/forge-a-out/forgejo"' in line for line in lines)
    # The driver sets RAGON_SIDECAR_LIVE, stops the forge and fails on a skipped or missing case
    # (tests/test_forge_sidecar_live.py).
    assert lines[-1].endswith(
        'tests/forge_sidecar_live.py --stage "$stage" --platform macos --http 3200 --ssh 2222'
    )


def test_the_job_that_installs_test_dependencies_has_no_way_to_sign() -> None:
    """Tracker #2851: what pip installs for the conformance run must not reach the signing."""
    jobs = workflow()["jobs"]  # type: ignore[index]
    for name, job in jobs.items():
        text = yaml.safe_dump(job)
        if name != "sign":
            assert "environment" not in job, name
            assert "secrets." not in text, name
        else:
            assert not re.search(r"\b(pip|cargo|python3?)\b", text)
    assert jobs["sign"]["needs"] == ["build", "conformance"]
    # Signing waits for a green run: no status function lets the job run past a failed one.
    assert "if" not in jobs["sign"]


def test_the_signing_job_takes_only_the_checked_build(tmp_path: Path) -> None:
    sum_of = "${{ needs.build.outputs.sha256 }}"
    assert forge_job("build")["outputs"] == {"sha256": "${{ steps.sum.outputs.sha256 }}"}
    for name in ("conformance", "sign"):
        steps = job_steps(name)
        download = next(
            i for i, s in enumerate(steps) if "download-artifact" in str(s.get("uses", ""))
        )
        check = steps[download + 1]
        assert check["name"] == "The checked build, by its sum"
        assert check["env"] == {"BUILT_SHA256": sum_of}
        assert "if" not in check and "continue-on-error" not in check
        assert steps[download]["with"]["name"] == "forge-unsigned-aarch64-apple-darwin"  # type: ignore[index]
    if sys.platform == "win32" or not shutil.which("shasum"):
        return
    out = tmp_path / "forge-a-out"
    out.mkdir()
    (out / "forgejo").write_bytes(b"checked")
    built = hashlib.sha256(b"checked").hexdigest()
    (out / "forgejo.sha256").write_text(f"{built}  forgejo\n", encoding="utf-8")
    for name in ("conformance", "sign"):
        block = str(
            next(s for s in job_steps(name) if s.get("name") == "The checked build, by its sum")[
                "run"
            ]
        )
        env = {"RUNNER_TEMP": str(tmp_path), "BUILT_SHA256": built}
        run(["bash", "-c", block], env=env)
        for wrong in ("0" * 64, ""):
            refused = run(["bash", "-c", block], env={**env, "BUILT_SHA256": wrong}, check=False)
            assert refused.returncode != 0, (name, wrong)
        # A swapped binary whose own manifest agrees with it is refused all the same.
        (out / "forgejo").write_bytes(b"swapped")
        other = hashlib.sha256(b"swapped").hexdigest()
        (out / "forgejo.sha256").write_text(f"{other}  forgejo\n", encoding="utf-8")
        assert run(["bash", "-c", block], env=env, check=False).returncode != 0, name
        (out / "forgejo").write_bytes(b"checked")
        (out / "forgejo.sha256").write_text(f"{built}  forgejo\n", encoding="utf-8")


def test_the_workflow_signs_only_when_the_gate_says_so_and_cleans_up() -> None:
    job = forge_job("sign")
    gated = {s["name"]: s["if"] for s in job_steps("sign") if "if" in s}
    assert gated["Import the signing identity"] == "${{ steps.apple.outputs.sign == 'true' }}"
    assert gated["Sign and notarise"] == "${{ steps.apple.outputs.sign == 'true' }}"
    assert (
        gated["Remove the signing identity"]
        == "${{ always() && steps.apple.outputs.sign == 'true' }}"
    )
    assert job["environment"] == "${{ inputs.sign && 'release' || '' }}"
    assert workflow()["permissions"] == {"contents": "read"}  # type: ignore[comparison-overlap]
    called = workflow()[True]["workflow_call"]["outputs"]["signed"]["value"]  # type: ignore[index]
    assert called == "${{ jobs.sign.outputs.signed }}"
    assert job["outputs"] == {"signed": "${{ steps.apple.outputs.sign }}"}


@pytest.mark.skipif(
    sys.platform == "win32", reason="macOS forge workflow run: blocks are validated with bash -n"
)
def test_the_workflow_run_blocks_parse_and_its_scripts_exist() -> None:
    jobs = workflow()["jobs"]  # type: ignore[index]
    for step in (step for job in jobs.values() for step in job["steps"]):
        if "run" in step:
            run(["bash", "-n", "-c", step["run"]])
    for path in set(
        re.findall(r"scripts/macos/[\w/.]+\.(?:sh|pin)", WORKFLOW.read_text(encoding="utf-8"))
    ):
        assert (ROOT / path).exists(), path


@needs_macos_forge_bash
def test_published_digest_matches_signed_bytes(tmp_path: Path) -> None:
    scripts = tmp_path / "macos" / "forge"
    scripts.mkdir(parents=True)
    for name in ("sign.sh", "common.sh", "forge.pin"):
        shutil.copy2(FORGE / name, scripts / name)
    out = tmp_path / "output"
    out.mkdir()
    artifact = out / "forgejo"
    artifact.write_bytes(b"unsigned")
    digest = out / "forgejo.sha256"
    digest.write_text(
        hashlib.sha256(artifact.read_bytes()).hexdigest() + "  forgejo\n", encoding="utf-8"
    )
    for path, body in (
        (
            tmp_path / "codesign",
            'if [ "$1" = --force ]; then for path do :; done; printf signed >> "$path"; fi',
        ),
        (tmp_path / "ditto", 'for path do :; done; printf zip > "$path"'),
        (scripts.parent / "notarize.sh", "exit 0"),
    ):
        path.write_text("#!/bin/sh\n" + body + "\n", encoding="utf-8")
        path.chmod(0o755)
    run(
        [str(scripts / "sign.sh"), str(out)],
        env={
            "PATH": str(tmp_path) + os.pathsep + os.environ["PATH"],
            "MAC_SIGN_KEYCHAIN": "fixture",
            "MAC_SIGN_IDENTITY": "fixture",
            "APPLE_TEAM_ID": "fixture",
        },
    )
    assert artifact.read_bytes() == b"unsignedsigned"
    assert digest.read_text(encoding="utf-8").split() == [
        hashlib.sha256(artifact.read_bytes()).hexdigest(),
        "forgejo",
    ]


@needs_macos_forge_bash
@needs_sqlite3
def test_retention_ignores_unrelated_prefixed_entries(tmp_path: Path) -> None:
    binary, data, dest = backup_stand_in(tmp_path)
    dest.mkdir()
    names = (
        "forge-not-a-backup",
        "forge-20260101T000000Z.old",
        "forge-20260104T000000Z",
        "forge-20260230T000000Z",
    )
    for name in names:
        (dest / name).mkdir()
    (dest / names[-1] / "dump.zip").touch()
    (dest / "forge-20260103T000000Z").write_text("ordinary file", encoding="utf-8")
    (dest / "forge-20260102T000000Z").symlink_to(dest / names[0], target_is_directory=True)
    run([str(FORGE / "backup.sh"), str(binary), str(data), str(dest)], env={"KEEP": "1"})
    assert all((dest / name).is_dir() for name in names)
    assert (dest / "forge-20260103T000000Z").read_text(encoding="utf-8") == "ordinary file"
    assert (dest / "forge-20260102T000000Z").is_symlink()
    assert len(list(dest.glob("forge-*/dump.zip"))) == 1
    assert len(list(dest.glob("forge-*/dump.tar.gz"))) == 1


@needs_macos_forge_bash
@needs_sqlite3
def test_repeated_timestamp_preserves_the_published_set(tmp_path: Path) -> None:
    binary, data, dest = backup_stand_in(tmp_path)
    clock = tmp_path / "date"
    clock.write_text("#!/bin/sh\necho 20260203-040506\n", encoding="utf-8")
    clock.chmod(0o755)
    env = {"PATH": str(tmp_path) + os.pathsep + os.environ["PATH"]}
    args = [str(FORGE / "backup.sh"), str(binary), str(data), str(dest)]
    run(args, env=env)
    published = dest / "forge-20260203-040506"
    expected = {p.name: p.read_bytes() for p in published.iterdir()}
    assert run(args, env=env, check=False).returncode != 0
    assert list(dest.iterdir()) == [published]
    assert {p.name: p.read_bytes() for p in published.iterdir()} == expected


@needs_macos_forge_bash
@needs_sqlite3
def test_simultaneous_publication_never_nests_or_replaces(tmp_path: Path) -> None:
    binary, data, dest = backup_stand_in(tmp_path)
    clock = tmp_path / "date"
    clock.write_text("#!/bin/sh\necho 20260203-040506\n", encoding="utf-8")
    clock.chmod(0o755)
    published = dest / "forge-20260203-040506"
    move = tmp_path / "mv"
    move.write_text(
        '#!/bin/sh\nmkdir "$PUBLISHED" && echo first > "$PUBLISHED/first"\nexec "$REAL_MV" "$@"\n',
        encoding="utf-8",
    )
    move.chmod(0o755)
    env = {
        "PATH": str(tmp_path) + os.pathsep + os.environ["PATH"],
        "PUBLISHED": str(published),
        "REAL_MV": str(shutil.which("mv")),
    }
    result = run(
        [str(FORGE / "backup.sh"), str(binary), str(data), str(dest)], env=env, check=False
    )
    assert result.returncode != 0
    assert [p.name for p in published.iterdir()] == ["first"]
    assert list(dest.iterdir()) == [published]


def _sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


@pytest.fixture
def forge_signing(tmp_path: Path) -> tuple[list[str], Path, dict[str, str]]:
    """Run the signing script twice with tools that give each signature distinct bytes."""
    tree = tmp_path / "tree"
    shutil.copytree(FORGE, tree / "forge")
    (tree / "notarize.sh").write_text(
        '#!/usr/bin/env bash\nexit "${NOTARY_EXIT:-0}"\n', encoding="utf-8"
    )
    (tree / "notarize.sh").chmod(0o755)
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    (bin_dir / "codesign").write_text(
        '#!/usr/bin/env bash\nfor last; do :; done\n[[ "$1" == "--verify" ]] || printf SIGNATURE >> "$last"\n',
        encoding="utf-8",
    )
    (bin_dir / "ditto").write_text(
        '#!/usr/bin/env bash\ncp "${@: -2:1}" "${@: -1}"\n', encoding="utf-8"
    )
    for tool in bin_dir.iterdir():
        tool.chmod(0o755)
    out = tmp_path / "out"
    out.mkdir()
    (out / "forgejo").write_bytes(b"unsigned-binary")
    unsigned = _sha(out / "forgejo")
    (out / "forgejo.sha256").write_text(f"{unsigned}  forgejo\n", encoding="utf-8")
    env = {
        "PATH": f"{bin_dir}:{os.environ['PATH']}",
        "MAC_SIGN_IDENTITY": "id",
        "MAC_SIGN_KEYCHAIN": "kc",
        "APPLE_TEAM_ID": "TEAM",
    }
    return [str(tree / "forge" / "sign.sh"), str(out)], out, env


@needs_macos_forge_bash
@pytest.mark.parametrize("first_notary_exit", [0, 9])
def test_sign_retry_keeps_build_sum_and_refreshes_shipped_sum(
    forge_signing: tuple[list[str], Path, dict[str, str]], first_notary_exit: int
) -> None:
    command, out, env = forge_signing
    manifest = out / "forgejo.sha256"
    build_sum = manifest.read_bytes()
    first = run(command, env={**env, "NOTARY_EXIT": str(first_notary_exit)}, check=False)
    assert first.returncode == first_notary_exit
    first_sum = manifest.read_bytes()
    assert first_sum == f"{_sha(out / 'forgejo')}  forgejo\n".encode() != build_sum
    assert (out / "forgejo.unsigned.sha256").read_bytes() == build_sum

    run(command, env=env)
    assert (out / "forgejo.unsigned.sha256").read_bytes() == build_sum
    assert manifest.read_bytes() == f"{_sha(out / 'forgejo')}  forgejo\n".encode() != first_sum
    assert (out / "forgejo.zip").read_bytes() == (out / "forgejo").read_bytes()


@needs_macos_forge_bash
@pytest.mark.parametrize("name", ["forgejo.sha256", "forgejo.unsigned.sha256"])
def test_sign_refuses_linked_checksums(
    forge_signing: tuple[list[str], Path, dict[str, str]], name: str
) -> None:
    command, out, env = forge_signing
    external = out.parent / "other-sum"
    original = (out / "forgejo.sha256").read_bytes()
    external.write_bytes(original)
    target = out / name
    target.unlink(missing_ok=True)
    target.symlink_to(external)

    assert run(command, env=env, check=False).returncode != 0
    assert target.is_symlink() and external.read_bytes() == original
    assert (out / "forgejo").read_bytes() == b"unsigned-binary"
    assert not (out / "forgejo.zip").exists()


@needs_macos_forge_bash
def test_sign_refuses_linked_binary(forge_signing: tuple[list[str], Path, dict[str, str]]) -> None:
    command, out, env = forge_signing
    binary = out / "forgejo"
    external = out.parent / "other-binary"
    binary.rename(external)
    binary.symlink_to(external)
    assert run(command, env=env, check=False).returncode != 0
    assert binary.is_symlink() and external.read_bytes() == b"unsigned-binary"
    assert not (out / "forgejo.unsigned.sha256").exists()
    assert not (out / "forgejo.zip").exists()


@needs_macos_forge_bash
@pytest.mark.parametrize("name", ["forgejo.sha256", "forgejo.unsigned.sha256"])
def test_sign_refuses_checksum_directories(
    forge_signing: tuple[list[str], Path, dict[str, str]], name: str
) -> None:
    command, out, env = forge_signing
    target = out / name
    target.unlink(missing_ok=True)
    target.mkdir()
    assert run(command, env=env, check=False).returncode != 0
    assert target.is_dir() and not list(target.iterdir())
    assert (out / "forgejo").read_bytes() == b"unsigned-binary"
    assert not (out / "forgejo.zip").exists()


@needs_macos_forge_bash
@pytest.mark.parametrize(
    "contents", [b"", b"0" * 64 + b"  forgejo\n", b"x" * 8192], ids=["empty", "stale", "oversized"]
)
def test_sign_refuses_invalid_build_sum(
    forge_signing: tuple[list[str], Path, dict[str, str]], contents: bytes
) -> None:
    command, out, env = forge_signing
    (out / "forgejo.sha256").write_bytes(contents)
    assert run(command, env=env, check=False).returncode != 0
    assert (out / "forgejo.sha256").read_bytes() == contents
    assert (out / "forgejo").read_bytes() == b"unsigned-binary"
    assert not (out / "forgejo.unsigned.sha256").exists()
    assert not (out / "forgejo.zip").exists()


@needs_macos_forge_bash
def test_failed_signed_sum_verification_keeps_previous_manifest(
    forge_signing: tuple[list[str], Path, dict[str, str]],
) -> None:
    command, out, env = forge_signing
    manifest = out / "forgejo.sha256"
    build_sum = manifest.read_bytes()
    run(command, env=env)
    previous = manifest.read_bytes()
    previous_binary = (out / "forgejo").read_bytes()
    previous_zip = (out / "forgejo.zip").read_bytes()

    checksum_tool = out.parent / "bin" / "shasum"
    checksum_tool.write_text(
        '#!/usr/bin/env bash\n[[ "$3" != "-c" ]] || exit 12\nexec "$REAL_SHASUM" "$@"\n',
        encoding="utf-8",
    )
    checksum_tool.chmod(0o755)
    real_shasum = shutil.which("shasum")
    assert real_shasum is not None
    refused = run(command, env={**env, "REAL_SHASUM": real_shasum}, check=False)
    assert refused.returncode == 12
    assert manifest.read_bytes() == previous
    assert (out / "forgejo").read_bytes() == previous_binary
    assert (out / "forgejo.zip").read_bytes() == previous_zip
    assert (out / "forgejo.unsigned.sha256").read_bytes() == build_sum
    assert not list(out.glob(".forge-sign.*"))


@needs_macos_forge_bash
def test_the_backup_runs_with_only_itself_beside_the_binary(tmp_path: Path) -> None:
    # The daemon runs backup.sh from the folder of the installed binary (docs/dev/macos-forge.md):
    # the pin and common.sh are not installed there, so the script must not source them.
    shutil.copy2(FORGE / "backup.sh", tmp_path / "backup.sh")
    result = run(
        [str(tmp_path / "backup.sh"), "forgejo", str(tmp_path / "d"), str(tmp_path / "b")],
        env={"DRY_RUN": "1"},
        check=False,
    )
    assert result.returncode == 0, result.stderr
    assert "publish" in result.stdout


STAND_IN_FORGE = """#!{python}
import http.server, re, sys

if "web" != sys.argv[1]:
    print("token") if "generate-access-token" in sys.argv else None
    sys.exit(0)
config = open(sys.argv[sys.argv.index("--config") + 1]).read()
port = int(re.search(r"HTTP_PORT = (\\d+)", config).group(1))


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        answers = {{"/api/healthz": '{{"status": "pass"}}', "/api/v1/version": {answer!r}}}
        self.send_response(200 if self.path in answers else 418)
        self.end_headers()
        self.wfile.write(answers.get(self.path, "").encode())


http.server.HTTPServer(("127.0.0.1", port), Handler).serve_forever()
"""


@needs_macos_forge_bash
@pytest.mark.parametrize(
    ("version", "ok"),
    [
        ("15.0.11+gitea-1.22.0", True),
        ("15.0.11", False),
        ("15.0.11+gitea-1.21.0", False),
        ("15.0.11+gitea-1.22.01", False),
        ("15.0.110+gitea-1.22.0", False),
        ("115.0.11+gitea-1.22.0", False),
    ],
)
def test_smoke_refuses_a_program_that_reports_another_version(
    tmp_path: Path, version: str, ok: bool
) -> None:
    program = tmp_path / "forgejo"
    answer = json.dumps({"version": version})
    program.write_text(
        STAND_IN_FORGE.format(python=sys.executable, answer=answer), encoding="utf-8"
    )
    program.chmod(0o755)
    done = run([str(FORGE / "smoke.sh"), str(program)], env=pin(tmp_path / "pin"), check=False)
    refusal = f"::error::the API reports {answer}, not 15.0.11+gitea-1.22.0"
    # The stand-in answers nothing past the version: an accepted one fails at the next request.
    assert done.returncode != 0
    assert (refusal not in done.stdout) is ok, done.stdout + done.stderr
    assert ("418" in done.stderr) is ok, done.stdout + done.stderr


def test_every_platforms_pin_gives_the_version_the_nodes_report() -> None:
    mac = dict(
        line.split("=", 1)
        for line in (FORGE / "forge.pin").read_text(encoding="utf-8").splitlines()
        if line and not line.startswith("#")
    )
    reported = f"{mac['FORGE_TAG'].removeprefix('v')}+gitea-{mac['FORGE_GITEA_VERSION']}"
    # What the Linux container and the Windows build report: the conformance cases they pass.
    cases = (ROOT / "tests/data/sidecar_conformance/cases.json").read_text(encoding="utf-8")
    assert reported == sidecar_conformance.FORGE_VERSION
    assert f'"info.version": "{reported}"' in cases
    windows = (ROOT / "forge/windows/forgejo/forge.pin").read_text(encoding="utf-8")
    assert f"FORGE_TAG={mac['FORGE_TAG']}\n" in windows
    image = forge_settings.FORGE_IMAGE.split(":", 1)[1].split("-", 1)[0]
    assert mac["FORGE_TAG"] == f"v{image}"


@needs_macos_forge_bash
def test_a_plist_that_fails_the_lint_does_not_replace_the_installed_one(tmp_path: Path) -> None:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    plutil = bin_dir / "plutil"
    plutil.write_text("#!/bin/sh\nexit 1\n")
    plutil.chmod(0o755)
    live = tmp_path / "Library" / "LaunchDaemons" / "ai.dreamference.ragon-forge.plist"
    live.parent.mkdir(parents=True)
    live.write_text("GOOD LIVE PLIST")
    done = run(
        [
            str(FORGE / "install_daemons.sh"),
            "--bin", "/usr/local/libexec/ragon/forgejo",
            "--data", "/var/lib/ragon/forge",
            "--backups", "/var/lib/ragon/forge-backups",
            "--log", "/var/log/ragon",
            "--root", str(tmp_path),
            "--dry-run",
        ],
        env={"PATH": f"{bin_dir}:{os.environ['PATH']}"},
        check=False,
    )  # fmt: skip
    assert done.returncode != 0
    assert live.read_text() == "GOOD LIVE PLIST"
    assert [p.name for p in live.parent.iterdir()] == [live.name]
