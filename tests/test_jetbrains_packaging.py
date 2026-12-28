"""scripts/jetbrains_package.py and the JetBrains plugin workflow (row IX4d).

A stand-in plugin zip is built in memory; no Gradle, no IDE and no network. The upload is driven
with a fake sender and its request is read back.
"""

import importlib.util
import io
import os
import re
import subprocess
import sys
import zipfile
from pathlib import Path
from typing import Any

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location(
    "jetbrains_package", ROOT / "scripts/jetbrains_package.py"
)
jp = importlib.util.module_from_spec(spec)
sys.modules["jetbrains_package"] = jp
spec.loader.exec_module(jp)

PLUGIN_XML = """<idea-plugin>
  <id>ai.dreamference.ragon</id><name>Ragon</name><version>{version}</version>
  <vendor url="https://example.invalid">dreamference</vendor>
  <description>Ragon in the IDE</description>
  <idea-version since-build="{since}"{until}/>
</idea-plugin>"""


def make_zip(  # noqa: PLR0913 - a test helper with one keyword per knob
    path: Path,
    *,
    version="0.9.11",
    since="253",
    until="",
    extra=None,
    drop_classes=False,
    ident=None,
    top="ragon",
) -> Path:
    xml = PLUGIN_XML.format(
        version=version, since=since, until=f' until-build="{until}"' if until else ""
    )
    if ident:
        xml = xml.replace("ai.dreamference.ragon", ident)
    if not since:
        xml = re.sub(r"<idea-version[^>]*/>", "", xml)
    jar = io.BytesIO()
    with zipfile.ZipFile(jar, "w") as j:
        j.writestr("META-INF/plugin.xml", xml)
        if not drop_classes:
            j.writestr("ai/dreamference/ragon/ide/Policy.class", b"\xca\xfe")
    with zipfile.ZipFile(path, "w") as z:
        z.writestr(f"{top}/lib/plugin.jar", jar.getvalue())
        z.writestr(f"{top}/lib/core.jar", b"PK\x05\x06" + b"\0" * 18)
        for name, data in (extra or {}).items():
            z.writestr(name, data)
    return path


def test_a_good_plugin_zip_verifies_and_reports_its_descriptor(tmp_path):
    d = jp.verify_zip(make_zip(tmp_path / "p.zip"), "v0.9.11")
    assert (d["id"], d["version"], d["since"], d["until"], d["top"]) == (
        "ai.dreamference.ragon",
        "0.9.11",
        "253",
        "",
        "ragon",
    )


@pytest.mark.parametrize(
    ("kwargs", "message"),
    [
        ({"version": "0.9.10"}, "plugin version is 0.9.10"),
        ({"until": "260.*"}, "until-build"),
        ({"since": ""}, "since-build"),
        ({"ident": "ai.other.plugin"}, "plugin id"),
        ({"version": "nightly"}, "not a release version"),
        ({"extra": {"ragon/lib/kotlin-stdlib-2.2.jar": b"x"}}, "Kotlin standard library"),
        ({"extra": {"ragon/lib/signing.pem": b"x"}}, "secret or key"),
        ({"extra": {"ragon/.env": b"x"}}, "secret or key"),
        ({"extra": {"ragon/lib/notes.txt": b"-----BEGIN PRIVATE KEY-----"}}, "private key"),
        ({"extra": {"other/lib/x.jar": b"x"}}, "one top directory"),
    ],
)
def test_a_bad_plugin_zip_is_refused_with_the_reason(tmp_path, kwargs, message):
    release = kwargs.get("version", "0.9.11")
    if release == "0.9.10":
        release = "0.9.11"
    with pytest.raises(jp.PackagingError, match=message):
        jp.verify_zip(
            make_zip(tmp_path / "p.zip", **kwargs),
            release if kwargs.get("version") != "nightly" else None,
        )


def test_a_zip_without_the_plugin_classes_fails_the_smoke_test_only(tmp_path):
    z = make_zip(tmp_path / "p.zip", drop_classes=True)
    assert jp.verify_zip(z)["version"] == "0.9.11"
    with pytest.raises(jp.PackagingError, match=r"no ai\.dreamference\.ragon\.ide classes"):
        jp.smoke(z)


def test_a_file_that_is_not_a_zip_is_refused(tmp_path):
    p = tmp_path / "p.zip"
    p.write_text("no")
    with pytest.raises(jp.PackagingError, match="not a zip"):
        jp.verify_zip(p)


