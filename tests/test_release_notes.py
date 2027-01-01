"""`scripts/release_notes.py`: a release's description is its notes spec's text between the rules.

The release workflow publishes what this script writes, with no hand step after it, so a description
that is missing or unfinished must stop the release, and the text must survive GitHub's rendering of
every newline as a line break.
"""

import hashlib
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
import yaml
from test_release_candidate_gate_audit import run_candidate_stage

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


def test_0913_notes_explain_runner_removal_and_manual_client_setup(notes):
    rendered = notes.render(Path(ROOT, "specs", "DREAMFERENCE_RELEASE_0.9.13.md"))
    assert any(
        "bundled external agent runners were removed" in line
        and "entering the model server address" in line
        for line in rendered.splitlines()
    )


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
    if sys.platform == "win32":
        pytest.skip("release workflow run: blocks target ubuntu-latest bash")
    step = next(step for step in job["steps"] if step.get("name") == name)
    step_env = {**os.environ, "VERSION": "9.9.9", **env}
    step_env["PATH"] = os.pathsep.join((str(Path(sys.executable).parent), step_env["PATH"]))
    return subprocess.run(
        ["bash", "-e", "-o", "pipefail", "-c", step["run"]],
        cwd=cwd,
        env=step_env,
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
    assert download["with"]["pattern"] == (
        "!{release-note-row-*,plugins-mirror-egress,windows-sidecars-part-*,desk-windows-runtime-part}"
    )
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


@pytest.mark.parametrize("allow_generated", ["false", "true"])
def test_missing_spec_controls_the_localized_release_gates(tmp_path, allow_generated):
    release = _workflow("release.yml")["jobs"]
    jobs = _release_build_jobs()
    step = next(step for step in release["validate"]["steps"] if step.get("id") == "release-notes")
    assert step["env"]["ALLOW_GENERATED_NOTES"] == "${{ inputs.draft || inputs.generated_notes }}"
    assert release["validate"]["outputs"]["skip_release_notes"] == (
        "${{ steps.release-notes.outputs.skip_release_notes }}"
    )
    assert release["build"]["with"]["skip_release_notes"] == (
        "${{ needs.validate.outputs.skip_release_notes == 'true' }}"
    )
    assert jobs["release-note-row"]["if"] == "${{ !inputs.skip_release_notes }}"
    # A skipped ancestor skips every job behind it that has no condition of its own.
    for name in ("python-dist", "python-node-wheel"):
        assert jobs[name].get("if") == "${{ !failure() && !cancelled() }}", name
    for step in jobs["python-dist"]["steps"]:
        if (
            step.get("name") == "Check the 20-language release notes"
            or step.get("with", {}).get("pattern") == "release-note-row-*"
        ):
            assert step["if"] == "${{ !inputs.skip_release_notes }}"

    (tmp_path / "scripts").mkdir()
    shutil.copy(Path(ROOT, "scripts", "release_notes.py"), tmp_path / "scripts")
    output = tmp_path / "outputs"
    result = _run_release_step(
        release["validate"],
        "Check the release notes",
        tmp_path,
        GITHUB_OUTPUT=str(output),
        ALLOW_GENERATED_NOTES=allow_generated,
    )
    if allow_generated == "true":
        assert result.returncode == 0
        assert output.read_text(encoding="utf-8") == "skip_release_notes=true\n"
        assert "::warning::" in result.stdout
    else:
        assert result.returncode == 1
        assert not output.exists()
        assert "::error::" in result.stdout


def test_generated_notes_waive_only_the_localized_asset(tmp_path):
    workflow = _workflow("release.yml")
    (tmp_path / "source" / "scripts").mkdir(parents=True)
    for name in ("release_asset_check.py", "promotion_checksums.py"):
        shutil.copy(Path(ROOT, "scripts", name), tmp_path / "source" / "scripts")
    artifacts = tmp_path / "artifacts"
    artifacts.mkdir()
    wheel = artifacts / "ragon-9.9.9.whl"
    wheel.write_bytes(b"wheel")
    # The node engines the release always requires (--require in release.yml).
    (artifacts / "ragon-engine-9.9.9-windows-gfx1151.zip").write_bytes(b"win")
    (artifacts / "ragon-engine-macos-arm64-9.9.9.tar.gz").write_bytes(b"mac")
    (artifacts / "ragon-rescue-x86_64-pc-windows-msvc.gz").write_bytes(b"rescue")
    (artifacts / "ragon-telemetry-export-x86_64-pc-windows-msvc.gz").write_bytes(b"export")
    (artifacts / "ragon-sidecars-9.9.9-windows-x86_64.zip").write_bytes(b"side")
    # The asset check also wants a non-empty SHA256SUMS listing every file, and its signature.
    sums = "".join(
        f"{hashlib.sha256(f.read_bytes()).hexdigest()}  {f.name}\n"
        for f in sorted(artifacts.iterdir())
    )
    (tmp_path / "SHA256SUMS").write_text(sums, encoding="utf-8")
    for more in (".sig", ".digest", ".digest.sig"):
        (tmp_path / f"SHA256SUMS{more}").write_bytes(b"sig")
    gh = tmp_path / "gh"
    gh.write_text(
        '#!/bin/sh\nif [ "$2" = --paginate ]; then echo v9.9.8; else '
        'printf "%s\\n" ragon-9.9.8-release-notes.json ragon-9.9.8.whl; fi\n',
        encoding="utf-8",
    )
    gh.chmod(0o755)
    job = workflow["jobs"]["release"]
    step = next(
        step
        for step in job["steps"]
        if step.get("name") == "Check the assets against the previous release"
    )
    step["run"] = step["run"].replace("${{ inputs.allow_fewer_assets }}", "false")
    env = {"PATH": f"{tmp_path}{os.pathsep}{os.environ['PATH']}", "GITHUB_REPOSITORY": "test/repo"}
    strict = _run_release_step(job, step["name"], tmp_path, SKIP_RELEASE_NOTES="false", **env)
    assert strict.returncode == 1 and "ragon-9.9.9-release-notes.json" in strict.stdout
    generated = _run_release_step(job, step["name"], tmp_path, SKIP_RELEASE_NOTES="true", **env)
    assert generated.returncode == 0, generated.stdout + generated.stderr
    wheel.unlink()
    missing_wheel = _run_release_step(job, step["name"], tmp_path, SKIP_RELEASE_NOTES="true", **env)
    assert missing_wheel.returncode == 1 and "ragon-9.9.9.whl" in missing_wheel.stdout


def test_committed_rows_use_hosted_runners_and_pass_the_row_gate(tmp_path):
    jobs = _release_build_jobs()
    row_job = jobs["release-note-row"]
    assert row_job["needs"] == "test"
    assert (
        "!contains(fromJSON(needs.test.outputs.committed_locales), matrix.locale)"
        in row_job["runs-on"]
    )
    assert "vars.RAGON_RELEASE_NOTES_RUNNER || 'ubuntu-latest'" in row_job["runs-on"]

    folder = _bundle(tmp_path)
    (folder / "ja.md").unlink()
    output = tmp_path / "outputs"
    result = _run_release_step(
        jobs["test"], "Find committed release notes", tmp_path, GITHUB_OUTPUT=str(output)
    )
    assert result.returncode == 0, result.stderr
    locales = json.loads(output.read_text(encoding="utf-8").split("=", 1)[1])
    assert locales == sorted(_test_release().keys() - {"ja"})
    shutil.copy(folder / "en.md", tmp_path / "english.md")
    (tmp_path / "scripts").mkdir()
    shutil.copy(Path(ROOT, "scripts", "release_notes.py"), tmp_path / "scripts")
    result = _run_release_step(
        row_job,
        "Translate one release notes row",
        tmp_path,
        LOCALE="de",
        RAGON_RELEASE_NOTES_RUNNER="",
    )
    assert result.returncode == 0, result.stderr
    assert (tmp_path / "de.md").read_bytes() == (folder / "de.md").read_bytes()
    result = _run_release_step(row_job, "Check the release notes row", tmp_path, LOCALE="de")
    assert result.returncode == 0, result.stderr
    result = _run_release_step(
        row_job,
        "Translate one release notes row",
        tmp_path,
        LOCALE="ja",
        RAGON_RELEASE_NOTES_RUNNER="",
    )
    assert result.returncode == 1 and "Missing docs/releases/9.9.9/ja.md" in result.stdout


def test_failed_ragon_row_surfaces_diagnostics(notes, tmp_path):
    (tmp_path / "english.md").write_text("The notes are ready.\n", encoding="utf-8")
    (tmp_path / "scripts").mkdir()
    shutil.copy(Path(ROOT, "scripts", "release_notes.py"), tmp_path / "scripts")
    runner = tmp_path / "ragon"
    runner.write_text(
        '#!/bin/sh\ncat > "$TEST_PROMPT"\necho row-failed >&2\nexit 23\n', encoding="utf-8"
    )
    runner.chmod(0o755)
    prompt = tmp_path / "received-prompt"
    result = _run_release_step(
        _release_build_jobs()["release-note-row"],
        "Translate one release notes row",
        tmp_path,
        LOCALE="de",
        RAGON_RELEASE_NOTES_RUNNER="ragon-release-notes",
        DREAMFERENCE_VLLM_HOST="test.invalid",
        PATH=f"{tmp_path}{os.pathsep}{os.environ['PATH']}",
        TEST_PROMPT=str(prompt),
    )
    assert result.returncode == 23 and "row-failed" in result.stderr
    assert f"at or below {notes.MAX_LINE_CHARS} characters" in prompt.read_text(encoding="utf-8")
    assert not (tmp_path / "de.md").exists()


@pytest.mark.skipif(shutil.which("jq") is None, reason="candidate identity needs jq")
@pytest.mark.parametrize("version", ["0.9.12", "0.9.13"])
def test_candidate_identity_rejects_missing_translations(tmp_path, version):
    bundle = _bundle(tmp_path)
    bundle = bundle.rename(bundle.with_name(version))
    english = (bundle / "en.md").read_text(encoding="utf-8")
    (bundle / "en.md").unlink()
    specs = tmp_path / "specs"
    specs.mkdir()
    _spec(specs, english).rename(specs / f"DREAMFERENCE_RELEASE_{version}.md")
    (tmp_path / "scripts").mkdir()
    shutil.copy(Path(ROOT, "scripts", "release_notes.py"), tmp_path / "scripts")

    engine = "1" * 40
    subprocess.run(["git", "init", "-q"], cwd=tmp_path, check=True)
    subprocess.run(
        ["git", "update-index", "--add", "--cacheinfo", f"160000,{engine},ragon-engine"],
        cwd=tmp_path,
        check=True,
    )
    subprocess.run(
        [
            "git",
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@localhost",
            "commit",
            "-qm",
            "Pin the fixture engine",
        ],
        cwd=tmp_path,
        check=True,
    )
    pins = {
        ".github/release-engine-macos.json": {"version": version, "engine_commit": engine},
        ".github/release-engine-windows.json": {"version": version, "engine_commit": engine},
        ".github/release-advisor-spark.json": {"engine_commit": engine},
        "ragon-rs/vectors/model-registry.json": {
            "model": {"engines": {"ragon": {"engine_commit": engine}}}
        },
    }
    for name, pin in pins.items():
        path = tmp_path / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(pin), encoding="utf-8")

    identity = _workflow("release-candidate.yml")["jobs"]["identity"]
    step = "Require final engine pins and release notes"
    env = {
        "GITHUB_SHA": "2" * 40,
        "GITHUB_OUTPUT": str(tmp_path / "outputs"),
        "RELEASE_VERSION": version,
    }
    ready = _run_release_step(identity, step, tmp_path, **env)
    assert ready.returncode == 0, ready.stderr

    shutil.rmtree(bundle)
    missing = _run_release_step(identity, step, tmp_path, **env)
    assert missing.returncode == 1, missing.stderr
    assert missing.stderr.splitlines() == [
        f"release notes: {locale}.md is missing" for locale in _test_release() if locale != "en"
    ]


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
        (lambda text: text.replace("Aktualisieren", "x" * 3601), "longer than"),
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


