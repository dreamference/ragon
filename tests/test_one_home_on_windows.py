"""On Windows every part of Ragon takes one home folder: `USERPROFILE`, and `HOME` only without it (#2623).

Git Bash sets a `HOME` of its own. The rule stands in `ragon_node_locator::home_dir` and its twin
`ragon_airgapped::home_dir`; a part that reads `HOME` by itself looks in another folder than the rest.
"""

from __future__ import annotations

import re
from pathlib import Path

CRATES = Path(__file__).resolve().parents[1] / "ragon-rs"
READS_HOME = re.compile(r"""\bvar(?:_os)?\(\s*"HOME"\s*\)""")
#: Product code that may read `HOME` itself, and why.
MAY_READ_HOME = {
    "airgapped/src/lib.rs": "the rule",
    "node-locator/src/lib.rs": "the rule",
    "automations-sched/src/host.rs": "the rule, and a check on Linux",
    "sync/src/config.rs": "the rule",
    "web/src/admin/runtime.rs": "the rule for a given system",
    "src/auth/pin.rs": "not compiled for Windows",
    "src/supervisor_macos.rs": "macOS",
    "supervisor/src/job_exec.rs": "Linux and macOS jobs",
    "supervisor/src/cli.rs": "macOS, whether the installed service's home is set",
    "remote-node/src/paths.rs": "Windows ignores HOME there",
    "log/src/writer.rs": "diagnostics, in LOCALAPPDATA on Windows",
    "log/src/telemetry/mod.rs": "diagnostics, in LOCALAPPDATA on Windows",
    "log/src/redact.rs": "what is taken out of a log line",
}


def _product(text: str) -> str:
    """The source without its test module and its comments."""
    text = re.split(
        r"#\[cfg\((?:all\()?test\b[^\n]*\n(?:#\[[^\n]*\n)*(?:pub(?:\([a-z]+\))? )?mod ", text
    )[0]
    return re.sub(r"//[^\n]*", "", text)


def test_no_part_reads_home_by_a_rule_of_its_own() -> None:
    found = set()
    for source in CRATES.glob("**/src/**/*.rs"):
        name = source.relative_to(CRATES).as_posix()
        if "/target/" in name or name.endswith("_tests.rs"):
            continue
        if READS_HOME.search(_product(source.read_text(encoding="utf-8"))):
            found.add(name)
    assert len(found) > 5, "the search no longer finds the rule itself"
    assert sorted(found - MAY_READ_HOME.keys()) == []
    assert sorted(MAY_READ_HOME.keys() - found) == [], "no longer needed here"


def test_no_patch_adds_a_home_rule_of_its_own() -> None:
    """A patched crate asks `ragon_airgapped::home_dir`.

    `std::env::home_dir` takes no `HOME` on Windows, and nowhere the second folder when the first is not set.
    """
    patches = sorted((CRATES.parent / "codex-patches").glob("*.patch"))
    assert patches, "the search no longer finds the patches"
    reads = [
        f"{patch.name}: {line[1:].strip()}"
        for patch in patches
        for line in patch.read_text(encoding="utf-8").splitlines()
        if line.startswith("+")
        and (READS_HOME.search(line.split("//")[0]) or "env::home_dir(" in line.split("//")[0])
    ]
    assert reads == []


#: A child process given a home of the test's own through `HOME`.
GIVES_HOME = re.compile(r"""\.env\(\s*"HOME"\s*,""")
GIVES_PROFILE = re.compile(r"""\s*[^\n]*\n\s*\.env\(\s*"USERPROFILE"\s*,""")


def test_runner_tests_give_a_child_both_names_of_its_home() -> None:
    """Windows reads `USERPROFILE` first, so `HOME` alone leaves the child in the user's own folder (#2678)."""
    seen, alone = 0, []
    for source in sorted((CRATES / "automations-runner" / "tests").glob("*.rs")):
        text = source.read_text(encoding="utf-8")
        for given in GIVES_HOME.finditer(text):
            seen += 1
            if not GIVES_PROFILE.match(text, given.end()):
                alone.append(f"{source.name}:{text.count(chr(10), 0, given.start()) + 1}")
    assert seen, "the search no longer finds a child that is given a home"
    assert alone == []
