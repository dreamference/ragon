"""windows.yml's test steps of #6501: no account in a red log, no green for tests that did not run.

The two-account step's script runs here as the workflow calls it. The launcher and Desk steps run as
they stand in the workflow, under PowerShell with a stand-in cargo; without PowerShell only their text
is checked.
"""

from __future__ import annotations

import os
import re
import runpy
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "two_account_results.py"
SHARE = ROOT / "ragon-rs" / "src" / "sandbox_share"
RESULTS = runpy.run_path(str(SCRIPT))
MODULE, TESTS, REASONS = RESULTS["MODULE"], RESULTS["TESTS"], RESULTS["REASONS"]
PWSH = shutil.which("pwsh") or "pwsh"  # with RAGON_REQUIRE_PWSH, as in CI, a missing one fails
needs_pwsh = pytest.mark.skipif(
    sys.platform == "win32"
    or (shutil.which("pwsh") is None and not os.environ.get("RAGON_REQUIRE_PWSH")),
    reason="needs PowerShell on Linux or macOS: a shell script stands in for cargo",
)
STEPS = {"Launcher tests": ("launcher", 12), "Desk sandbox against the built ragon": ("desk", 5)}

USER = "someone"
PASSWORD = "Aa1!0123456789abcdef0123456789abcdef"
SID = "S-1-5-21-1111-2222-3333-1001"
ACCOUNT = "rgalice4711-0"
PROFILE = rf"C:\Users\{USER}\AppData\Local\Temp\ragon-two-accounts-good-4711\p\alice"
SECRETS = (
    USER,
    "Users",
    PASSWORD,
    "Aa1!",
    SID,
    "S-1-5",
    ACCOUNT,
    "rgalice",
    "4711",
    "alice",
    "CodexSandbox",
)


def step(name: str, job: str = "ragon") -> str:
    text = (ROOT / ".github" / "workflows" / "windows.yml").read_text(encoding="utf-8")
    steps = yaml.safe_load(text)["jobs"][job]["steps"]
    return next(s for s in steps if s.get("name") == name)["run"]


@pytest.mark.skipif(sys.platform == "win32", reason="runs the workflow step in a POSIX Bash")
@pytest.mark.xfail(
    strict=True, reason="bug #7018: standalone tests inherit the login data directories"
)
def test_standalone_crates_get_temporary_data_directories(tmp_path):
    runner = tmp_path / "runner temp"
    runner.mkdir()
    home = tmp_path / "profile"
    home.mkdir()
    env = os.environ | {
        "RUNNER_TEMP": str(runner),
        "HOME": str(home),
        "USERPROFILE": str(home),
        "LOCALAPPDATA": str(home / "AppData" / "Local"),
    }
    env.pop("CODEX_HOME", None)
    # Execute the workflow's Bash as written. Observe the environment at the cargo boundary.
    probe = (
        'cargo() { printf "%s|%s|%s\n" "${PWD##*/}" '
        '"${CODEX_HOME:-$HOME/.ragon}" "$LOCALAPPDATA"; }\n'
    )
    done = subprocess.run(
        [
            "bash",
            "--noprofile",
            "--norc",
            "-eo",
            "pipefail",
            "-c",
            probe + step("Test the launcher's standalone crates", job="tools"),
        ],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
        check=True,
    )
    calls = [line.split("|") for line in done.stdout.splitlines()]
    assert [crate for crate, _, _ in calls] == [
        "airgapped",
        "node-locator",
        "skills",
        "model-transfer",
    ]
    for _, codex_home, local_app_data in calls:
        for directory in (Path(codex_home), Path(local_app_data)):
            assert directory.is_relative_to(runner), f"{directory} is outside RUNNER_TEMP"
            assert not directory.exists(), f"{directory} survived the step"


def named(run: str) -> list[str]:
    """The tests a step asks for by name."""
    return re.findall(r'"((?:\w+::)+\w+)"', run)