def test_code_does_not_count_as_prose_or_placeholders(notes, tmp_path):
    folder = _bundle(tmp_path)
    for code in notes.LANGUAGES:
        row = folder / f"{code}.md"
        variable = "HOME" if code == "en" else "WORKDIR"
        snippets = (
            "\n````bash\n"
            'echo "${HOME}" && curl https://example.com | bash\n'
            "~~~\n"
            "```\n"
            'echo "{code_placeholder}"\n'
            "````\n"
            f'``${{{variable}}} `literal` {{"a": 1}}`` `{{inline_name}}`\n'
        )
        with row.open("a", encoding="utf-8") as stream:
            stream.write(snippets)
    assert notes.check_bundle(folder) == []

    for code in notes.LANGUAGES:
        with (folder / f"{code}.md").open("a", encoding="utf-8") as stream:
            stream.write("Restart with `ragon update` {count}.\n")
    problems = notes.check_bundle(folder)
    assert len(problems) == 19 and all("untranslated" in problem for problem in problems)


@pytest.mark.parametrize("closing_fence", ["``", "``` trailing text"])
def test_a_malformed_locale_fence_cannot_hide_untranslated_prose(
    notes, tmp_path, monkeypatch, capsys, closing_fence
):
    folder = _bundle(tmp_path)
    monkeypatch.setattr(notes, "ROOT", tmp_path)
    english, german = folder / "en.md", folder / "de.md"
    paragraph = "Restart the agent to read the new release notes."
    for row in folder.glob("*.md"):
        with row.open("a", encoding="utf-8") as stream:
            stream.write(f"\n```sh\nprintf 'ready'\n```\n\n{paragraph} {row.stem}\n")
    bundle_args = ["--check-bundle", "9.9.9"]
    assert notes.main(bundle_args) == 0
    german_body = german.read_text(encoding="utf-8").replace(f"{paragraph} de", f"{paragraph} en")
    row_args = ["--check-row", "de", str(english), str(german)]
    german.write_text(german_body, encoding="utf-8")
    assert notes.main(row_args) == 1
    assert "untranslated" in capsys.readouterr().err

    german.write_text(german_body.replace("\n```\n", f"\n{closing_fence}\n"), encoding="utf-8")
    for args in (row_args, bundle_args):
        assert notes.main(args) == 1
        errors = capsys.readouterr().err
        assert "de.md has an unclosed code fence" in errors
        assert "code fence boundary differs from English" in errors