def test_smoke_unpacks_and_counts_classes(tmp_path):
    assert jp.smoke(make_zip(tmp_path / "p.zip"), "0.9.11")["classes"] == 1


def test_package_names_the_asset_and_writes_a_matching_checksum(tmp_path):
    out = tmp_path / "dist"
    dest = jp.package(make_zip(tmp_path / "p.zip"), out, "0.9.11")
    assert dest.name == "ragon-jetbrains-0.9.11.zip"
    digest, name = (out / "ragon-jetbrains-0.9.11.zip.sha256").read_text().split()
    assert (digest, name) == (jp.sha256_of(dest), dest.name)


def test_the_checked_in_plugin_version_is_a_release_version_and_a_mismatch_is_refused():
    have = jp.plugin_version()
    assert jp.check_version("v" + have) == have
    with pytest.raises(jp.PackagingError, match=r"the release is 9\.9\.9"):
        jp.check_version("9.9.9")


@pytest.mark.parametrize(
    ("text", "channel"),
    [
        ("0.9.11", ""),
        ("v0.9.11", ""),
        ("0.9.11-rc.1", "rc"),
        ("1.0.0-beta2", "beta2"),
        ("0.9.11-EAP", "eap"),
        ("0.9.11.1", ""),
        ("0.9.11.1-rc.2", "rc"),
    ],
)
def test_the_channel_comes_from_the_prerelease_tail(text, channel):
    assert jp.parse_version(text)[1] == channel


@pytest.mark.parametrize("text", ["0.9", "latest", "0.9.11.1.2", "0.9.11.", "0.9.11.x", ""])
def test_a_non_release_version_is_refused(text):
    with pytest.raises(jp.PackagingError):
        jp.parse_version(text)


def test_publish_is_a_dry_run_by_default_and_sends_nothing(tmp_path):
    sent = []
    plan = jp.publish(make_zip(tmp_path / "p.zip"), "0.9.11", environ={}, send=sent.append)
    assert sent == [] and plan["uploaded"] is False and plan["channel"] == "default"
    assert plan["url"].startswith("https://plugins.jetbrains.com/") and len(plan["sha256"]) == 64


def test_an_upload_without_the_token_is_refused_before_anything_is_sent(tmp_path):
    sent = []
    with pytest.raises(jp.PackagingError, match="JETBRAINS_MARKETPLACE_TOKEN is not set"):
        jp.publish(
            make_zip(tmp_path / "p.zip"), "0.9.11", upload=True, environ={}, send=sent.append
        )
    assert sent == []


def test_an_upload_carries_the_token_channel_and_file_and_never_prints_the_token(tmp_path, capsys):
    z = make_zip(tmp_path / "p.zip", version="0.9.11-rc.1")
    sent = []
    plan = jp.publish(
        z,
        "0.9.11-rc.1",
        upload=True,
        environ={"JETBRAINS_MARKETPLACE_TOKEN": "tok-123"},
        send=lambda r: sent.append(r) or 200,
    )
    req = sent[0]
    assert plan["uploaded"] is True and plan["channel"] == "rc"
    assert req.get_method() == "POST" and req.get_header("Authorization") == "Bearer tok-123"
    body = req.data.decode("latin-1")
    assert 'name="xmlId"\r\n\r\nai.dreamference.ragon' in body
    assert 'name="channel"\r\n\r\nrc' in body
    assert 'filename="p.zip"' in body
    assert "tok-123" not in str(plan)


def test_a_stable_release_sends_no_channel_field(tmp_path):
    req = jp.upload_request(make_zip(tmp_path / "p.zip"), "t", "")
    assert b'name="channel"' not in req.data


def test_a_refusing_marketplace_is_an_error_not_a_success(tmp_path):
    with pytest.raises(jp.PackagingError, match="HTTP 403"):
        jp.publish(
            make_zip(tmp_path / "p.zip"),
            "0.9.11",
            upload=True,
            environ={"JETBRAINS_MARKETPLACE_TOKEN": "t"},
            send=lambda r: 403,
        )


def test_the_command_line_publishes_a_dry_run_and_reports_errors(tmp_path, capsys):
    z = make_zip(tmp_path / "p.zip")
    assert jp.main(["publish", str(z), "--version", "0.9.11"]) == 0
    assert '"uploaded": false' in capsys.readouterr().out
    assert jp.main(["verify", str(z), "--version", "0.9.12"]) == 1
    assert "the release is 0.9.12" in capsys.readouterr().err
    assert jp.main(["publish", str(z)]) == 1


