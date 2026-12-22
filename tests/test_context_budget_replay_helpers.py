"""Branches of the reread classifiers in `scripts/context_budget_replay.py` (shell kinds, reread buckets, recency)."""

import importlib.util
import os
import pathlib

import pytest

ROOT = str(pathlib.Path(__file__).resolve().parent.parent)


def load():
    spec = importlib.util.spec_from_file_location(
        "context_budget_replay_helpers_under_test",
        os.fspath(pathlib.Path(ROOT, "scripts", "context_budget_replay.py")),
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.mark.parametrize(
    ("command", "kind"),
    [
        ("pytest -q tests/x.py", "shell: tests"),
        ("git grep pytest", "shell: tests"),  # the test pattern wins over the prefixes
        ("sed -n 1,5p a.py", "shell: file reads"),
        ("cat a.py", "shell: file reads"),
        ("rg foo", "shell: search and listing"),
        ("ls -la", "shell: search and listing"),
        ("git status", "shell: git"),
        ("python3 -c 'print(1)'", "shell: python snippets"),
        ("python - <<EOF", "shell: python snippets"),
        ("make build", "shell: other"),
        ("lsblk", "shell: other"),  # \b keeps `ls` from matching a longer word
    ],
)
def test_shell_kind(command, kind):
    assert load()._shell_kind(command) == kind


def test_record_function_call_counts_each_write_and_tolerates_missing_arguments():
    module = load()
    names, versions = {}, {}
    patch = "*** Update File: /testbed/pkg/a.py\n"
    module._record_function_call(
        {"call_id": "1", "name": "apply_patch", "arguments": patch}, names, versions
    )
    module._record_function_call(
        {"call_id": "2", "name": "apply_patch", "arguments": patch}, names, versions
    )
    module._record_function_call(
        {"call_id": "3", "name": "apply_patch", "arguments": None}, names, versions
    )
    assert versions == {"pkg/a.py": 2}
    assert names["3"] == ("apply_patch", "")


def test_classify_reread_buckets():
    classify = load()._classify_reread
    seen = [("a.py", 1, 10, 0, 0)]  # path, first, last, segment, version
    assert classify([("a.py", 20, 30)], seen, {}, 0, 100) == (0, 0, 0)  # no overlap
    assert classify([("b.py", 1, 10)], seen, {}, 0, 100) == (0, 0, 0)  # other file
    assert classify([("a.py", 5, 15)], seen, {}, 0, 100) == (100, 0, 0)  # same segment
    assert classify([("a.py", 5, 15)], seen, {"a.py": 1}, 0, 100) == (0, 100, 0)  # written since
    assert classify([("a.py", 5, 15)], seen, {}, 1, 100) == (0, 0, 100)  # earlier segment wins
    assert classify([("a.py", 10, 12)], seen, {}, 0, 7) == (7, 0, 0)  # touching edge overlaps


def test_is_recent_reread_requires_containment_version_and_window():
    module = load()
    recent_fn = module._is_recent_reread
    old = [("a.py", 1, 20, 0)]
    assert recent_fn([("a.py", 5, 10)], old, {})
    assert not recent_fn([("a.py", 5, 25)], old, {})  # not contained
    assert not recent_fn([("a.py", 5, 10)], old, {"a.py": 1})  # file written since
    assert not recent_fn([("a.py", 5, 10), ("b.py", 1, 2)], old, {})  # every region must match
    window = old + [("z.py", 1, 1, 0)] * module.KEEP_RECENT
    assert not recent_fn([("a.py", 5, 10)], window, {})  # fell out of the last KEEP_RECENT