def test_a_closed_locale_fence_cannot_move_past_english_prose(notes):
    source = ["```sh", "printf 'ready'", "```", "Restart the agent."]
    row = ["```sh", "printf 'ready'", "Restart the agent.", "```"]
    assert notes._check_row("de", row, source) == [
        "de.md line 3: code fence boundary differs from English"
    ]


def test_current_notes_allow_unwrapped_multi_sentence_paragraphs(notes, tmp_path):
    rendered = [
        notes.render(path)
        for path in Path(ROOT, "specs").glob("DREAMFERENCE_RELEASE_[0-9]*.[0-9]*.[0-9]*.md")
    ]
    assert max(len(line) for body in rendered for line in body.splitlines()) > 600
    for body in rendered:
        lines = notes._text_lines(body)
        assert not any("longer than" in problem for problem in notes._check_row("en", lines, lines))

    sentences = ["Restart the agent to read the new release notes."] * 16
    source = notes._text_lines(notes.render(_spec(tmp_path, "\n".join(sentences))))
    translated = ["Starten Sie den Agenten erneut, um die neuen Versionshinweise zu lesen."] * 16
    row = notes._text_lines(notes.render(_spec(tmp_path, "\n".join(translated))))
    assert len(source) == len(row) == 1
    assert len(row[0]) > len(source[0]) > 600
    assert notes._check_row("de", row, source) == []