def cargo_says(failed: dict[str, str]) -> str:
    """What cargo prints: the harness runs each test in a process of its own and repeats its text."""
    said = [f"running {len(TESTS)} tests"]
    said += [f"test {MODULE}{t} ... {'FAILED' if t in failed else 'ok'}" for t in TESTS]
    said += ["", "failures:", ""] if failed else [""]
    for test, panic in failed.items():
        thread = f"thread '{MODULE}{test}' (5856) panicked at"
        said += [
            f"---- {MODULE}{test} stdout ----",
            "",
            rf"{thread} ragon\src\..\test_home.rs:113:5:",
            f"the test failed in its own process ({ACCOUNT}, {PASSWORD})",
            f"test {MODULE}{test} ... FAILED",
            "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 1736 filtered out",
            f"{thread} {panic}",
            "note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace",
            "",
        ]
    counts = f"{len(TESTS) - len(failed)} passed; {len(failed)} failed; 0 ignored; 0 measured"
    said.append(f"test result: {'FAILED' if failed else 'ok'}. {counts}; 1733 filtered out")
    return "\r\n".join(said) + "\r\n"


def printed(said: str, code: int) -> tuple[str, int]:
    done = subprocess.run(
        [sys.executable, str(SCRIPT), str(code)],
        input=said.encode(),
        capture_output=True,
        timeout=60,
        check=False,
    )
    assert not done.stderr
    return done.stdout.decode().replace("\r\n", "\n"), done.returncode


def test_a_credential_mismatch_and_a_refused_profile_are_told_without_the_accounts():
    """Both ways of #6501's review: a dump of both credential records, and the full profile path."""
    record = f'{{"offline":{{"username":"CodexSandboxOffline","password":"{PASSWORD}"}}}}'
    mismatch = (
        "ragon\\src\\sandbox_share\\two_accounts.rs:173:5:\n"
        f"assertion `left == right` failed\n  left: {record!r}\n right: {record!r}"
    )
    refused = (
        "ragon\\src\\sandbox_share\\two_accounts.rs:233:5:\n"
        "assertion `left == right` failed\n"
        rf'  left: (0, ["{PROFILE}\.ragon\secrets.json: Windows lists its profile folder for no account"])'
        "\n right: (1, [])"
    )
    denied = (
        f"C:\\Users\\{USER}\\build\\ragon\\src\\sandbox_share\\two_accounts.rs:43:5:\n"
        f"a step of the test's own preparation failed: {ACCOUNT} {SID} {PASSWORD}: (os error 5)"
    )
    said = cargo_says({TESTS[3]: mismatch, TESTS[2]: refused, TESTS[0]: denied})
    assert PASSWORD in said and PROFILE in said
    out, code = printed(said, 101)
    assert code == 101
    assert out.splitlines() == [
        f"{TESTS[0]}: FAILED: two_accounts.rs:43; a step of the test's own preparation failed; Windows error 5",
        f"{TESTS[1]}: passed",
        f"{TESTS[2]}: FAILED: two_accounts.rs:233; Windows lists its profile folder for no account",
        f"{TESTS[3]}: FAILED: two_accounts.rs:173",
    ]
    assert not [secret for secret in SECRETS if secret in out]


def test_an_unknown_failure_and_a_failed_build_print_no_line_of_their_text():
    out, code = printed(cargo_says({TESTS[0]: f"C:\\Users\\{USER}\\x.rs:7:1:\n{PASSWORD}"}), 101)
    assert code == 101 and f"{TESTS[0]}: FAILED: outside these tests' sources\n" in out
    assert not [secret for secret in SECRETS if secret in out]
    out, code = printed(f"error[E0425]: cannot find `x`\n --> C:\\Users\\{USER}\\a.rs:1:1\n", 101)
    assert code == 101 and out.endswith("the tests were not built or not started E0425\n")
    assert not [secret for secret in SECRETS if secret in out]


def test_the_two_account_step_is_green_for_exactly_its_four_tests():
    good = cargo_says({})
    assert printed(good, 0) == ("".join(f"{t}: passed\n" for t in TESTS), 0)
    nothing = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured\n"
    assert printed(nothing, 0)[1] == 1
    assert printed(good.replace(f"test {MODULE}{TESTS[1]} ... ok", "", 1), 0)[1] == 1
    for count in ("40 passed; 0 failed; 0 ignored;", "4 passed; 0 failed; 1 ignored;"):
        assert printed(good.replace("4 passed; 0 failed; 0 ignored;", count), 0)[1] == 1
    assert printed(good, 101)[1] == 101  # cargo's own error is never turned into a pass


