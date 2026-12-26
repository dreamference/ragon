"""The product site's `ragon-admin` reference is generated from the CLI and must stay in step with it."""

import importlib.util
import os
import pathlib
import sys

ROOT = str(pathlib.Path(__file__).resolve().parent.parent)


def test_docs_admin_reference_matches_the_cli(monkeypatch):
    monkeypatch.setattr(sys, "platform", "linux")  # the page describes a Linux node
    spec = importlib.util.spec_from_file_location(
        "gen_admin_reference", os.fspath(pathlib.Path(ROOT, "scripts", "gen_admin_reference.py"))
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    with pathlib.Path(ROOT, "docs", "reference", "admin.md").open(encoding="utf-8") as handle:
        committed = handle.read()
    assert module.generate() == committed, (
        "docs/reference/admin.md is out of date: run `.venv/bin/python scripts/gen_admin_reference.py`"
    )


def test_the_no_web_row_names_the_port_it_closes_and_the_one_it_does_not():
    """The published row, in Markdown and in the Ask reference (tracker #4040)."""
    page = pathlib.Path(ROOT, "docs", "reference", "admin.md").read_text(encoding="utf-8")
    section = page.partition("#### `ragon-admin node enable`\n")[2].partition("\n####")[0]
    (row,) = [line for line in section.splitlines() if line.startswith("| `--no-web` |")]
    asked = pathlib.Path(ROOT, "ragon-rs", "web", "admin-reference.json").read_text("utf-8")
    help_text = row.split("|")[2].strip().rstrip(".")
    assert "port 3100" in help_text and "not port 443" in help_text
    assert "on this machine" not in help_text
    assert help_text in asked
