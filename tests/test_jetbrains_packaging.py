"""scripts/jetbrains_package.py and the JetBrains plugin workflow (row IX4d).

A stand-in plugin zip is built in memory; no Gradle, no IDE and no network. The upload is driven
with a fake sender and its request is read back.
"""

import importlib.util
import io
import re
import subprocess
import sys
import zipfile
from pathlib import Path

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
        z.writestr("ragon/lib/plugin.jar", jar.getvalue())
        z.writestr("ragon/lib/core.jar", b"PK\x05\x06" + b"\0" * 18)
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
    ],
)
def test_the_channel_comes_from_the_prerelease_tail(text, channel):
    assert jp.parse_version(text)[1] == channel


@pytest.mark.parametrize("text", ["0.9", "latest", "0.9.11.1", ""])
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
    assert (
        jobs["publish"]["environment"] == "release"
        and jobs["publish"]["if"] == "${{ inputs.upload }}"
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


def test_the_signing_secrets_are_read_from_the_environment_only():
    gradle = (ROOT / "ide/jetbrains/plugin/build.gradle.kts").read_text()
    for name in (
        "JETBRAINS_CERTIFICATE_CHAIN",
        "JETBRAINS_PRIVATE_KEY",
        "JETBRAINS_PRIVATE_KEY_PASSWORD",
    ):
        assert f'environmentVariable("{name}")' in gradle
    assert "BEGIN" not in gradle
    assert 'id = "ai.dreamference.ragon"' in gradle and jp.PLUGIN_ID == "ai.dreamference.ragon"
    assert "untilBuild = provider { null }" in gradle


SIGNING_INPUTS = (
    "JETBRAINS_CERTIFICATE_CHAIN",
    "JETBRAINS_PRIVATE_KEY",
    "JETBRAINS_PRIVATE_KEY_PASSWORD",
)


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
    signing = next(step for step in steps if ":plugin:verifyPluginSignature" in step.get("run", ""))
    upload = next(step for step in steps if "--upload" in step.get("run", ""))
    assert steps.index(signing) < steps.index(upload)
    assert "continue-on-error" not in signing and "if" not in upload
    assert "-PreleaseSigning :plugin:verifyPluginSignature" in signing["run"]
    assert 'cp "dist/ragon-jetbrains-$VERSION.zip" release-input/plugin.zip' in signing["run"]
    assert "publish release-input/plugin-signed.zip" in upload["run"]
    gradle = (ROOT / "ide/jetbrains/plugin/build.gradle.kts").read_text()
    assert 'file("../../release-input/plugin.zip")' in gradle
    assert "inputArchiveFile.set(signArchive.flatMap { it.signedArchiveFile })" in gradle
    assert (
        "listOf(certificateChain, privateKey, password).all { !it.orNull.isNullOrBlank() }"
        in gradle
    )
