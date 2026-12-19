"""Unit tests for the SWE-bench name stripper: derived names, patterns and the rewrite."""

import pytest

from dreamference.swe_bench import swe_bench_name_stripper as module
from dreamference.swe_bench.swe_bench_name_stripper import SweBenchNameStripper

PATCH = (
    "diff --git a/node_a/sql/compiler.py b/node_a/sql/compiler.py\n"
    "--- a/node_a/sql/compiler.py\n"
    "+++ b/node_a/sql/compiler.py\n"
    "@@ -1,3 +1,3 @@ class SQLCompiler:\n"
    "-    def get_meta(self):\n"
    "+    def get_meta_info(self):\n"
)


@pytest.fixture(autouse=True)
def english_words(monkeypatch):
    monkeypatch.setattr(SweBenchNameStripper, "_english", frozenset({"update", "manager"}))


def test_names_are_longest_first_and_share_the_file_group():
    triples = SweBenchNameStripper.names(PATCH)
    lengths = [len(name) for name, _, _ in triples]
    assert lengths == sorted(lengths, reverse=True)
    by_name = {name: (kind, group) for name, kind, group in triples}
    assert by_name["node_a/sql/compiler.py"] == ("file", "node_a/sql/compiler.py")
    assert by_name["sql/compiler.py"][1] == "node_a/sql/compiler.py"
    assert by_name["node_a.sql.compiler"][0] == "module"
    assert by_name["SQLCompiler"][0] == "class"
    assert by_name["get_meta_info"][0] == "function"


def test_names_ignore_generic_short_and_empty_input():
    patch = "+    def main(self):\n-    def __init__(self):\n+    def ab(self):\n"
    assert SweBenchNameStripper.names(patch) == []
    assert SweBenchNameStripper.names("") == []
    assert SweBenchNameStripper.names(None) == []


def test_english_reads_the_list_once(monkeypatch, tmp_path):
    words = tmp_path / "words"
    words.write_text("Update\n\nQuery\n", encoding="utf-8")
    monkeypatch.setattr(module, "WORD_LIST", str(words))
    monkeypatch.setattr(SweBenchNameStripper, "_english", None)
    assert SweBenchNameStripper.english() == frozenset({"update", "query"})
    words.write_text("other\n", encoding="utf-8")
    assert "query" in SweBenchNameStripper.english()


def test_is_english_without_a_list_counts_every_word(monkeypatch):
    monkeypatch.setattr(SweBenchNameStripper, "_english", frozenset())
    assert SweBenchNameStripper.is_english("runserver")
    monkeypatch.setattr(SweBenchNameStripper, "_english", frozenset({"update"}))
    assert SweBenchNameStripper.is_english("Update")
    assert not SweBenchNameStripper.is_english("runserver")


@pytest.mark.parametrize(
    ("name", "expected"),
    [("get_meta", True), ("QuerySet", True), ("a/b.py", True), ("v2x", True), ("update", False)],
)
def test_distinctive(name, expected):
    assert SweBenchNameStripper.distinctive(name) is expected


def test_pattern_for_a_path_also_matches_backslashes():
    pattern = SweBenchNameStripper.pattern("sql/compiler.py")
    assert pattern.search(r"File sql\compiler.py")
    assert not pattern.search("xsql/compiler.pyc")


def test_pattern_for_an_english_word_needs_code_position():
    pattern = SweBenchNameStripper.pattern("update")
    assert pattern.search("call `update`")
    assert pattern.search("x.update")
    assert pattern.search("update(a)")
    assert pattern.search("File x, in update")
    assert not pattern.search("we update the rows")


def test_pattern_for_a_plain_non_word_skips_quoted_values():
    pattern = SweBenchNameStripper.pattern("runserver")
    assert pattern.search("run runserver now")
    assert not pattern.search('format="runserver"')


def test_strip_numbers_names_and_reuses_phrases():
    text = "In sql/compiler.py, SQLCompiler.get_meta_info calls get_meta_info twice."
    out, replaced = SweBenchNameStripper.strip(text, PATCH)
    assert out == "In [file 1], [class 1].[function 1] calls [function 1] twice."
    assert replaced["sql/compiler.py"] == "[file 1]"
    assert replaced["get_meta_info"] == "[function 1]"


def test_strip_leaves_text_alone_when_nothing_matches():
    assert SweBenchNameStripper.strip("nothing here", PATCH) == ("nothing here", {})
    assert SweBenchNameStripper.strip(None, PATCH) == ("", {})
    assert SweBenchNameStripper.strip("text", None) == ("text", {})