def test_the_command_line_never_uploads_without_the_flag(tmp_path, monkeypatch):
    monkeypatch.setattr(jp, "_send", lambda r: pytest.fail("a network call"))
    monkeypatch.setenv("JETBRAINS_MARKETPLACE_TOKEN", "t")
    assert jp.main(["publish", str(make_zip(tmp_path / "p.zip")), "--version", "0.9.11"]) == 0


# ---- the workflow and the build files ----

WORKFLOW = ROOT / ".github/workflows/jetbrains-plugin.yml"


def workflow() -> dict:
    data = yaml.safe_load(WORKFLOW.read_text())
    data["on"] = data.pop(True, data.get("on"))
    return data


def test_the_workflow_never_starts_by_itself():
    assert set(workflow()["on"]) == {"workflow_dispatch", "workflow_call"}


def test_the_smoke_test_runs_on_linux_macos_and_windows():
    smoke = workflow()["jobs"]["smoke"]
    assert {o.split("-")[0] for o in smoke["strategy"]["matrix"]["os"]} == {
        "ubuntu",
        "macos",
        "windows",
    }
    assert smoke["strategy"]["fail-fast"] is False


def test_only_the_real_upload_enters_the_release_environment_and_the_dry_run_has_no_secret():
    jobs = workflow()["jobs"]
    assert jobs["publish"]["environment"] == "release"
    assert jobs["publish"]["if"] == (
        "${{ !cancelled() && inputs.upload && needs.build.result == 'success' "
        "&& needs.smoke.result == 'success' }}"
    )
    assert "environment" not in jobs["publish-dry-run"]
    assert "--upload" not in WORKFLOW.read_text().split("publish-dry-run:")[1].split("publish:")[0]
    assert (
        "secrets."
        not in WORKFLOW.read_text().split("publish-dry-run:")[1].split("# Only a real")[0]
    )
    assert (
        set(jobs["publish"]["needs"]) == {"build", "smoke"} == set(jobs["publish-dry-run"]["needs"])
    )


def test_no_input_is_interpolated_into_a_shell_line():
    for number, line in enumerate(WORKFLOW.read_text().splitlines(), 1):
        if "${{ inputs." in line:
            assert re.match(
                r"\s+(VERSION|UPLOAD): \$\{\{ inputs\.\w+", line
            ) or line.lstrip().startswith(("group:", "if:", "#", "description")), number


def test_the_gradle_build_never_sees_the_signing_secrets():
    """Red-team D2: the signing key belongs to the signing job alone (see test_ide_red_team_fixes.py)."""
    gradle = (ROOT / "ide/jetbrains/plugin/build.gradle.kts").read_text()
    for name in (
        "JETBRAINS_CERTIFICATE_CHAIN",
        "JETBRAINS_PRIVATE_KEY",
        "JETBRAINS_PRIVATE_KEY_PASSWORD",
    ):
        assert name not in gradle
    assert "BEGIN" not in gradle
    assert 'id = "ai.dreamference.ragon"' in gradle and jp.PLUGIN_ID == "ai.dreamference.ragon"
    assert "untilBuild = provider { null }" in gradle


SIGNING_INPUTS = (
    "JETBRAINS_CERTIFICATE_CHAIN",
    "JETBRAINS_PRIVATE_KEY",
    "JETBRAINS_PRIVATE_KEY_PASSWORD",
)


@pytest.mark.skipif(sys.platform == "win32", reason="runs Ubuntu jetbrains-plugin.yml bash steps")
@pytest.mark.parametrize("name", SIGNING_INPUTS)
@pytest.mark.parametrize("missing", [None, "", "  "])
def test_protected_signing_requires_each_nonblank_input(tmp_path, name, missing):
    jobs = workflow()["jobs"]
    steps = jobs["publish"]["steps"]
    signing = next(step for step in steps if SIGNING_INPUTS[0] in step.get("env", {}))
    env = dict.fromkeys(SIGNING_INPUTS, "fixture")
    if missing is None:
        del env[name]
    else:
        env[name] = missing
    result = subprocess.run(["bash", "-c", signing["run"]], env=env, cwd=tmp_path, check=False)
    assert result.returncode == 1
    assert not (tmp_path / "release-input").exists()


