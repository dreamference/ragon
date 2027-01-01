"""Release pytest timing and retry behavior using a real, temporary test suite."""

import json
import subprocess
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "test_times.py"
CASES = (
    ("flaky", 0, 1),
    ("always-red", 1, 1),
    ("unlisted", 1, 0),
    ("mixed", 1, 0),
    ("unreadable-list", 1, 0),
    ("six-red", 1, 0),
    ("repeated", 1, 0),
    ("already-retried", 1, 0),
    ("unknown-history", 1, 0),
    ("unreadable-history", 1, 0),
)


def run_case(tmp_path, script, args, names, scenario):
    """Run a fixture suite and verify that the published data is strictly bounded."""
    selected = (
        names[:6] if scenario == "six-red" else names[:2] if scenario == "mixed" else names[:1]
    )
    allowed = selected[:1] if scenario == "mixed" else selected
    if scenario == "unlisted":
        allowed = []
    config = tmp_path / "release.toml"
    config.write_text(
        "[may_retry\n"
        if scenario == "unreadable-list"
        else "[may_retry]\n" + "".join(f"{json.dumps(name)} = 123\n" for name in allowed)
    )
    prior = tmp_path / "prior.json"
    if scenario != "unreadable-history":
        prior.write_text(json.dumps(names[:1] if scenario == "already-retried" else []))
    record = tmp_path / "times.json"
    command = [
        sys.executable,
        str(script),
        "--release-file",
        str(config),
        "--machine",
        "alpha",
        "--limit",
        "100",
        "--output",
        str(record),
    ]
    if scenario != "unknown-history":
        command += ["--prior-retries", str(prior)]
    if scenario == "repeated":
        command.append("--repeated")
    completed = subprocess.run(
        [*command, "--", *args], cwd=tmp_path, capture_output=True, check=False, timeout=90
    )
    assert b"private-fixture-value" not in completed.stdout + completed.stderr
    assert record.is_file(), completed.returncode
    raw = record.read_text()
    assert "private-fixture-value" not in raw
    data = json.loads(raw)
    assert set(data) == {"times", "retries"}
    by_name = {row["test"]: row for row in data["times"]}
    assert len(by_name) == len(data["times"])
    assert set(by_name) == set(names)
    for row in data["times"]:
        assert set(row) == {"test", "seconds", "limit", "tries", "machine", "result"}
        assert row["seconds"] >= 0
        assert row["limit"] == 100
        assert row["machine"] == "alpha"
    for retry in data["retries"]:
        assert set(retry) == {"test", "issue", "try", "machine", "result", "error"}
        assert retry["test"] == names[0]
        assert retry["issue"] == 123
        assert retry["try"] == 2
        assert retry["machine"] == "alpha"
        assert retry["error"] == "assertion"
    return completed.returncode, by_name, data["retries"]


def fixture_cases(scenario, count):
    """Describe which of the fixture cases starts red."""
    red = {"six-red": 6, "mixed": 2}.get(scenario, 1)
    return [(f"case_{i}", i < red, scenario == "always-red") for i in range(count)]


def check_case(tmp_path, names, scenario, expected, retries, result):
    """Verify counts as well as the final job status and retry result."""
    status, times, records = result
    assert status == expected
    assert len(records) == retries
    if records:
        assert records[0]["result"] == ("red" if expected else "green")
    for index, (case, fails, _) in enumerate(fixture_cases(scenario, len(names))):
        count = 1 + (retries if index == 0 else 0)
        assert (tmp_path / case).read_text() == "x" * count
        assert times[names[index]]["tries"] == count
        assert times[names[index]]["result"] == ("red" if fails and expected else "green")


@pytest.mark.parametrize(("scenario", "expected", "retries"), CASES)
def test_pytest_release_cases(tmp_path, scenario, expected, retries):
    cases = fixture_cases(scenario, 7 if scenario == "six-red" else 3)
    source = [
        "from pathlib import Path",
        "import pytest",
        "def exercise(name, fails, always):",
        "    target = Path(name)",
        "    before = target.exists()",
        '    with target.open("a") as out:',
        '        out.write("x")',
        '    assert not fails or (before and not always), "private-fixture-value"',
    ]
    for name, fails, always in cases:
        source += [
            '@pytest.mark.parametrize("value", ["private-fixture-value"])',
            f"def test_{name}(value):",
            f"    exercise({name!r}, {fails!r}, {always!r})",
        ]
    (tmp_path / "test_fixture.py").write_text("\n".join(source))
    names = [f"test_fixture.py::test_{name}" for name, _, _ in cases]
    result = run_case(tmp_path, SCRIPT, ["test_fixture.py"], names, scenario)
    check_case(tmp_path, names, scenario, expected, retries, result)
