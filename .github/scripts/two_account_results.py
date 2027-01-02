"""What windows.yml prints of the sandbox tests between two accounts, and whether they passed.

    cargo test ... sandbox_share::two_accounts:: -- --ignored 2>&1 | python two_account_results.py CARGO_EXIT

A failed test's own text may hold both accounts' credentials, names and folders, so no line of it is
passed on: only the tests' names, their results, and for a failure the line of the source that failed,
Windows' error number and those of the sentences below that it holds.
"""

from __future__ import annotations

import re
import sys

MODULE = "sandbox_share::two_accounts::"
TESTS = (
    "a_file_somebody_else_holds_open_is_not_written",
    "a_file_whose_owner_or_access_list_is_not_a_setups_keeps_the_passwords_back",
    "a_folder_that_windows_lists_for_no_account_gets_nothing",
    "an_account_set_up_before_gets_the_passwords_and_the_open_network_setting",
)
# It runs each test in a process of its own and repeats what that said.
HARNESS = "test_home.rs"
SOURCES = ("two_accounts.rs", "sandbox_share.rs", "rights.rs")
# Parts of the sources' own fixed texts: nothing of the machine is in them.
REASONS = (
    "a step of the test's own preparation failed",
    "of 20 were not refused",
    "the receiving account's",
    "the giving account's",
    "owned by the account itself",
    "owned by the other account",
    "open to the other account",
    "open to everyone",
    "without an access list",
    "its setup marker cannot be used",
    "this setup's own files cannot be used",
    "this setup's network settings are not written down",
    "it is not a plain file with one name",
    "it is not a plain folder",
    "it is reached through a link",
    "its place has too long a name",
    "it has no owner",
    "no access list could be made for it",
    "unsupported file access entry",
    "Windows lists its profile folder for two accounts",
    "Windows lists its profile folder for no account",
)


def why(said: str, test: str) -> list[str]:
    """The reasons of one failed test, in the order of its text."""
    found = []
    panic = rf"^thread '{MODULE}{test}'[^\n]* panicked at ([^\n]*):(\d+):\d+:\n(.*?)(?=^thread '|^---- |^failures:|\Z)"
    for place, line, text in re.findall(panic, said, re.MULTILINE | re.DOTALL):
        name = re.split(r"[\\/]", place)[-1]
        if name == HARNESS:
            continue
        found.append(f"{name}:{line}" if name in SOURCES else "outside these tests' sources")
        found += [reason for reason in REASONS if reason in text]
        numbers = re.findall(r"(?:\(os error |\bOs \{ code: )(\d{1,10})\b", text)
        found += [f"Windows error {number}" for number in numbers]
    return list(dict.fromkeys(found)) or ["no known reason"]


def report(said: str, code: int) -> tuple[list[str], int]:
    """The lines to print and the step's exit code."""
    said = said.replace("\r\n", "\n")
    lines, passed = [], 0
    for test in TESTS:
        results = set(re.findall(rf"^test {MODULE}{test} \.\.\. (ok|FAILED)$", said, re.MULTILINE))
        if results == {"ok"}:
            passed += 1
            lines.append(f"{test}: passed")
        elif results:
            lines.append(f"{test}: FAILED: {'; '.join(why(said, test))}")
        else:
            lines.append(f"{test}: did not run")
    if not re.search(r"^test result: ", said, re.MULTILINE):
        codes = sorted(set(re.findall(r"^error\[(E\d{4})\]", said, re.MULTILINE)))
        lines.append(f"the tests were not built or not started {' '.join(codes)}".rstrip())
    whole = re.search(
        rf"^test result: ok\. {len(TESTS)} passed; 0 failed; 0 ignored;", said, re.MULTILINE
    )
    if code == 0 and (passed != len(TESTS) or not whole):
        lines.append(f"not exactly these {len(TESTS)} tests passed")
        code = 1
    return lines, code


if __name__ == "__main__":
    text = sys.stdin.buffer.read().decode("utf-8", "replace")
    printed, status = report(text, int(sys.argv[1]))
    sys.stdout.write("\n".join(printed) + "\n")
    sys.exit(status)
