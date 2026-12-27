"""The documented install and tool commands, executed for real (audit row 55, "Docs").

`test_docs_commands.py` and `test_terminal_commands_doc.py` read command names as text; the
`ragon ...` lines are run against the launcher by `test_docs_commands_run.py`. This file runs
what those leave alone, with no stand-in (the README counts as a page of the docs):

* every `install.sh ... | bash -s -- ARGS` line in docs/: the real `install.sh` parses ARGS (a
  trailing `--help` stops it before any change), so a flag the page shows but the installer
  does not know fails here;
* every `releases/latest/download/<asset>` link in docs/: the asset must be one the release
  build really stages (`cp X dist/` in release-build.yml, plus what `scripts/fit_embed.py`
  writes), and the documented `sh fit.sh` is run from the built asset;
* every `python3|.venv/bin/python <script>.py ARGS` line in docs/: the script runs `--help`
  and each flag the page shows is in its usage.
"""

import json
import os
import re
import shlex
import subprocess
import sys
from pathlib import Path, PureWindowsPath

import pytest

ROOT = Path(__file__).resolve().parents[1]
DOCS = ROOT / "docs"
README = ROOT / "README.md"
DOWNLOAD = "releases/latest/download/"


def _doc_lines():
    """(path, line) for every non-comment line of a fenced code block in README.md and under docs/."""
    for md in [README, *sorted(DOCS.rglob("*.md"))]:
        in_fence = False
        for raw in md.read_text(encoding="utf-8").splitlines():
            if raw.lstrip().startswith("```"):
                in_fence = not in_fence
                continue
            if in_fence and raw.strip() and not raw.lstrip().startswith("#"):
                yield Path(os.path.relpath(md, ROOT)), raw.strip().lstrip("$ ").strip()


def _install_lines():
    out = []
    for path, line in _doc_lines():
        m = re.search(r"download/install\.sh \| (.*?)\bbash(?: -s --(.*))?$", line)
        if m:
            env = dict(p.split("=", 1) for p in shlex.split(m.group(1)) if "=" in p)
            out.append((path.as_posix(), line, env, shlex.split(m.group(2) or "")))
    return out


def _script_lines():
    out = []
    for path, line in _doc_lines():
        m = re.match(r"(?:python3?|\.venv/bin/python) ((?:scripts|tests)/[\w./-]+\.py)(.*)$", line)
        if m:
            out.append((path.as_posix(), line, m.group(1), shlex.split(m.group(2).split(" #")[0])))
    return out


def test_page_names_are_the_same_on_windows(monkeypatch):
    # The paths a Windows checkout yields: str() of one has backslashes (#2618).
    monkeypatch.setitem(globals(), "Path", PureWindowsPath)
    for found in (_install_lines(), _script_lines()):
        assert found
        assert not [page for page, *_rest in found if "\\" in page]


def _clean_env(tmp_path, extra=None):
    env = {"PATH": os.environ["PATH"], "HOME": str(tmp_path), "LANG": "C"}
    env.update(extra or {})
    return env


def test_the_docs_show_install_commands():
    # A parser that matches nothing would make the checks below pass on nothing.
    assert len(_install_lines()) >= 6
    assert len(_script_lines()) >= 8
    # The README sends the reader to the install page for the command.
    assert "docs/get-started/installation.md" in {page for page, *_rest in _install_lines()}


def test_a_wrong_install_flag_in_the_docs_is_caught(tmp_path, monkeypatch, real_bash):
    copy = tmp_path / "updating.md"
    text = (DOCS / "get-started" / "updating.md").read_text(encoding="utf-8")
    assert "bash -s -- --role node\n" in text
    copy.write_text(text.replace("--role node\n", "--role node --no-such-flag\n"), encoding="utf-8")
    monkeypatch.setattr(sys.modules[__name__], "README", copy)
    (wrong,) = (item for item in _install_lines() if "--no-such-flag" in item[3])
    with pytest.raises(AssertionError, match="no-such-flag"):
        test_documented_install_line_is_accepted_by_install_sh(tmp_path, *wrong, real_bash)


