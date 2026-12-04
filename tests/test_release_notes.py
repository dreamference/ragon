"""`scripts/release_notes.py`: a release's description is its notes spec's text between the rules.

The release workflow publishes what this script writes, with no hand step after it, so a description
that is missing or unfinished must stop the release, and the text must survive GitHub's rendering of
every newline as a line break.
"""

import importlib.util
import json
import os
import re
import shutil
import subprocess
from pathlib import Path

import pytest
import yaml

ROOT = str(Path(__file__).resolve().parent.parent)


@pytest.fixture(scope="module")
def notes():
    spec = importlib.util.spec_from_file_location(
        "release_notes", str(Path(ROOT, "scripts", "release_notes.py"))
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _spec(
    tmp_path: Path,
    body: str,
    header: str = "# Ragon 9.9.9 — release notes\n\n**Status:** draft.\n",
) -> Path:
    path = tmp_path / "DREAMFERENCE_RELEASE_9.9.9.md"
    path.write_text(
        f"{header}\n---\n\n{body}\n---\n\n**Checklist:** not part of the release.\n",
        encoding="utf-8",
    )
    return path


def test_only_the_text_between_the_first_two_rules_is_taken(notes, tmp_path):
    path = _spec(tmp_path, "The description.\n")
    assert notes.render(path) == "The description.\n"


def test_a_wrapped_paragraph_becomes_one_line(notes, tmp_path):
    path = _spec(
        tmp_path, "**New.** One sentence that\nwraps over\nthree lines.\n\nA second paragraph.\n"
    )
    assert (
        notes.render(path)
        == "**New.** One sentence that wraps over three lines.\n\nA second paragraph.\n"
    )


def test_list_items_are_unwrapped_and_kept_apart_from_the_paragraph_above(notes, tmp_path):
    body = (
        "**Fixed:**\n"
        "- **First.** A fix whose text\n"
        "  goes on here;\n"
        "- second;\n"
        "1. a numbered item\n"
        "   continued\n"
        "   - nested, kept\n"
        "     indented\n"
    )
    assert notes.render(_spec(tmp_path, body)).splitlines() == [
        "**Fixed:**",
        "- **First.** A fix whose text goes on here;",
        "- second;",
        "1. a numbered item continued",
        "   - nested, kept indented",
    ]


def test_a_figure_at_the_start_of_a_wrapped_line_is_not_a_list_item(notes, tmp_path):
    body = (
        "It resolved 68 of\n100. That is our own measurement.\n\n"
        "**Updating:**\n1. Run `ragon update`;\n2. then\n   restart.\n\n"
        "   A paragraph of item 2\n   on two lines.\n3. Done.\n"
    )
    assert notes.render(_spec(tmp_path, body)).splitlines() == [
        "It resolved 68 of 100. That is our own measurement.",
        "",
        "**Updating:**",
        "1. Run `ragon update`;",
        "2. then restart.",
        "",
        "   A paragraph of item 2 on two lines.",
        "3. Done.",
    ]


def test_tables_headings_and_code_fences_are_kept_as_they_are(notes, tmp_path):
    body = (
        "## Upgrading\n"
        "| Before | Now |\n"
        "|---|---|\n"
        "| `a` | `b` |\n"
        "\n"
        "```bash\n"
        "ragon update\n"
        "  --flag\n"
        "---\n"
        "```\n"
        "After the fence\n"
        "a paragraph.\n"
    )
    assert notes.render(_spec(tmp_path, body)).splitlines() == [
        "## Upgrading",
        "| Before | Now |",
        "|---|---|",
        "| `a` | `b` |",
        "",
        "```bash",
        "ragon update",
        "  --flag",
        "---",
        "```",
        "After the fence a paragraph.",
    ]


def test_a_markdown_hard_break_is_kept(notes, tmp_path):
    path = _spec(tmp_path, "First line  \nsecond line\\\nthird line\n")
    assert notes.render(path).splitlines() == ["First line", "second line\\", "third line"]


def test_markers_in_the_header_are_allowed(notes, tmp_path):
    header = "# 9.9.9\n\nEvery `{{TBD: …}}` must be filled; exactly one VARIANT is kept.\n"
    assert notes.render(_spec(tmp_path, "Done.\n", header=header)) == "Done.\n"


@pytest.mark.parametrize(
    "marker", ["{{TBD}}", "{{TBD: the run's result}}", "<!-- REFINE, VARIANT A -->"]
)
def test_an_unfinished_description_is_refused(notes, tmp_path, marker, capsys):
    path = _spec(tmp_path, f"Ready.\n\n{marker}\n")
    with pytest.raises(notes.ReleaseNotesError, match="fill or remove it"):
        notes.render(path)
    assert notes.main([str(path)]) == 1
    captured = capsys.readouterr()
    assert captured.out == ""
    assert "line 3 after the first '---'" in captured.err


def test_a_missing_spec_is_refused(notes, tmp_path, capsys):
    assert notes.main([str(tmp_path / "DREAMFERENCE_RELEASE_9.9.9.md")]) == 1
    assert "does not exist" in capsys.readouterr().err


@pytest.mark.parametrize(
    "text", ["# 9.9.9\n\nNo rules at all.\n", "# 9.9.9\n\n---\n\nOne rule only.\n", "---\n\n---\n"]
)
def test_a_spec_without_a_description_is_refused(notes, tmp_path, text):
    path = tmp_path / "DREAMFERENCE_RELEASE_9.9.9.md"
    path.write_text(text, encoding="utf-8")
    with pytest.raises(notes.ReleaseNotesError):
        notes.render(path)


def test_version_names_the_spec_and_out_writes_the_file(notes, tmp_path, monkeypatch):
    (tmp_path / "specs").mkdir()
    _spec(tmp_path / "specs", "Body\ntext.\n")
    monkeypatch.setattr(notes, "ROOT", tmp_path)
    out = tmp_path / "body.md"
    assert notes.main(["--version", "9.9.9", "--out", str(out)]) == 0
    assert out.read_text(encoding="utf-8") == "Body text.\n"


def test_the_notes_of_the_first_release_render(notes):
    """The header names the rules; the description starts after them."""
    text = notes.render(Path(ROOT) / "specs" / "DREAMFERENCE_RELEASE_0.9.0.md")
    assert text.startswith("## Ragon 0.9.0\n")
    assert "\n### What 0.9.0 contains\n" in text
    assert "release_notes.py" not in text


def _test_release() -> dict[str, str]:
    fixture = Path(ROOT, "docs", "releases", "test-release", "notes.json")
    return json.loads(fixture.read_text(encoding="utf-8"))


def _bundle(tmp_path: Path) -> Path:
    folder = tmp_path / "docs" / "releases" / "9.9.9"
    folder.mkdir(parents=True)
    for code, body in _test_release().items():
        (folder / f"{code}.md").write_text(body, encoding="utf-8")
    return folder


def _workflow(name: str):
    return yaml.safe_load(Path(ROOT, ".github", "workflows", name).read_text(encoding="utf-8"))


def _release_build_jobs():
    return _workflow("release-build.yml")["jobs"]


def test_a3_language_registry_matches_release_notes_languages(notes):
    source = Path(ROOT, "desktop", "ui", "src", "i18n", "index.ts").read_text(encoding="utf-8")
    registry = re.search(r"adminLocales\s*=\s*\[([^]]+)\]", source)
    assert registry
    codes = re.findall(r'"([a-z]+)"', registry.group(1))
    assert len(codes) == len(set(codes)) == 20
    assert set(notes.LANGUAGES) == set(codes) == _test_release().keys()
    assert _release_build_jobs()["release-note-row"]["strategy"]["matrix"]["locale"] == codes


def _run_release_step(job, name, cwd, **env):
    step = next(step for step in job["steps"] if step.get("name") == name)
    return subprocess.run(
        ["bash", "-e", "-o", "pipefail", "-c", step["run"]],
        cwd=cwd,
        env={**os.environ, "VERSION": "9.9.9", **env},
        capture_output=True,
        text=True,
        check=False,
    )


def test_the_test_release_runs_the_row_and_bundle_gates(tmp_path):
    jobs = _release_build_jobs()
    dry_run = _workflow("release-dry-run.yml")
    publish = _workflow("release.yml")
    assert dry_run["jobs"]["build"]["with"]["test_release_notes"] is True
    assert "test_release_notes" not in publish["jobs"]["build"]["with"]
    download = next(
        step
        for step in publish["jobs"]["release"]["steps"]
        if step.get("uses", "").startswith("actions/download-artifact@")
    )
    assert download["with"]["pattern"] == "!release-note-row-*"
    assert download["with"]["merge-multiple"] is True
    assert "release-note-row" in jobs["python-dist"]["needs"]
    assert any(
        step.get("with", {}).get("name") == "python-dist" for step in jobs["python-dist"]["steps"]
    )
    fixture = Path(ROOT, "docs", "releases", "test-release", "notes.json")
    folder = tmp_path / "docs" / "releases" / "9.9.9"
    folder.parent.mkdir(parents=True)
    fixture_dir = folder.parent / "test-release"
    fixture_dir.mkdir()
    shutil.copy(fixture, fixture_dir)
    (tmp_path / "scripts").mkdir()
    shutil.copy(Path(ROOT, "scripts", "release_notes.py"), tmp_path / "scripts")
    row_job = jobs["release-note-row"]
    gate_job = jobs["python-dist"]
    gate = "Check the 20-language release notes"

    missing = _run_release_step(gate_job, gate, tmp_path)
    assert missing.returncode == 1 and "does not exist" in missing.stderr
    asset = tmp_path / "dist" / "ragon-9.9.9-release-notes.json"
    assert not asset.exists()

    folder.mkdir()
    for locale in row_job["strategy"]["matrix"]["locale"]:
        result = _run_release_step(row_job, "Load the test release row", tmp_path, LOCALE=locale)
        assert result.returncode == 0, result.stderr
        result = _run_release_step(row_job, "Check the release notes row", tmp_path, LOCALE=locale)
        assert result.returncode == 0, result.stderr
        (tmp_path / f"{locale}.md").rename(folder / f"{locale}.md")

    result = _run_release_step(gate_job, gate, tmp_path)
    assert result.returncode == 0, result.stderr
    assert json.loads(asset.read_text(encoding="utf-8")) == _test_release()


def test_the_command_line_checks_a_bundle_and_fails_on_a_missing_language(
    notes, tmp_path, monkeypatch
):
    folder = _bundle(tmp_path)
    monkeypatch.setattr(notes, "ROOT", tmp_path)
    assert notes.main(["--check-bundle", "9.9.9"]) == 0
    (folder / "ja.md").unlink()
    assert notes.main(["--check-bundle", "9.9.9"]) == 1


@pytest.mark.parametrize(
    "edit, expected",
    [
        (lambda text: text.replace("{count}", ""), "placeholders differ"),
        (lambda text: text.replace("{count}", "{cnt}"), "placeholders differ"),
        (lambda text: text + "\nextra line\n", "lines, English has"),
        (lambda text: _test_release()["en"], "untranslated"),
        (lambda text: text.replace("### Fehlerbehebung", " ###  Fix "), "untranslated"),
        (
            lambda text: text.replace(
                "Die Admin-Oberfläche zeigt Versionshinweise in Ihrer Sprache an.",
                "Admin  shows release notes in your language. ",
            ),
            "untranslated",
        ),
        (
            lambda text: text.replace("(Ein Neustart ist erforderlich.)", "(Restart is required.)"),
            "untranslated",
        ),
        (lambda text: "", "is empty"),
        (lambda text: text.replace("Aktualisieren", "x" * 700), "longer than"),
    ],
)
def test_a_planted_fault_in_one_language_fails(notes, tmp_path, edit, expected):
    folder = _bundle(tmp_path)
    target = folder / "de.md"
    target.write_text(edit(target.read_text(encoding="utf-8")), encoding="utf-8")
    problems = notes.check_bundle(folder)
    assert problems and all("de.md" in p for p in problems)
    assert any(expected in p for p in problems)


def test_a_stray_file_and_a_missing_english_file_fail(notes, tmp_path):
    folder = _bundle(tmp_path)
    (folder / "xx.md").write_text("x", encoding="utf-8")
    (folder / "en.md").unlink()
    problems = notes.check_bundle(folder)
    assert any("en.md is missing" in p for p in problems)
    assert any("xx.md" in p for p in problems)


def test_a_command_line_may_stay_identical_in_every_language(notes, tmp_path):
    assert not notes._has_prose("`ragon update`")
    assert notes._has_prose("Admin now shows the notes")


@pytest.mark.parametrize(
    "extra, expected",
    [
        ("x" * 601, "longer than"),
        ("{bad-name}", "malformed placeholders"),
    ],
)
def test_a_planted_fault_in_english_fails(notes, tmp_path, extra, expected):
    folder = _bundle(tmp_path)
    source = folder / "en.md"
    body = source.read_text(encoding="utf-8")
    source.write_text(body.replace("### Fix", f"### Fix {extra}"), encoding="utf-8")
    problems = notes.check_bundle(folder)
    assert any("en.md line 2" in problem and expected in problem for problem in problems)
