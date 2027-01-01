"""The desktop QA skips the install.sh leg when no release is published.

It reads the latest release tag from the /releases/latest redirect; with no published release that
redirect points at /releases.
"""

import re
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "qa" / "desktop_linux_qa.sh"


def tag(url: str) -> str:
    if sys.platform == "win32":
        pytest.skip("scripts/qa/desktop_linux_qa.sh is a Linux bash QA script")
    # The script is piped to the desktop on standard input, so the function is cut out of it.
    func = re.search(
        r"^release_tag\(\) \{.*?^\}", SCRIPT.read_text(encoding="utf-8"), re.S | re.M
    ).group(0)
    out = subprocess.run(
        ["bash", "-c", func + '\nrelease_tag "$1"', "_", url],
        capture_output=True,
        text=True,
        check=True,
    )
    return out.stdout.strip()


def test_tag_from_release_redirect():
    assert tag("https://github.com/dreamference/ragon/releases/tag/v0.10.0") == "0.10.0"


def test_no_release_gives_empty_tag():
    assert tag("https://github.com/dreamference/ragon/releases") == ""
    assert tag("") == ""


def test_install_leg_skips_without_release():
    text = SCRIPT.read_text(encoding="utf-8")
    assert 'skip "no published release' in text
    assert 'release_tag "$(curl' in text


def _run_exec_leg(tmp_path: Path, ragon_body: str) -> tuple[dict, str]:
    if sys.platform != "linux":
        pytest.skip("the desktop exec leg requires Linux")
    import json

    text = SCRIPT.read_text(encoding="utf-8")
    helpers = "\n".join(
        re.search(rf"^{name}\(\) \{{.*?^\}}", text, re.S | re.M).group(0)
        for name in ("result", "started", "since", "confirm_primary", "exec_leg")
    )
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    curl = bin_dir / "curl"
    curl.write_text('#!/usr/bin/env bash\nprintf "200 0.01\\n"\n', encoding="utf-8")
    curl.chmod(0o755)
    ragon = tmp_path / "fake-ragon"
    ragon.write_text("#!/usr/bin/env bash\n" + ragon_body, encoding="utf-8")
    ragon.chmod(0o755)
    work = tmp_path / "work"
    scratch = work / "home"
    scratch.mkdir(parents=True)
    driver = (
        f'export PATH="{bin_dir}:$PATH" QA_BROWSE_RETRY_SLEEP=0\n'
        f'WORK="{work}" SCRATCH_HOME="{scratch}" MODEL_PORT=8000\n'
        f'ragon="{ragon}" which_ragon="the fresh install"\n'
        f"{helpers}\n"
        'exec_leg LAN "box.local"\n'
    )
    done = subprocess.run(["bash", "-uo", "pipefail", "-c", driver], capture_output=True, text=True)
    assert done.returncode == 0
    line = next(row for row in done.stdout.splitlines() if row.startswith("QA-RESULT "))
    return json.loads(line[len("QA-RESULT ") :]), done.stderr


CERTIFICATE = "a1" * 32


def _launcher(calls: Path, *, seen_after: int, bound: str = '{"ok": true}') -> str:
    """A `ragon` whose primary shows itself at look number `seen_after`; its arguments go to `calls`."""
    return (
        f'echo "$*" >> "{calls}"\n'
        'case "$*" in\n'
        f'  *--look*) if [[ $(grep -c -- --look "{calls}") -lt {seen_after} ]]; then\n'
        """      echo '{"certificate": null, "error": "no such primary on this network"}'\n"""
        f"""    else echo '{{"certificate": "{CERTIFICATE}", "error": null}}'; fi ;;\n"""
        f"  *--fingerprint*) echo '{bound}' ;;\n"
        "  *) [[ -z ${DREAMFERENCE_VLLM_HOST:-} ]] || exit 9\n"
        '     while [[ $# -gt 0 ]]; do [[ "$1" == "--output-last-message" ]] && out="$2"; shift; done\n'
        '     printf "pong\\n" > "$out" ;;\n'
        "esac\n"
    )


def test_the_lan_leg_confirms_the_primary_by_name_and_retries_a_missed_browse(
    tmp_path: Path,
) -> None:
    calls = tmp_path / "calls"
    record, stderr = _run_exec_leg(tmp_path, _launcher(calls, seen_after=2))
    assert record["status"] == "pass", record
    lines = calls.read_text(encoding="utf-8").splitlines()
    assert lines[:3] == [
        "login --primary box --look --json",
        "login --primary box --look --json",
        f"login --primary box --fingerprint {CERTIFICATE} --json",
    ]
    assert len(lines) == 4 and lines[3].startswith("exec ")
    assert stderr == ""


def test_the_lan_leg_asks_no_question_of_a_primary_it_could_not_confirm(tmp_path: Path) -> None:
    for name, launcher, looks, reason in (
        ("silent", {"seen_after": 9}, 4, "no such primary on this network"),
        (
            "refused",
            {"seen_after": 1, "bound": '{"ok": false, "message": "another identity"}'},
            1,
            "another identity",
        ),
    ):
        folder = tmp_path / name
        folder.mkdir()
        calls = folder / "calls"
        record, stderr = _run_exec_leg(folder, _launcher(calls, **launcher))
        assert record["status"] == "fail" and reason in record["detail"], record
        lines = calls.read_text(encoding="utf-8").splitlines()
        assert sum("--look" in line for line in lines) == looks
        assert not any(line.startswith("exec ") for line in lines)
        assert stderr == ""


@pytest.mark.xfail(strict=True, reason="bug #6881: skipped Mac installs report success")
def test_macos_qa_alerts_when_all_installs_are_skipped(monkeypatch, tmp_path):
    import json

    from scripts.qa import run_desktop_qa

    checks = [
        {"name": name, "status": "skip", "detail": "unavailable", "seconds": 0}
        for name in (
            "install.sh of the previous release",
            "install.sh of the latest release, ragon --version",
            "desktop app: dmg install",
        )
    ]
    output = "\n".join(f"QA-RESULT {json.dumps(check)}" for check in checks)
    alerts = []
    monkeypatch.setattr(run_desktop_qa, "run_remote", lambda *_args: (0, output))
    monkeypatch.setattr(run_desktop_qa, "notify", lambda message, platform: alerts.append(message))
    monkeypatch.setattr(
        sys,
        "argv",
        ["qa", "--host", "fixture", "--platform", "macos", "--report-dir", str(tmp_path)],
    )

    assert run_desktop_qa.main() == 1
    assert json.loads((tmp_path / "latest.json").read_text())["result"] == "incomplete"
    assert len(alerts) == 1
    assert "install checks" in alerts[0]


@pytest.mark.xfail(strict=True, reason="bug #6881: unrelated failures become skips")
@pytest.mark.parametrize("script", ["macos_qa.sh", "desktop_linux_qa.sh"])
def test_empty_api_budget_does_not_hide_unrelated_install_failure(script):
    source = SCRIPT.with_name(script).read_text(encoding="utf-8")
    helper = re.search(r"^rate_limited\(\) \{.*?^\}", source, re.S | re.M)
    assert helper is not None
    outcome = subprocess.run(
        [
            "bash",
            "-c",
            helper.group(0)
            + '\ncurl() { echo \'{"rate":{"remaining":0}}\'; }\n'
            + 'rate_limited "could not unpack the release archive"\n',
        ],
        capture_output=True,
        text=True,
    )
    assert outcome.returncode == 1, outcome.stderr