@pytest.mark.parametrize(
    "page,line,env,args",
    _install_lines(),
    ids=lambda v: v if isinstance(v, str) and len(v) < 60 else None,
)
def test_documented_install_line_is_accepted_by_install_sh(
    tmp_path, page, line, env, args, real_bash
):
    proc = subprocess.run(
        [real_bash, str(ROOT / "install.sh"), *args, "--help"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=60,
        cwd=tmp_path,
        env=_clean_env(tmp_path, env),
        stdin=subprocess.DEVNULL,
    )
    assert proc.returncode == 0, (
        f"{page}: `{line}` -> install.sh {' '.join(args)}: {proc.stderr[-300:]}{proc.stdout[-300:]}"
    )
    assert "unknown argument" not in proc.stdout + proc.stderr
    if "--role" in args:
        role = args[args.index("--role") + 1]
        assert re.search(rf"\b{re.escape(role)}\b", proc.stdout + proc.stderr), (
            f"{page}: role {role!r} is not in install.sh's usage"
        )


def _staged_assets():
    wf = (ROOT / ".github/workflows/release-build.yml").read_text(encoding="utf-8")
    return {Path(m.group(1)).name for m in re.finditer(r"^\s*cp (\S+) dist/\s*$", wf, re.M)}


@pytest.fixture(scope="module")
def built_fit(tmp_path_factory):
    out = tmp_path_factory.mktemp("release-assets")
    proc = subprocess.run(
        [
            sys.executable,
            str(ROOT / "scripts/fit_embed.py"),
            "--release",
            "0.0.0",
            "--out",
            str(out),
        ],
        capture_output=True,
        text=True,
        timeout=120,
        cwd=ROOT,
    )
    assert proc.returncode == 0, proc.stderr[-400:]
    return out


def test_every_documented_download_is_an_asset_the_release_build_stages(built_fit):
    staged = _staged_assets() | {p.name for p in built_fit.iterdir()}
    linked = set()
    for _page, line in _doc_lines():
        for m in re.finditer(re.escape(DOWNLOAD) + r"([\w.-]+)", line):
            linked.add(m.group(1))
    assert {"install.sh", "install.ps1", "fit.sh", "fit.ps1"} <= linked
    missing = linked - staged
    assert not missing, f"docs link to assets the release build does not stage: {sorted(missing)}"


def test_documented_fit_sh_runs_from_the_built_asset(built_fit, tmp_path):
    # docs: `curl -fsSL .../fit.sh | sh`
    proc = subprocess.run(
        ["sh", str(built_fit / "fit.sh"), "--json"],
        capture_output=True,
        text=True,
        timeout=60,
        cwd=tmp_path,
        env=_clean_env(tmp_path),
        stdin=subprocess.DEVNULL,
    )
    assert proc.returncode == 0, proc.stderr[-300:]
    answer = json.loads(proc.stdout)
    assert answer["release"] == "0.0.0" and answer["tier"]
    plain = subprocess.run(
        ["sh", str(built_fit / "fit.sh")],
        capture_output=True,
        text=True,
        timeout=60,
        cwd=tmp_path,
        env=_clean_env(tmp_path),
        stdin=subprocess.DEVNULL,
    )
    assert plain.returncode == 0 and plain.stdout.strip()


@pytest.mark.parametrize(
    "page,line,script,args",
    _script_lines(),
    ids=lambda v: v if isinstance(v, str) and len(v) < 60 else None,
)
def test_documented_script_line_runs_and_knows_its_flags(tmp_path, page, line, script, args):
    path = ROOT / script
    assert path.is_file(), f"{page}: `{line}` names {script}, which does not exist"
    sub = [a for a in args[:1] if not a.startswith("-")]
    proc = subprocess.run(
        [sys.executable, str(path), *sub, "--help"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=60,
        cwd=tmp_path,
        env=_clean_env(tmp_path, {"PYTHONPATH": str(ROOT), "PYTHONIOENCODING": "utf-8"}),
        stdin=subprocess.DEVNULL,
    )
    assert proc.returncode == 0, f"{page}: {script} {' '.join(sub)} --help: {proc.stderr[-300:]}"
    usage = proc.stdout + proc.stderr
    for flag in (a.split("=")[0] for a in args if a.startswith("--")):
        assert flag in usage, (
            f"{page}: `{line}` uses {flag}, which {script} {' '.join(sub)} does not list"
        )


def test_the_script_line_checks_read_utf8_help_under_a_non_utf8_locale():
    # Bug #3726: a Windows runner reads pipes as cp1252, the scripts write UTF-8.
    env = {**os.environ, "LC_ALL": "C", "PYTHONUTF8": "0", "PYTHONCOERCECLOCALE": "0"}
    env.pop("PYTHONIOENCODING", None)
    proc = subprocess.run(
        [
            sys.executable,
            "-m",
            "pytest",
            __file__,
            "-q",
            "-k",
            "test_documented_script_line_runs_and_knows_its_flags",
            "-p",
            "no:cacheprovider",
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=600,
        cwd=ROOT,
        env=env,
        stdin=subprocess.DEVNULL,
    )
    assert proc.returncode == 0, proc.stdout[-1500:]