def test_printed_normalizes_windows_stdout(tmp_path, monkeypatch):
    script = tmp_path / "windows_stdout.py"
    script.write_text(
        "import runpy, sys\n"
        "sys.stdout.reconfigure(newline='\\r\\n')\n"
        f"runpy.run_path({str(SCRIPT)!r}, run_name='__main__')\n",
        encoding="utf-8",
    )
    monkeypatch.setitem(globals(), "SCRIPT", script)

    assert printed(cargo_says({}), 0) == ("".join(f"{test}: passed\n" for test in TESTS), 0)


def test_the_script_knows_the_sources_tests_and_texts():
    source = (SHARE / "two_accounts.rs").read_text(encoding="utf-8")
    assert sorted(re.findall(r'#\[test\]\n#\[ignore = "[^"]+"\]\nfn (\w+)\(', source)) == sorted(
        TESTS
    )
    assert source.count("#[test]") == len(TESTS)
    texts = source + (SHARE / "rights.rs").read_text(encoding="utf-8")
    texts += SHARE.with_suffix(".rs").read_text(encoding="utf-8")
    missing = [r for r in REASONS if r.removesuffix(" account's") not in texts]
    assert not missing
    run = step("Sandbox files of two accounts")
    # Nothing but the script's own lines reaches the log.
    assert [line.strip() for line in run.splitlines()] == [
        "Set-Location $env:RAGON_EXPORT",
        f"$said = cargo test --release -p ragon-launcher --lib {MODULE} -- --ignored 2>&1 | Out-String -Stream",
        "$code = $LASTEXITCODE",
        '$said | python "$env:GITHUB_WORKSPACE/.github/scripts/two_account_results.py" $code',
        "exit $LASTEXITCODE",
    ]


@pytest.mark.parametrize("name", STEPS)
def test_the_named_tests_are_in_the_sources(name):
    variable, count = STEPS[name]
    run = step(name)
    tests = named(run)
    assert len(tests) == len(set(tests)) == count
    base = ROOT / "ragon-rs" / ("desk/src" if variable == "desk" else "src")
    for test in tests:
        *modules, function = test.split("::")
        if variable == "launcher":
            modules.pop()  # `tests`, inside the module's own file
        source = base.joinpath(*modules).with_suffix(".rs").read_text(encoding="utf-8")
        assert re.search(rf"#\[test\]\s+(?:#\[[^\n]+\]\s+)*fn {function}\(", source), test
    assert run.index(f"| Tee-Object -Variable {variable}") < run.index(
        f"if (${variable} -notcontains"
    )


@needs_pwsh
@pytest.mark.parametrize("name", STEPS)
def test_a_step_whose_named_tests_did_not_run_is_red(name, tmp_path):
    run = step(name)
    tests = named(run)
    programs = tmp_path / "bin"
    programs.mkdir()
    # The named run prints the file; every other cargo call of the step is green.
    wanted = "undo snapshot" if name.startswith("Desk") else "-p ragon-launcher"
    (programs / "cargo").write_text(
        f'#!/bin/sh\ncase "$*" in *"{wanted}") cat "$SAID"; exit "$CARGO_EXIT";; esac\n'
    )
    (programs / "python").write_text('#!/bin/sh\necho "$SAID"\n')
    for program in programs.iterdir():
        program.chmod(0o755)
    script, said = tmp_path / "step.ps1", tmp_path / "said"
    script.write_text(
        f"$ErrorActionPreference = 'stop'\n{run}\nexit $LASTEXITCODE\n", encoding="utf-8"
    )
    env = os.environ | {
        "PATH": f"{programs}{os.pathsep}{os.environ['PATH']}",
        "SAID": str(said),
        "RAGON_EXPORT": str(tmp_path),
        "RUNNER_TEMP": str(tmp_path),
    }

    def ends(lines: list[str], code: int = 0) -> tuple[int, str]:
        said.write_text("\n".join(lines) + "\n")
        done = subprocess.run(
            [PWSH, "-NoProfile", "-NonInteractive", "-File", str(script)],
            env=env | {"CARGO_EXIT": str(code)},
            capture_output=True,
            text=True,
            timeout=120,
            check=False,
        )
        return done.returncode, done.stdout + done.stderr

    good = [f"test {test} ... ok" for test in tests]
    code, out = ends(good)
    assert code == 0, out
    assert good[0] in out  # the log still shows cargo's own lines
    assert ends(good, 101)[0] == 101
    code, out = ends(["running 0 tests", "test result: ok. 0 passed; 0 failed"])
    assert code != 0 and "did not run" in out
    for line in (good[0], good[-1]):
        assert ends([other for other in good if other != line])[0] != 0
    assert ends([good[0].replace("... ok", "... ignored"), *good[1:]])[0] != 0


