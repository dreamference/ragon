"""R67: a site string untranslated for more than 48 hours turns the check red."""

from __future__ import annotations

import importlib.util
import json
import os
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SPEC = importlib.util.spec_from_file_location(
    "site_translation_age", ROOT / "scripts" / "site_translation_age.py"
)
age = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(age)

HOUR = 3600


def commit(repo: Path, when: int, message: str) -> None:
    env = {
        **os.environ,
        "GIT_AUTHOR_DATE": f"@{when} +0000",
        "GIT_COMMITTER_DATE": f"@{when} +0000",
        "GIT_AUTHOR_NAME": "t",
        "GIT_AUTHOR_EMAIL": "t@example.invalid",
        "GIT_COMMITTER_NAME": "t",
        "GIT_COMMITTER_EMAIL": "t@example.invalid",
    }
    subprocess.run(["git", "add", "-A"], cwd=repo, check=True, env=env)
    subprocess.run(["git", "commit", "-qm", message], cwd=repo, check=True, env=env)


def write(path: Path, data: dict[str, str]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


def test_a_string_without_translation_is_late_after_48_hours(tmp_path: Path):
    subprocess.run(["git", "init", "-q"], cwd=tmp_path, check=True)
    section = tmp_path / "website" / "i18n" / "next" / "hero"
    write(section / "en.json", {"hero.a": "A"})
    write(section / "de.json", {"hero.a": "A-de"})
    commit(tmp_path, 1_700_000_000, "first")
    write(section / "en.json", {"hero.a": "A", "hero.b": "B"})
    commit(tmp_path, 1_700_000_000 + 10 * HOUR, "add b")
    now = 1_700_000_000 + 10 * HOUR + 47 * HOUR
    assert [(s, k) for s, k, a in age.untranslated(tmp_path, now) if a > 48] == []
    late = [row for row in age.untranslated(tmp_path, now + 2 * HOUR) if row[2] > 48]
    assert [(s, k) for s, k, _ in late] == [("hero", "hero.b")]
    write(section / "de.json", {"hero.a": "A-de", "hero.b": "B-de"})
    assert [r for r in age.untranslated(tmp_path, now + 2 * HOUR) if r[2] > 48] == []


def test_pending_english_copy_counts_and_an_uncommitted_key_is_new(tmp_path: Path):
    subprocess.run(["git", "init", "-q"], cwd=tmp_path, check=True)
    section = tmp_path / "website" / "i18n" / "next" / "faq"
    write(section / "en.json", {})
    write(section / "de.json", {})
    write(tmp_path / "website" / "src" / "next" / "pending" / "faq.json", {"faq.q": "Q"})
    commit(tmp_path, 1_700_000_000, "pending")
    write(
        tmp_path / "website" / "src" / "next" / "pending" / "faq.json",
        {"faq.q": "Q", "faq.new": "N"},
    )
    rows = {k: a for _, k, a in age.untranslated(tmp_path, 1_700_000_000 + 100 * HOUR)}
    assert rows["faq.q"] > 48 and rows["faq.new"] == 0


def test_the_repository_has_no_string_untranslated_for_more_than_48_hours():
    """Red when the 48-hour translation promise is broken (needs the full git history)."""
    shallow = subprocess.run(
        ["git", "rev-parse", "--is-shallow-repository"], cwd=ROOT, capture_output=True, text=True
    )
    if shallow.stdout.strip() != "false":
        import pytest

        pytest.skip("the string ages need the full git history")
    assert age.main(["--root", str(ROOT)]) == 0


def test_a_section_with_only_english_is_untranslated_and_a_complete_one_is_not(tmp_path: Path):
    subprocess.run(["git", "init", "-q"], cwd=tmp_path, check=True)
    i18n = tmp_path / "website" / "i18n" / "next"
    write(i18n / "solo" / "en.json", {"solo.k": "K"})
    write(i18n / "full" / "en.json", {"full.k": "K"})
    write(i18n / "full" / "de.json", {"full.k": "K-de"})
    commit(tmp_path, 1_700_000_000, "sections")
    now = 1_700_000_000 + 5 * HOUR
    solo = age._section_untranslated(tmp_path, i18n / "solo", now)
    assert [(s, k) for s, k, _ in solo] == [("solo", "solo.k")]
    assert solo[0][2] == 5.0
    assert age._section_untranslated(tmp_path, i18n / "full", now) == []
    assert [(s, k) for s, k, _ in age.untranslated(tmp_path, now)] == [("solo", "solo.k")]
