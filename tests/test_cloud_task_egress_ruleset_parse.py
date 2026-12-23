"""parse_ruleset and subprocess_runner of the task egress: unreadable input is never accepted."""

import sys

import pytest

from dreamference.remote import cloud_task_egress as egress
from dreamference.remote.cloud_task_egress import parse_ruleset, subprocess_runner

GOOD = """
table inet ragon_task {
    chain forward {
        type filter hook forward priority filter; policy drop;
        ip saddr 10.200.0.0/30 accept
        counter drop
    }
}
"""


def test_parses_tables_chains_and_rules_and_normalises_priority() -> None:
    parsed = parse_ruleset(GOOD)
    assert parsed == {
        ("inet", "ragon_task"): {
            "forward": (
                "type=filter hook=forward priority=0 policy=drop",
                ("ip saddr 10.200.0.0/30 accept", "counter drop"),
            )
        }
    }


def test_extra_whitespace_and_numeric_priority_parse_the_same() -> None:
    loose = GOOD.replace("priority filter;", "priority   0 ;").replace("    ", "\t\t")
    assert parse_ruleset(loose) == parse_ruleset(GOOD)


def test_rule_order_is_kept() -> None:
    a = parse_ruleset(GOOD)
    b = parse_ruleset(
        GOOD.replace(
            "ip saddr 10.200.0.0/30 accept\n        counter drop",
            "counter drop\n        ip saddr 10.200.0.0/30 accept",
        )
    )
    assert a != b


def test_unreadable_text_is_none() -> None:
    bad = [
        "",
        "   \n",
        "table inet ragon_task {",  # unbalanced
        GOOD + "stray",  # text after the last table
        GOOD + GOOD,  # repeated table
        GOOD.replace(
            "type filter hook forward priority filter;",
            "type filter hook forward priority filter; type nat hook forward priority 0;",
        ),
        GOOD.replace("policy drop;", "policy drop; policy accept;"),
        GOOD.replace("chain forward {", "chain forward {\n chain inner {"),
        GOOD.replace("type filter hook forward", "type filter nothook forward"),
        GOOD.replace("table inet ragon_task {", "table ragon_task {"),
        "table inet t {\n chain c {\n type filter hook input priority 0;\n }\n chain c {\n }\n}",  # repeated chain
        "table inet t {\n chain c {\n bogus;\n }\n}",  # stray line ending with a semicolon
    ]
    for text in bad:
        assert parse_ruleset(text) is None, text


def test_oversized_text_is_none() -> None:
    assert parse_ruleset(GOOD + " " * (egress.OUTPUT_LIMIT + 1)) is None


def test_runner_missing_command_is_127() -> None:
    assert subprocess_runner(["/nonexistent/ragon-test-command"]) == (127, "")


@pytest.mark.skipif(sys.platform == "win32", reason="select() on a pipe is POSIX-only")
def test_runner_returns_output_and_passes_stdin() -> None:
    code, out = subprocess_runner(
        [sys.executable, "-c", "import sys; print(sys.stdin.read().upper())"], "abc"
    )
    assert (code, out.strip()) == (0, "ABC")


@pytest.mark.skipif(sys.platform == "win32", reason="select() on a pipe is POSIX-only")
def test_runner_times_out_with_124(monkeypatch) -> None:
    monkeypatch.setattr(egress, "COMMAND_TIMEOUT_S", 0.3)
    code, out = subprocess_runner([sys.executable, "-c", "import time; time.sleep(30)"])
    assert (code, out) == (124, "")


@pytest.mark.skipif(sys.platform == "win32", reason="select() on a pipe is POSIX-only")
def test_runner_output_over_the_limit_is_124(monkeypatch) -> None:
    monkeypatch.setattr(egress, "OUTPUT_LIMIT", 1000)
    code, out = subprocess_runner([sys.executable, "-c", "print('x' * 100000)"])
    assert (code, out) == (124, "")