def test_upload_requires_verification_of_the_same_signed_artifact():
    jobs = workflow()["jobs"]
    for job in ("build", "smoke", "publish-dry-run"):
        assert not any(key in str(jobs[job]) for key in SIGNING_INPUTS)
        assert ":plugin:signPlugin" not in str(jobs[job])
    steps = jobs["publish"]["steps"]
    signing = next(step for step in steps if step.get("id") == "sign")
    upload = next(step for step in steps if "--upload" in step.get("run", ""))
    assert steps.index(signing) < steps.index(upload)
    assert "continue-on-error" not in signing and "if" not in upload
    script = signing["run"]
    assert script.index('sign -in "dist/ragon-jetbrains-$VERSION.zip"') < script.index("verify -in")
    assert "-out release-input/plugin-signed.zip" in script
    assert 'verify -in release-input/plugin-signed.zip -cert "$keydir/chain.pem"' in script
    assert "publish release-input/plugin-signed.zip" in upload["run"]


# ---- the release's upload, from release.yml's own call to the last job ----

RELEASE = ROOT / ".github/workflows/release.yml"
SECRETS = ("JETBRAINS_MARKETPLACE_TOKEN", *SIGNING_INPUTS)
CONFIGURED = dict.fromkeys(SECRETS, "fixture")
SKIP_NOTICE = "::notice::Skipping JetBrains Marketplace upload because JETBRAINS_MARKETPLACE_TOKEN is missing."
UPLOAD_JOBS = {"marketplace-token", "build", "smoke", "publish"}
TOKEN = re.compile(
    r"\s*(?:(?P<text>'[^']*')|(?P<op>&&|\|\||==|!=|[!(),])|(?P<name>[A-Za-z_][\w.-]*))"
)
PYTHON_OPS = {"&&": " and ", "||": " or ", "!": " not "}


def expression(source: Any, names: dict, status: dict | None = None) -> Any:
    """The value of a workflow expression: the operators and functions these two files use."""
    if not isinstance(source, str) or not source.startswith("${{"):
        return source
    text = source.removeprefix("${{").removesuffix("}}").strip()
    calls = {"contains": lambda where, what: what in where, **(status or {})}
    values: list[Any] = []
    out, at = "", 0
    while at < len(text):
        m = TOKEN.match(text, at)
        assert m, f"unsupported expression: {text[at:]!r}"
        at = m.end()
        if m["op"]:
            out += PYTHON_OPS.get(m["op"], m["op"])
        elif m["name"] and text[at : at + 1] == "(":
            out += f"calls[{m['name']!r}]"
        else:
            values.append(m["text"][1:-1] if m["text"] else names.get(m["name"]))
            out += f"values[{len(values) - 1}]"
    return eval(out, {"__builtins__": {}}, {"calls": calls, "values": values})


def job_runs(condition: Any, names: dict, ancestors: list[str]) -> bool:
    """GitHub's rule: without a status function an `if` also needs success of every ancestor."""
    status = {
        "success": lambda: all(result == "success" for result in ancestors),
        "failure": lambda: "failure" in ancestors,
        "cancelled": lambda: "cancelled" in ancestors,
        "always": lambda: True,
    }
    wanted = bool(expression(condition, names, status))
    if re.search(r"\b(success|failure|cancelled|always)\(\)", str(condition)):
        return wanted
    return wanted and status["success"]()


def run_token_step(job: dict, names: dict, tmp: Path) -> tuple[dict, str]:
    """Run the token job's one step with bash; returns the job's outputs and what it logged."""
    (step,) = job["steps"]
    output = tmp / "github-output"
    output.write_text("")
    env = {key: expression(value, names) or "" for key, value in step["env"].items()}
    result = subprocess.run(
        ["bash", "-eo", "pipefail", "-c", step["run"]],
        env={"PATH": os.environ["PATH"], "GITHUB_OUTPUT": str(output), **env},
        capture_output=True,
        text=True,
        check=True,
    )
    written = dict(line.split("=", 1) for line in output.read_text().splitlines())
    steps = {f"steps.{step['id']}.outputs.{key}": value for key, value in written.items()}
    return {key: expression(value, steps) for key, value in job["outputs"].items()}, result.stdout