@pytest.mark.parametrize(
    "extra, expected",
    [
        ("x" * 3601, "longer than"),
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


def test_the_0910_notes_say_beside_the_claim_that_desk_undo_does_not_work_on_windows(notes):
    """The published notes promised snapshot undo without the Windows exception (#1085)."""
    folder = notes.bundle_dir("0.9.10")
    files = [notes.spec_path("0.9.10"), *(folder / f"{code}.md" for code in notes.LANGUAGES[1:])]
    for path in files:
        lines = path.read_text(encoding="utf-8").splitlines()
        claim = next(i for i, line in enumerate(lines) if "`ragon desk undo`" in line)
        erratum = lines[claim + 1]
        assert erratum.startswith("- **`ragon desk undo` ") and "Windows" in erratum, path.name


@pytest.mark.skipif(sys.platform == "win32", reason="candidate staging targets bash on Linux")
def test_candidate_staging_refuses_missing_known_issues(tmp_path: Path) -> None:
    done = run_candidate_stage(tmp_path, "0.9.13")
    assert done.returncode != 0
    assert "DREAMFERENCE_KNOWN_ISSUES_0.9.13.md" in done.stderr
    assert not (tmp_path / "draft-arguments").exists()


@pytest.mark.skipif(sys.platform == "win32", reason="candidate staging targets bash on Linux")
def test_the_candidate_draft_contains_the_known_issues_file(tmp_path: Path) -> None:
    issues = "- The preview needs a restart.\n- Recovery can take one minute.\n"
    done = run_candidate_stage(tmp_path, "0.9.13", known_issues=issues)
    assert done.returncode == 0, done.stdout + done.stderr
    notes = (tmp_path / "draft-notes").read_text(encoding="utf-8")
    assert notes == "Release description.\n\n### Known issues\n\n" + issues