@needs_pwsh
def test_the_two_account_step_itself_prints_no_account(tmp_path):
    programs = tmp_path / "bin"
    programs.mkdir()
    (programs / "cargo").write_text('#!/bin/sh\ncat "$SAID"\nexit "$CARGO_EXIT"\n')
    (programs / "cargo").chmod(0o755)
    (programs / "python").symlink_to(sys.executable)
    script, said = tmp_path / "step.ps1", tmp_path / "said"
    run = step("Sandbox files of two accounts")
    script.write_text(f"$ErrorActionPreference = 'stop'\n{run}", encoding="utf-8")
    panic = f"ragon\\src\\sandbox_share\\two_accounts.rs:173:5:\n{PASSWORD} {PROFILE} {SID}"
    env = os.environ | {
        "PATH": f"{programs}{os.pathsep}{os.environ['PATH']}",
        "SAID": str(said),
        "RAGON_EXPORT": str(tmp_path),
        "GITHUB_WORKSPACE": str(ROOT),
    }
    nothing = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured\n"
    for text, code, ends in (
        (cargo_says({}), 0, 0),
        (cargo_says({TESTS[3]: panic}), 101, 101),
        (nothing, 0, 1),
    ):
        said.write_text(text, encoding="utf-8")
        done = subprocess.run(
            [PWSH, "-NoProfile", "-NonInteractive", "-File", str(script)],
            env=env | {"CARGO_EXIT": str(code)},
            capture_output=True,
            text=True,
            timeout=120,
            check=False,
        )
        out = done.stdout + done.stderr
        assert done.returncode == ends, out
        assert out.count(": passed\n") == {0: 4, 101: 3, 1: 0}[ends]
        assert not [secret for secret in SECRETS if secret in out]
    assert "two_accounts.rs:173" in printed(cargo_says({TESTS[3]: panic}), 101)[0]


def test_the_receipt_asks_for_every_repair():
    """A release that took one repair back, but kept the steps, is no evidence for #6501."""
    text = (ROOT / "runs" / "6501.sh").read_text(encoding="utf-8")
    source = text[text.index("    --source") :]
    asked = re.findall(
        r"""^ +(?:--source )?(['"])([^'"|#]+)(?:#[^|]+)?\|(.+)\1 (?:\\|\|\| exit 1)$""",
        source,
        re.M,
    )
    found: dict[str, int] = {}
    for quote, path, literal in asked:
        if path.startswith("$"):
            path = ".github/workflows/windows.yml"
        if quote == '"':
            literal = literal.replace('\\"', '"').replace("\\$", "$")
        assert literal in (ROOT / path).read_text(encoding="utf-8"), f"{path}: {literal}"
        found[path] = found.get(path, 0) + 1
    assert found == {
        ".github/workflows/windows.yml": 5,
        ".github/scripts/two_account_results.py": 1,
        "ragon-rs/src/worktree.rs": 1,
        "ragon-rs/src/code_index.rs": 2,
        "ragon-rs/src/docs_index.rs": 1,
        "ragon-rs/src/node_pairing.rs": 1,
        "ragon-rs/src/update.rs": 1,
        "ragon-rs/src/sandbox_share/two_accounts.rs": 2,
        "ragon-rs/desk/src/undo/tests.rs": 1,
        "ragon-rs/desk/src/undo/windows_tests.rs": 1,
    }