def run_plugin_workflow(
    inputs: dict, secrets: dict, tmp: Path, fail: str = ""
) -> tuple[dict[str, str], str]:
    """Walk jetbrains-plugin.yml's jobs; returns each job's result and the token step's log."""
    names = {f"inputs.{key}": value for key, value in inputs.items()}
    names |= {f"secrets.{key}": value for key, value in secrets.items()}
    results: dict[str, str] = {}
    before: dict[str, set[str]] = {}
    log = ""
    for name, job in workflow()["jobs"].items():
        needs = [job["needs"]] if isinstance(job.get("needs"), str) else job.get("needs", [])
        before[name] = set(needs).union(*(before[need] for need in needs))
        if not job_runs(job.get("if", True), names, [results[a] for a in before[name]]):
            results[name] = "skipped"
        else:
            results[name] = "failure" if name == fail else "success"
            if name == "marketplace-token":
                outputs, log = run_token_step(job, names, tmp)
                names |= {f"needs.{name}.outputs.{key}": value for key, value in outputs.items()}
        names[f"needs.{name}.result"] = results[name]
    return results, log


def run_release(
    tmp: Path, environment: dict, *, released: str = "success", **chosen: Any
) -> tuple[dict[str, str] | None, str]:
    """Dispatch release.yml: None when it does not call the plugin workflow, else its results."""
    release = yaml.safe_load(RELEASE.read_text())
    dispatch = release[True]["workflow_dispatch"]["inputs"]
    inputs = {key: value.get("default") for key, value in dispatch.items()} | chosen
    names = {f"inputs.{key}": value for key, value in inputs.items()}
    if inputs["version"] == "0.9.12":
        assert "inputs.version != '0.9.12'" in release["jobs"]["validate"]["if"]
        released = "skipped"
    names["needs.release.result"] = released
    job = release["jobs"]["jetbrains-marketplace"]
    assert job["needs"] == ["release"]
    # A job before `release` may be skipped (the Mac clients) without stopping the upload.
    if not job_runs(job["if"], names, [released, "skipped"]):
        return None, ""
    call = workflow()["on"]["workflow_call"]
    given = {key: expression(value, names) for key, value in job["with"].items()}
    called = {key: value.get("default") for key, value in call["inputs"].items()} | given
    # The called job reads an environment secret only when the caller passes its name.
    passed = job.get("secrets", {})
    assert set(passed) <= set(call["secrets"])
    assert all(value == f"${{{{ secrets.{key} }}}}" for key, value in passed.items())
    secrets = {key: environment.get(key, "") for key in passed}
    return run_plugin_workflow(called, secrets, tmp)


@pytest.mark.skipif(sys.platform == "win32", reason="runs Ubuntu jetbrains-plugin.yml bash steps")
@pytest.mark.parametrize("version", ["0.9.11.1", "0.9.12.1"])
def test_a_stable_release_uploads_the_plugin_when_the_token_is_set(tmp_path, version):
    results, log = run_release(tmp_path, CONFIGURED, version=version)
    assert {name for name, result in results.items() if result == "success"} == UPLOAD_JOBS
    assert results["publish-dry-run"] == "skipped"
    assert SKIP_NOTICE not in log


@pytest.mark.skipif(sys.platform == "win32", reason="runs Ubuntu jetbrains-plugin.yml bash steps")
@pytest.mark.parametrize("token", [None, "", " \n\t"])
def test_a_release_without_the_token_says_so_and_skips_the_upload(tmp_path, token):
    environment = {**CONFIGURED, "JETBRAINS_MARKETPLACE_TOKEN": token or ""}
    if token is None:
        del environment["JETBRAINS_MARKETPLACE_TOKEN"]
    results, log = run_release(tmp_path, environment, version="0.9.12.1")
    assert results.pop("marketplace-token") == "success"
    assert set(results.values()) == {"skipped"}
    assert SKIP_NOTICE in log.splitlines()


def test_the_release_passes_every_secret_the_upload_reads():
    passed = yaml.safe_load(RELEASE.read_text())["jobs"]["jetbrains-marketplace"]["secrets"]
    read = set(re.findall(r"secrets\.(\w+)", WORKFLOW.read_text()))
    assert set(passed) == read == set(SECRETS) == set(workflow()["on"]["workflow_call"]["secrets"])


@pytest.mark.parametrize(
    "chosen",
    [
        {"version": "0.9.12"},
        {"version": "0.9.12", "draft": True},
        {"version": "0.9.12-rc.1", "prerelease": True},
        {"version": "0.9.12-rc.1"},
        {"version": "0.9.12", "released": "failure"},
        {"version": "0.9.12", "released": "skipped"},
    ],
)
def test_only_a_published_stable_release_calls_the_upload(tmp_path, chosen):
    assert run_release(tmp_path, CONFIGURED, **chosen) == (None, "")


def test_a_dry_run_by_hand_builds_smokes_and_prints_without_the_token_check(tmp_path):
    results, _ = run_plugin_workflow({"version": "0.9.12", "upload": False}, {}, tmp_path)
    ran = {name for name, result in results.items() if result == "success"}
    assert ran == {"build", "smoke", "publish-dry-run"}


@pytest.mark.skipif(sys.platform == "win32", reason="runs Ubuntu jetbrains-plugin.yml bash steps")
@pytest.mark.parametrize("fail", ["build", "smoke"])
@pytest.mark.parametrize("upload", [True, False])
def test_a_failed_build_or_smoke_test_publishes_nothing(tmp_path, fail, upload):
    inputs = {"version": "0.9.12", "upload": upload}
    results, _ = run_plugin_workflow(inputs, CONFIGURED, tmp_path, fail)
    assert results[fail] == "failure"
    assert results["publish"] == results["publish-dry-run"] == "skipped"


def workflow_step(path: Path, job: str, text: str) -> str:
    steps = yaml.safe_load(path.read_text())["jobs"][job]["steps"]
    (script,) = [step["run"] for step in steps if text in step.get("run", "")]
    return script


def bash(script: str, version: str, cwd: Path) -> subprocess.CompletedProcess:
    env = {
        "PATH": os.environ["PATH"],
        "VERSION": version,
        "TAG": f"v{version}",
        "PRERELEASE": str("-" in version).lower(),
    }
    return subprocess.run(
        ["bash", "-eo", "pipefail", "-c", script],
        env=env,
        cwd=cwd,
        capture_output=True,
        text=True,
        check=False,
    )


@pytest.mark.skipif(sys.platform == "win32", reason="runs Ubuntu release.yml bash steps")
@pytest.mark.parametrize(
    ("version", "accepted"),
    [
        ("0.9.12", True),
        ("0.9.12.1", True),
        ("0.9.12-rc.1", True),
        ("0.9.12.1-rc.2", True),
        ("0.9", False),
        ("0.9.12.", False),
        ("0.9.12.1.2", False),
        ("0.9.12.x", False),
        ("latest", False),
    ],
)
def test_the_release_and_the_plugin_accept_the_same_versions(tmp_path, version, accepted):
    release = bash(workflow_step(RELEASE, "validate", "refs/tags/$TAG"), version, tmp_path)
    plugin = bash(workflow_step(WORKFLOW, "build", "must be a release version"), version, tmp_path)
    try:
        packaging = jp.parse_version(version)[0] == version
    except jp.PackagingError:
        packaging = False
    assert (release.returncode == 0, plugin.returncode == 0, packaging) == (accepted,) * 3


@pytest.mark.skipif(sys.platform == "win32", reason="runs Ubuntu jetbrains-plugin.yml bash steps")
@pytest.mark.parametrize("version", ["0.9.11.1", "0.9.12.1"])
def test_the_workflow_steps_carry_the_release_version_to_the_marketplace(tmp_path, version):
    built = tmp_path / "ide/jetbrains/plugin/build/distributions"
    built.mkdir(parents=True)
    make_zip(built / "plugin.zip", version=version)
    (tmp_path / "scripts").mkdir()
    script = (ROOT / "scripts/jetbrains_package.py").read_text()
    (tmp_path / "scripts/jetbrains_package.py").write_text(script)
    gradle = workflow_step(WORKFLOW, "build", ":plugin:buildPlugin")
    assert gradle.endswith('-PpluginVersion="$VERSION"')
    for job, command in (("build", "package"), ("smoke", "smoke"), ("publish-dry-run", "publish")):
        step = workflow_step(WORKFLOW, job, f"jetbrains_package.py {command}")
        result = bash(step, version, tmp_path)
        assert result.returncode == 0, result.stderr
    sent = []
    plan = jp.publish(
        tmp_path / f"dist/ragon-jetbrains-{version}.zip",
        version,
        upload=True,
        environ=CONFIGURED,
        send=lambda request: sent.append(request) or 200,
    )
    assert (plan["version"], plan["channel"], plan["uploaded"]) == (version, "default", True)
    assert len(sent) == 1 and b'name="channel"' not in sent[0].data
