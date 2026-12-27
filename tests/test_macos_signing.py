"""The Developer ID signing of the macOS builds, gated on the Apple secrets (docs/dev/macos-signing.md).

The workflows are read, never run: their Bash blocks pass `bash -n` and their shape is asserted.
The gate script runs here with each mix of secrets; the entitlements are read from their plists and,
where Node is installed, from desktop/electron/mac/entitlements.mjs itself.
"""

from __future__ import annotations

import json
import os
import plistlib
import re
import shutil
import signal
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"
MACOS = ROOT / "scripts" / "macos"
SECRETS = (
    "APPLE_DEVELOPER_ID_P12",
    "APPLE_DEVELOPER_ID_P12_PASSWORD",
    "APPLE_TEAM_ID",
    "APPLE_API_KEY_ID",
    "APPLE_API_ISSUER_ID",
    "APPLE_API_KEY_P8",
)
SIGNED = "${{ steps.apple.outputs.sign == 'true' }}"
CLEANUP = "${{ always() && steps.apple.outputs.sign == 'true' }}"
ENVIRONMENT = "${{ inputs.sign && 'release' || '' }}"
JIT = "com.apple.security.cs.allow-jit"
MICROPHONE = "com.apple.security.device.audio-input"


def workflow(name: str) -> dict[str, object]:
    data = yaml.safe_load((WORKFLOWS / name).read_text(encoding="utf-8"))
    assert isinstance(data, dict)
    return data


def trigger(data: dict[str, object]) -> dict[str, object]:
    # PyYAML reads the bare key `on` as True.
    value = data.get("on", data.get(True))  # type: ignore[call-overload]
    assert isinstance(value, dict)
    return value


def build_job(name: str) -> dict[str, object]:
    jobs = workflow(name)["jobs"]
    assert isinstance(jobs, dict)
    # The job that signs: the forge's and the engine's are apart from the jobs that run third-party
    # code (#2851, #3944).
    job = jobs["sign" if name in ("forge-mac.yml", "mac-engine.yml") else "build"]
    assert isinstance(job, dict)
    return job


def steps(name: str) -> list[dict[str, object]]:
    return list(build_job(name)["steps"])  # type: ignore[call-overload]


def names(name: str) -> list[str]:
    return [str(s.get("name", s.get("uses", ""))) for s in steps(name)]


def step(name: str, title: str) -> dict[str, object]:
    return next(s for s in steps(name) if s.get("name") == title)


@pytest.mark.parametrize(
    "name",
    [
        "mac-preview.yml",
        "build-clients.yml",
        "mac-engine.yml",
        "release.yml",
        "release-build.yml",
        "release-dry-run.yml",
    ],
)
@pytest.mark.skipif(
    sys.platform == "win32", reason="workflow run: blocks are validated with POSIX bash -n"
)
def test_every_run_block_parses_with_bash_n(tmp_path: Path, name: str) -> None:
    jobs = workflow(name)["jobs"]
    assert isinstance(jobs, dict)
    blocks = [
        str(step["run"])
        for job in jobs.values()
        for step in job.get("steps", [])
        if "run" in step and step.get("shell") not in ("pwsh", "powershell")
    ]
    assert blocks
    for number, block in enumerate(blocks):
        script = tmp_path / f"run-{number}.sh"
        script.write_text(re.sub(r"\$\{\{[^}]*\}\}", "placeholder", block), encoding="utf-8")
        result = subprocess.run(["bash", "-n", str(script)], capture_output=True, text=True)
        assert result.returncode == 0, f"{name} block {number}: {result.stderr}"


@pytest.mark.skipif(sys.platform == "win32", reason="macOS signing scripts are POSIX bash")
@pytest.mark.parametrize("script", sorted(MACOS.glob("*.sh")), ids=lambda p: p.name)
def test_the_scripts_are_executable_and_parse(script: Path) -> None:
    assert os.access(script, os.X_OK)
    assert script.read_text(encoding="utf-8").startswith("#!/usr/bin/env bash\n")
    assert subprocess.run(["bash", "-n", str(script)], capture_output=True).returncode == 0
    # macOS's own bash is 3.2: nothing of bash 4 that would break there.
    assert not re.search(
        r"\b(mapfile|readarray)\b|declare -A|\$\{[^}]*,,\}", script.read_text(encoding="utf-8")
    )


@pytest.mark.parametrize("name", ["mac-preview.yml", "build-clients.yml"])
def test_the_release_environment_is_asked_for_only_when_signing_is(name: str) -> None:
    assert build_job(name)["environment"] == ENVIRONMENT
    on = trigger(workflow(name))
    call = on["workflow_call"]
    assert isinstance(call, dict)
    assert call["inputs"]["sign"] == {  # type: ignore[index]
        "description": call["inputs"]["sign"]["description"],  # type: ignore[index]
        "type": "boolean",
        "default": False,
    }
    # A push (CI on desktop/mac** or clients/**) has no inputs: no environment, no signing.
    assert "branches" in on["push"]  # type: ignore[operator]


@pytest.mark.parametrize("name", ["mac-preview.yml", "build-clients.yml", "mac-engine.yml"])
def test_every_step_that_reads_an_apple_secret_is_the_gate_or_runs_only_when_signing(
    name: str,
) -> None:
    readers = [s for s in steps(name) if "secrets.APPLE_" in json.dumps(s)]
    assert readers
    gate = step(name, "Apple signing")
    assert gate["id"] == "apple"
    assert gate["run"] == "scripts/macos/signing_gate.sh"
    assert set(gate["env"]) == {"SIGN", *SECRETS}  # type: ignore[arg-type]
    for reader in readers:
        if reader["name"] != "Apple signing":
            assert reader["if"] == SIGNED, reader["name"]
        for key, value in reader.get("env", {}).items():  # type: ignore[attr-defined]
            if key.startswith("APPLE_"):
                assert value == f"${{{{ secrets.{key} }}}}"
    # The secret names, and nothing else Apple, in the job.
    used = set(re.findall(r"secrets\.(APPLE_\w+)", (WORKFLOWS / name).read_text(encoding="utf-8")))
    assert used == set(SECRETS)
    # The keychain goes whatever happened.
    assert step(name, "Remove the Developer ID")["if"] == CLEANUP


def test_no_other_workflow_reads_the_apple_secrets() -> None:
    for path in WORKFLOWS.glob("*.y*ml"):
        if path.name not in {
            "mac-preview.yml",
            "build-clients.yml",
            "mac-engine.yml",
            "forge-mac.yml",
        }:
            assert "APPLE_" not in path.read_text(encoding="utf-8"), path.name


def test_the_clients_are_signed_before_they_are_tested_and_notarised_before_they_are_packaged() -> (
    None
):
    order = names("build-clients.yml")
    sign = order.index("Sign the binaries with the Developer ID")
    assert order.index("Bin directory") < order.index("Apple signing") < sign
    assert sign < order.index("Smoke test") < order.index("Seatbelt takes the network away")
    assert order.index("Notarise the binaries") < order.index("Package")
    assert order[-1] == "Remove the Developer ID"
    assert step("build-clients.yml", "Apple signing")["if"] == "runner.os == 'macOS'"
    assert "scripts/macos/sign_binaries.sh" in str(
        step("build-clients.yml", "Sign the binaries with the Developer ID")["run"]
    )


def test_the_app_is_signed_after_packaging_run_then_stapled_before_the_dmg() -> None:
    order = names("mac-preview.yml")
    assert order.index("Apple signing") < order.index("Bundled binaries")
    assert (
        order.index("Build the app")
        < order.index("Import the Developer ID")
        < order.index("Sign the app with the Developer ID")
        < order.index("Inspect the bundle")
        < order.index("Start the app")
        < order.index("Notarise and staple the app")
        < order.index("Make the dmg")
        < order.index("Sign, notarise and staple the dmg")
    )
    # The dmg uploaded, and so summed into the release's SHA256SUMS, is the stapled one.
    upload = next(
        i for i, s in enumerate(steps("mac-preview.yml")) if "upload-artifact" in str(s.get("uses"))
    )
    dmg_step = order.index("Sign, notarise and staple the dmg")
    assert dmg_step < upload and dmg_step < order.index("Remove the Developer ID")
    app = str(step("mac-preview.yml", "Notarise and staple the app")["run"])
    assert (
        "notarize.sh" in app
        and 'xcrun stapler staple "$APP"' in app
        and 'scripts/macos/assess_app.sh "$APP"' in app
    )
    dmg = str(step("mac-preview.yml", "Sign, notarise and staple the dmg")["run"])
    assert dmg.index("codesign --force") < dmg.index("notarize.sh") < dmg.index("stapler staple")
    assert 'xcrun stapler validate "$mount/Ragon.app"' in dmg
    signing = str(step("mac-preview.yml", "Sign the app with the Developer ID")["run"])
    assert 'node mac/sign.mjs "$APP"' in signing
    assert build_job("mac-preview.yml")["outputs"] == {"signed": "${{ steps.apple.outputs.sign }}"}


def test_the_release_asks_for_signing_and_says_which_mac_app_it_carries() -> None:
    jobs = workflow("release.yml")["jobs"]
    assert isinstance(jobs, dict)
    # The release asks release-build.yml for signing, which hands it to both macOS workflows.
    assert jobs["build"]["uses"] == "./.github/workflows/release-build.yml"
    assert jobs["build"]["with"]["sign"] is True
    build = workflow("release-build.yml")
    built = build["jobs"]
    assert isinstance(built, dict)
    assert built["ragon-clients"]["with"]["sign"] == "${{ inputs.sign }}"
    assert built["desktop-mac"]["with"]["sign"] == "${{ inputs.sign }}"
    # Environment secrets reach a called job through its own `environment`, not from the caller.
    # The release passes no secret down (the engine repository is public); never `inherit`, never
    # a signing secret.
    assert "secrets" not in jobs["build"]
    for called in (built["ragon-clients"], built["desktop-mac"]):
        assert "secrets" not in called
    outputs = trigger(build)["workflow_call"]["outputs"]  # type: ignore[index]
    assert outputs["mac_signed"]["value"] == "${{ jobs.desktop-mac.outputs.signed }}"
    publish = next(s for s in jobs["release"]["steps"] if s.get("name") == "Publish GitHub release")
    assert publish["env"]["MAC_SIGNED"] == "${{ needs.build.outputs.mac_signed }}"
    run = str(publish["run"])
    assert (
        run.index('[[ "$MAC_SIGNED" == "true" ]]')
        < run.index("notarised by Apple")
        < run.index("(preview, unsigned)")
    )


def test_the_windows_certificate_comes_from_the_release_environment_only() -> None:
    windows = workflow("windows.yml")
    called = trigger(windows)["workflow_call"]
    assert isinstance(called, dict)
    assert called["inputs"]["sign"]["default"] is False
    build = workflow("release-build.yml")
    assert build["jobs"]["windows"]["with"]["sign"] == "${{ inputs.sign }}"  # type: ignore[index]
    for file in (windows, build):
        assert "secrets" not in trigger(file)["workflow_call"]  # type: ignore[operator]
    assert "secrets" not in build["jobs"]["windows"]  # type: ignore[index]
    jobs = windows["jobs"]
    assert isinstance(jobs, dict)
    signing = {name for name, job in jobs.items() if "secrets.WINDOWS_SIGNING_" in str(job)}
    assert signing == {"ragon", "desktop"}
    for name in signing:
        assert jobs[name]["environment"] == "${{ inputs.sign && 'release' || '' }}"
    for path in WORKFLOWS.glob("*.y*ml"):
        if path.name != "windows.yml":
            assert "secrets.WINDOWS_SIGNING_" not in path.read_text(encoding="utf-8"), path.name


@pytest.mark.parametrize("ending", ["yml", "yaml"])
@pytest.mark.parametrize(
    ("check", "secret"),
    [
        (test_no_other_workflow_reads_the_apple_secrets, "APPLE_TEAM_ID"),
        (
            test_the_windows_certificate_comes_from_the_release_environment_only,
            "WINDOWS_SIGNING_TOKEN",
        ),
    ],
)
def test_a_workflow_of_either_ending_that_reads_a_signing_secret_is_found(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    check: Callable[[], None],
    secret: str,
    ending: str,
) -> None:
    """GitHub runs `.yaml` workflows too (tracker #3961)."""
    copy = tmp_path / "workflows"
    shutil.copytree(WORKFLOWS, copy)
    monkeypatch.setitem(globals(), "WORKFLOWS", copy)
    check()
    (copy / f"extra.{ending}").write_text(
        f"env:\n  TAKEN: ${{{{ secrets.{secret} }}}}\n", encoding="utf-8"
    )
    with pytest.raises(AssertionError, match=f"extra.{ending}"):
        check()


def run_gate(tmp_path: Path, sign: str, secrets: tuple[str, ...]) -> tuple[int, str, str]:
    output = tmp_path / "output"
    output.write_text("", encoding="utf-8")
    env = {"PATH": os.environ["PATH"], "GITHUB_OUTPUT": str(output), "SIGN": sign}
    env.update(dict.fromkeys(secrets, "x"))
    result = subprocess.run(
        ["bash", str(MACOS / "signing_gate.sh")], env=env, capture_output=True, text=True
    )
    return result.returncode, output.read_text(encoding="utf-8"), result.stdout


@pytest.mark.skipif(sys.platform == "win32", reason="macOS signing gate script is POSIX bash")
def test_the_gate_signs_only_when_asked_and_every_secret_is_set(tmp_path: Path) -> None:
    assert run_gate(tmp_path, "true", SECRETS)[:2] == (0, "sign=true\n")
    # Not asked (a push, a hand run): unsigned whatever is set.
    assert run_gate(tmp_path, "", SECRETS)[:2] == (0, "sign=false\n")
    assert run_gate(tmp_path, "false", ())[:2] == (0, "sign=false\n")
    # Asked, nothing set: today's unsigned preview, with a warning in the run.
    code, output, stdout = run_gate(tmp_path, "true", ())
    assert (code, output) == (0, "sign=false\n")
    assert "::warning::" in stdout
    # Asked, half set: an error naming what is missing, never a silent unsigned build.
    code, output, stdout = run_gate(tmp_path, "true", SECRETS[:3])
    assert (code, output) == (1, "")
    assert "::error::" in stdout and "APPLE_API_KEY_P8" in stdout and "APPLE_TEAM_ID" not in stdout


def test_the_entitlements_are_only_what_the_hardened_runtime_needs() -> None:
    def keys(name: str) -> dict[str, object]:
        return plistlib.loads((MACOS / "entitlements" / name).read_bytes())

    assert keys("codex-code-mode-host.plist") == {JIT: True}
    assert keys("electron-helper.plist") == {JIT: True}
    assert keys("electron-app.plist") == {JIT: True, MICROPHONE: True}
    assert sorted(p.name for p in (MACOS / "entitlements").iterdir()) == [
        "codex-code-mode-host.plist",
        "electron-app.plist",
        "electron-helper.plist",
    ]
    signer = (MACOS / "sign_binaries.sh").read_text(encoding="utf-8")
    assert "--options runtime" in signer and "--timestamp" in signer
    assert 'if [[ "$name" == codex-code-mode-host ]]; then' in signer


def test_the_app_asks_for_the_microphone_in_its_info_plist() -> None:
    forge = (ROOT / "desktop" / "electron" / "forge.config.js").read_text(encoding="utf-8")
    assert "NSMicrophoneUsageDescription:" in forge


def test_osx_sign_is_a_pinned_dependency_of_the_app() -> None:
    package = json.loads(
        (ROOT / "desktop" / "electron" / "package.json").read_text(encoding="utf-8")
    )
    lock = json.loads(
        (ROOT / "desktop" / "electron" / "package-lock.json").read_text(encoding="utf-8")
    )
    pinned = package["devDependencies"]["@electron/osx-sign"]
    assert re.fullmatch(r"\d+\.\d+\.\d+", pinned)
    assert lock["packages"]["node_modules/@electron/osx-sign"]["version"] == pinned


@pytest.mark.skipif(shutil.which("node") is None, reason="needs Node")
def test_each_piece_of_the_app_gets_its_entitlements() -> None:
    app = "/b/out/Ragon-darwin-arm64/Ragon.app"
    frameworks = f"{app}/Contents/Frameworks"
    cases = {
        app: "electron-app.plist",
        f"{app}/Contents/MacOS/Ragon": "electron-app.plist",
        f"{frameworks}/Ragon Helper.app": "electron-app.plist",
        f"{frameworks}/Ragon Helper.app/Contents/MacOS/Ragon Helper": "electron-app.plist",
        f"{frameworks}/Ragon Helper (Renderer).app": "electron-helper.plist",
        f"{frameworks}/Ragon Helper (GPU).app/Contents/MacOS/Ragon Helper (GPU)": "electron-helper.plist",
        f"{frameworks}/Ragon Helper (Plugin).app": "electron-helper.plist",
        f"{app}/Contents/Resources/codex-code-mode-host": "codex-code-mode-host.plist",
        f"{app}/Contents/Resources/ragon": "",
        f"{frameworks}/Electron Framework.framework": "",
        f"{frameworks}/Electron Framework.framework/Versions/A/Libraries/libffmpeg.dylib": "",
        f"{frameworks}/Electron Framework.framework/Versions/A/Helpers/chrome_crashpad_handler": "",
        f"{frameworks}/Squirrel.framework/Versions/A/Resources/ShipIt": "",
    }
    module = ROOT / "desktop" / "electron" / "mac" / "entitlements.mjs"
    script = (
        f"import {{ entitlementsFor }} from {json.dumps(module.as_uri())};"
        f"const files = {json.dumps(list(cases))};"
        "console.log(JSON.stringify(files.map((f) => entitlementsFor(f, 'Ragon'))));"
    )
    found = shutil.which("node")
    if found is None:
        pytest.skip("node is not installed")
    # A `node` found through ~/.local/bin is a link; the conftest refuses to run anything of the
    # install, so run the link's target.
    node = os.path.realpath(found)
    result = subprocess.run(
        [node, "--input-type=module", "-e", script], capture_output=True, text=True, check=True
    )
    answers = json.loads(result.stdout)
    for (file, expected), answer in zip(cases.items(), answers, strict=True):
        if expected:
            assert answer == str(MACOS / "entitlements" / expected), file
        else:
            assert answer == [], file


# --- the scripts run for real against stub codesign and xcrun (audit row 117) -----------------------

_CODESIGN_STUB = """#!/usr/bin/env bash
echo "codesign $*" >> "$STUB_LOG"
[[ " $* " == *" --verify "* && -n "${STUB_VERIFY_FAILS:-}" ]] && exit 1
exit 0
"""
_XCRUN_STUB = """#!/usr/bin/env bash
echo "xcrun $*" >> "$STUB_LOG"
case "$2" in
  submit) printf '{"id":"abc-123","status":"%s"}' "${STUB_NOTARY_STATUS:-Accepted}"
          [[ -n "${STUB_SUBMIT_FAILS:-}" ]] && exit 1 ;;
  log) echo '{"issues":[]}' ;;
esac
exit 0
"""


def _stubs(tmp_path: Path) -> dict[str, str]:
    bin_dir = tmp_path / "stubs"
    bin_dir.mkdir()
    for name, body in (("codesign", _CODESIGN_STUB), ("xcrun", _XCRUN_STUB)):
        (bin_dir / name).write_text(body)
        (bin_dir / name).chmod(0o755)
    env = {
        **os.environ,
        "PATH": f"{bin_dir}:{os.environ['PATH']}",
        "STUB_LOG": str(tmp_path / "calls.log"),
        "MAC_SIGN_IDENTITY": "Developer ID Application: Test",
        "MAC_SIGN_KEYCHAIN": "/tmp/none.keychain",
        "APPLE_TEAM_ID": "TEAM123456",
        "APPLE_API_KEY_ID": "KEYID",
        "APPLE_API_ISSUER_ID": "ISSUER",
        "APPLE_API_KEY_P8": "a2V5",
        "RUNNER_TEMP": str(tmp_path),
    }
    for stale in ("STUB_VERIFY_FAILS", "STUB_NOTARY_STATUS", "STUB_SUBMIT_FAILS"):
        env.pop(stale, None)
    return env


def _calls(tmp_path: Path) -> list[str]:
    log = tmp_path / "calls.log"
    return log.read_text().splitlines() if log.exists() else []


def _sign(tmp_path: Path, names: list[str], **extra: str) -> subprocess.CompletedProcess:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir(exist_ok=True)
    for name in names:
        (bin_dir / name).write_text("binary")
    return subprocess.run(
        ["bash", str(MACOS / "sign_binaries.sh"), str(bin_dir)],
        env={**_stubs(tmp_path), **extra},
        capture_output=True,
        text=True,
    )


def _script_names(script: str, loop_start: str) -> list[str]:
    """The names in the `for name in ...; do` line that starts with ``loop_start``."""
    match = re.search(rf"for name in ({re.escape(loop_start)}[^;\n]*); do", script)
    assert match, loop_start
    return match.group(1).split()


@pytest.mark.skipif(sys.platform == "win32", reason="macOS signing scripts are POSIX bash")
def test_sign_binaries_signs_and_verifies_each_binary_with_the_hardened_runtime(
    tmp_path: Path,
) -> None:
    done = _sign(tmp_path, ["ragon", "codex-code-mode-host", "ragon-search", "ragon-rescue"])
    assert done.returncode == 0, done.stderr
    calls = _calls(tmp_path)
    for name in ("ragon", "codex-code-mode-host", "ragon-search", "ragon-rescue"):
        assert any(
            c.startswith("codesign --force --sign")
            and "--options runtime" in c
            and c.endswith(f"/bin/{name}")
            for c in calls
        )
        assert any("codesign --verify --strict" in c and c.endswith(f"/bin/{name}") for c in calls)
    assert "Signed 4 binaries" in done.stdout


@pytest.mark.skipif(sys.platform == "win32", reason="macOS signing scripts are POSIX bash")
def test_sign_binaries_also_signs_the_automation_binaries(tmp_path: Path) -> None:
    names = ["ragon", "codex-code-mode-host", "ragon-rescue"]
    names += ["ragon-automations", "ragon-automation-run-one"]
    done = _sign(tmp_path, names)
    assert done.returncode == 0, done.stderr
    assert "Signed 5 binaries" in done.stdout


@pytest.mark.skipif(sys.platform == "win32", reason="macOS signing scripts are POSIX bash")
def test_sign_binaries_fails_when_the_signature_does_not_verify(tmp_path: Path) -> None:
    done = _sign(tmp_path, ["ragon", "codex-code-mode-host"], STUB_VERIFY_FAILS="1")
    assert done.returncode != 0
    assert "Signed" not in done.stdout


@pytest.mark.skipif(sys.platform == "win32", reason="macOS signing scripts are POSIX bash")
@pytest.mark.parametrize("missing", ["codex-code-mode-host", "ragon-rescue"])
def test_sign_binaries_fails_when_a_binary_every_mac_client_needs_is_missing(
    tmp_path: Path, missing: str
) -> None:
    names = ["ragon", "codex-code-mode-host", "ragon-rescue"]
    done = _sign(tmp_path, [name for name in names if name != missing])
    assert done.returncode == 1
    assert f"{missing} is missing" in done.stdout


@pytest.mark.skipif(sys.platform == "win32", reason="macOS signing scripts are POSIX bash")
def test_only_the_code_mode_host_gets_the_jit_entitlement(tmp_path: Path) -> None:
    _sign(tmp_path, ["ragon", "codex-code-mode-host"])
    entitled = [
        c for c in _calls(tmp_path) if "--entitlements" in c and c.startswith("codesign --force")
    ]
    assert len(entitled) == 1 and entitled[0].endswith("/codex-code-mode-host")


def _notarize(tmp_path: Path, **extra: str) -> subprocess.CompletedProcess:
    archive = tmp_path / "clients.zip"
    archive.write_bytes(b"zip")
    return subprocess.run(
        ["bash", str(MACOS / "notarize.sh"), str(archive)],
        env={**_stubs(tmp_path), **extra},
        capture_output=True,
        text=True,
    )


@pytest.mark.skipif(sys.platform == "win32", reason="macOS signing scripts are POSIX bash")
@pytest.mark.skipif(shutil.which("jq") is None, reason="notarize.sh reads the verdict with jq")
def test_notarize_exits_zero_only_for_an_accepted_submission(tmp_path: Path) -> None:
    done = _notarize(tmp_path)
    assert done.returncode == 0, done.stderr
    assert any(
        c.startswith("xcrun notarytool submit") and "--wait" in c and "--key-id KEYID" in c
        for c in _calls(tmp_path)
    )
    assert "Notarised: clients.zip (submission abc-123)" in done.stdout


@pytest.mark.skipif(sys.platform == "win32", reason="macOS signing scripts are POSIX bash")
@pytest.mark.skipif(shutil.which("jq") is None, reason="notarize.sh reads the verdict with jq")
@pytest.mark.parametrize(
    "extra",
    [
        {"STUB_NOTARY_STATUS": "Invalid"},
        {"STUB_NOTARY_STATUS": "Rejected", "STUB_SUBMIT_FAILS": "1"},
    ],
)
def test_notarize_fails_and_fetches_the_log_when_apple_does_not_accept(
    tmp_path: Path, extra: dict[str, str]
) -> None:
    done = _notarize(tmp_path, **extra)
    assert done.returncode == 1
    assert "ended with status" in done.stdout
    assert any(c.startswith("xcrun notarytool log abc-123") for c in _calls(tmp_path))


@pytest.mark.skipif(sys.platform == "win32", reason="macOS signing scripts are POSIX bash")
def test_every_binary_the_release_notarises_or_packages_for_the_mac_is_signed_first() -> None:
    signed = set(_script_names((MACOS / "sign_binaries.sh").read_text(), "ragon"))
    staged = set(_script_names((WORKFLOWS / "build-clients.yml").read_text(), "ragon"))
    package = (ROOT / "scripts" / "package_ragon.sh").read_text()
    packaged = set(re.search(r"names=\(([^)]*)\)", package).group(1).split()) | set(
        _script_names(package, "ragon-docs")
    )
    # ragon-delegate is the Linux-only delegation server, packaged only where it is built.
    packaged.discard("ragon-delegate")
    # ragon-node-monitor is the Linux-only systemd unit's binary: never built for the Mac.
    packaged.discard("ragon-node-monitor")
    assert staged <= signed, f"notarised but never signed: {sorted(staged - signed)}"
    assert packaged <= signed, f"packaged but never signed: {sorted(packaged - signed)}"


def _assess(tmp_path: Path, codesign: str, spctl: str) -> subprocess.CompletedProcess:
    """assess_app.sh with `codesign` and `spctl` replaced by the given shell bodies."""
    stubs = tmp_path / "stubs"
    stubs.mkdir(exist_ok=True)
    for name, body in (("codesign", codesign), ("spctl", spctl)):
        (stubs / name).write_text(
            f'#!/bin/sh\necho "{name} $*" >> "{tmp_path}/calls.log"\n{body}\n'
        )
        (stubs / name).chmod(0o755)
    return subprocess.run(
        [str(MACOS / "assess_app.sh"), str(tmp_path / "Ragon.app")],
        env={**os.environ, "PATH": f"{stubs}:{os.environ['PATH']}"},
        capture_output=True,
        text=True,
    )


@pytest.mark.skipif(sys.platform == "win32", reason="macOS signing scripts are POSIX bash")
def test_the_app_assessment_needs_both_a_verified_signature_and_gatekeeper(tmp_path: Path) -> None:
    accept = 'echo "Ragon.app: accepted" >&2'
    done = _assess(tmp_path, "exit 0", accept)
    assert done.returncode == 0, done.stderr
    app = tmp_path / "Ragon.app"
    assert _calls(tmp_path) == [
        f"codesign --verify --deep --strict --verbose=2 {app}",
        f"spctl --assess --type execute -vv {app}",
    ]
    assert _assess(tmp_path, "exit 1", accept).returncode != 0
    refused = _assess(tmp_path, "exit 0", 'echo "Ragon.app: rejected" >&2; exit 3')
    assert refused.returncode != 0 and "rejected" in refused.stderr
    off = _assess(
        tmp_path, "exit 0", 'echo "Ragon.app: accepted"; echo "override=security disabled"'
    )
    assert off.returncode != 0 and "switched off" in off.stderr


def test_the_unsigned_preview_proves_the_assessment_refuses_it() -> None:
    refusal = step("mac-preview.yml", "Gatekeeper refuses the unsigned preview")
    assert refusal["if"] == "${{ steps.apple.outputs.sign != 'true' }}"
    run = str(refusal["run"])
    assert run.index('codesign --verify --deep --strict "$APP"') < run.index("assess_app.sh")
    assert 'if scripts/macos/assess_app.sh "$APP"; then' in run and "exit 1" in run


# A dmg that is a folder, marks kept in files, and a macOS whose `open` starts nothing from an app
# that carries the mark and is not notarised and waits on its dialog, the app's process held. PLAIN_STATUS
# is how the app ends when it runs; OPEN_WORKS=0 is an app that `open` does not start at all.
_DOWNLOAD_STUBS = {
    "mktemp": 'mkdir -p "$STATE/tmp"\nn=0\n'
    'while ! mkdir "$STATE/tmp/$n" 2>/dev/null; do n=$((n + 1)); done\n'
    'echo "$STATE/tmp/$n"\n',
    "hdiutil": '[[ "$1" == attach ]] || exit 0\nfor last; do :; done\n'
    'while [[ "$1" != -mountpoint ]]; do shift; done\ncp -R "$last"/. "$2"/\n',
    "ditto": 'cp -R "$1" "$2" && (cd "$2" && pwd -P) > "$STATE/copied_app"\n',
    "uuidgen": "echo 00000000-0000-0000-0000-000000000000\n",
    "xattr": 'for last; do :; done\ncase "$1" in\n'
    '  -dr) rm "$STATE/marked" ;;\n  -p) cat "$STATE/marked" ;;\n'
    '  -r) echo "$4" > "$STATE/marked" ;;\n  -w) [[ "$last" == *.dmg ]] && echo "$3" > "$STATE/dmg" ;;\n'
    "  *) exit 64 ;;\nesac\n",
    "codesign": "exit 0\n",
    "spctl": '[[ "${SPCTL:-$NOTARISED}" == 1 ]] && { echo "$5: accepted"; exit 0; }\n'
    'echo "$5: rejected"; exit 3\n',
    # A refused open leaves the app's process held and waits on the dialog; an allowed one also has
    # the app's helper. `$STATE/ready` synchronizes background `open` startup with `pgrep`.
    "open": 'if [[ -e "$STATE/marked" && "$BLOCKS" == 1 && "$NOTARISED" != 1 ]]; then\n'
    '  (sleep 30 > /dev/null 2>&1 & echo $! > "$STATE/app")\n'
    '  : > "$STATE/ready"\n'
    "  exec sleep 30 > /dev/null 2>&1\nfi\n"
    'if [[ "$OPEN_WORKS" != 1 ]]; then\n  : > "$STATE/ready"\n  exit 0\nfi\n'
    '(sleep 30 > /dev/null 2>&1 & echo $! > "$STATE/app")\n'
    ': > "$STATE/helper"\n: > "$STATE/ready"\n',
    "killall": "exit 0\n",
    # Every look is answered from `$STATE`, never process-wide `/usr/bin/pgrep`, so concurrent
    # xdist workers neither see nor signal each other's `Ragon.app/Contents/` processes.
    "pgrep": 'live() { [[ -e "$1" ]] && [[ $(ps -o pgid= -p "$(cat "$1")") -eq $STUB_GROUP ]]; }\n'
    'wait_for() { local i=0; while [[ ! -e "$1" && "$i" -lt 200 ]]; do sleep 0.05; i=$((i + 1)); done; }\n'
    'app=$(cat "$STATE/copied_app") || exit 1\n'
    'case "$2" in\n'
    '  "Ragon.app/Contents/Frameworks/Ragon Helper")\n'
    '    wait_for "$STATE/ready"\n'
    '    live "$STATE/app" && [[ -e "$STATE/helper" ]] ;;\n'
    "  Ragon.app/Contents/)\n"
    '    rm -f "$STATE/ready" "$STATE/helper"\n'
    '    live "$STATE/app" || exit 1\n'
    '    cat "$STATE/app"; rm -f "$STATE/app" ;;\n'
    '  "${app#/private}/Contents/Resources/ragon")\n'
    "    i=0\n"
    '    while [[ ! -e "$STATE/bundled" && "$i" -lt 200 ]] && live "$STATE/session_app"; do\n'
    "      sleep 0.05; i=$((i + 1))\n"
    "    done\n"
    '    if live "$STATE/bundled"; then cat "$STATE/bundled"; : > "$STATE/seen"; else exit 1; fi ;;\n'
    "  *) exit 1 ;;\nesac\n",
    "python3": 'if [[ "${1:-}" == */audit_model_server.py ]]; then\n'
    '  echo 9 > "$2"\n  exec sleep 30 > /dev/null 2>&1\nfi\n'
    "exit 1\n",
}
_DOWNLOADED_APP = (
    'echo $$ > "$STATE/session_app"\n'
    'rm -f "$STATE/bundled" "$STATE/seen"\n'
    '[[ -e "$STATE/marked" && "${SPCTL:-}" == 1 && "$NOTARISED" != 1 ]] && kill -9 $$\n'
    '"${0%/MacOS/*}/Resources/ragon" &\n'
    'i=0; while [[ ! -e "$STATE/seen" && "$i" -lt 200 ]]; do sleep 0.05; i=$((i + 1)); done\n'
    "sleep 0.5\n"
    'exit "$PLAIN_STATUS"\n'
)
_DOWNLOADED_RAGON = 'echo $$ > "$STATE/bundled"\nexec sleep 30 > /dev/null 2>&1\n'


@pytest.mark.skipif(sys.platform == "win32", reason="macOS signing scripts are POSIX bash")
@pytest.mark.parametrize(
    "expected,facts,passes,says",
    [
        ("opens", {"NOTARISED": "1"}, True, "The downloaded app opens."),
        ("opens", {}, False, "Gatekeeper refuses"),
        ("opens", {"SPCTL": "1"}, False, "did not open (exit 137)"),
        ("refused", {}, True, "refused, and only for its mark"),
        ("refused", {"NOTARISED": "1"}, False, "accepted an app that is not notarised"),
        ("refused", {"BLOCKS": "0"}, False, "not notarised opened"),
        ("refused", {"PLAIN_STATUS": "1"}, False, "the refusal proves nothing"),
        ("refused", {"OPEN_WORKS": "0"}, False, "does not open without the mark"),
    ],
)
def test_quarantined_browser_download_opens(
    tmp_path: Path, expected: str, facts: dict[str, str], passes: bool, says: str
) -> None:
    """Row #68: open_quarantined.sh's verdicts. mac-preview.yml runs it on the real dmg and macOS."""
    stubs, state, dmg = tmp_path / "stubs", tmp_path / "state", tmp_path / "Ragon.dmg.d"
    contents = dmg / "Ragon.app" / "Contents"
    for folder in (stubs, state, contents / "MacOS", contents / "Resources"):
        folder.mkdir(parents=True)
    # `cp <dmg>` copies a file, so the image is a file here that the attach stand-in swaps for the folder.
    image = tmp_path / "Ragon.dmg"
    image.write_text("image", encoding="utf-8")
    programs = {stubs / name: body for name, body in _DOWNLOAD_STUBS.items()}
    programs[stubs / "hdiutil"] = _DOWNLOAD_STUBS["hdiutil"].replace('"$last"/.', f'"{dmg}"/.')
    programs[contents / "MacOS" / "Ragon"] = _DOWNLOADED_APP
    programs[contents / "Resources" / "ragon"] = _DOWNLOADED_RAGON
    for path, body in programs.items():
        path.write_text("#!/bin/bash\n" + body, encoding="utf-8")
        path.chmod(0o755)
    env = {
        **os.environ,
        "PATH": f"{stubs}:{os.environ['PATH']}",
        "STATE": str(state),
        "TMPDIR": str(tmp_path),
        "NOTARISED": "0",
        "BLOCKS": "1",
        "PLAIN_STATUS": "0",
        "OPEN_WORKS": "1",
        "OPEN_WAIT_S": "1",
        **facts,
    }
    # Keep an unreaped child as group leader until every descendant has been signalled.
    # A stub may exec another command or outlive its immediate shell.
    with subprocess.Popen(["cat"], stdin=subprocess.PIPE, process_group=0) as leader:
        try:
            done = subprocess.run(
                [str(MACOS / "open_quarantined.sh"), str(image), expected],
                env={**env, "STUB_GROUP": str(leader.pid)},
                process_group=leader.pid,
                capture_output=True,
                text=True,
                timeout=60,
            )
        finally:
            os.killpg(leader.pid, signal.SIGKILL)
    assert (done.returncode == 0) is passes, done.stdout + done.stderr
    assert says in done.stdout, done.stdout + done.stderr
    assert (state / "dmg").read_text(encoding="utf-8").startswith("0081;")


@pytest.mark.skipif(sys.platform == "win32", reason="macOS signing scripts are POSIX bash")
def test_quarantined_browser_download_isolates_workers_and_cleans_up_stubs(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A worker must leave a live sibling alone, even if an old PID record names it."""
    other_ragon = tmp_path / "other" / "Ragon.app" / "Contents" / "Resources" / "ragon"
    sibling = subprocess.Popen([str(other_ragon), "60"], executable=shutil.which("sleep"))
    try:
        command = subprocess.check_output(
            ["ps", "-ww", "-o", "command=", "-p", str(sibling.pid)], text=True
        )
        assert str(other_ragon) in command
        monkeypatch.setitem(
            _DOWNLOAD_STUBS,
            "open",
            f'echo {sibling.pid} >> "$STATE/pids"\n' + _DOWNLOAD_STUBS["open"],
        )
        test_quarantined_browser_download_opens(
            tmp_path / "race", "refused", {"BLOCKS": "0"}, False, "not notarised opened"
        )
        assert sibling.poll() is None
        worker_dir = tmp_path / "gw[0]"
        test_quarantined_browser_download_opens(
            worker_dir, "opens", {"NOTARISED": "1"}, True, "The downloaded app opens."
        )
        assert sibling.poll() is None
        commands = subprocess.check_output(["ps", "-axww", "-o", "command="], text=True)
        for directory in (worker_dir, worker_dir.resolve()):
            assert str(directory) not in commands
    finally:
        sibling.kill()
        sibling.wait()


@pytest.mark.skipif(sys.platform == "win32", reason="macOS signing scripts are POSIX bash")
def test_download_teardown_reaches_an_unregistered_sleep(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setitem(
        _DOWNLOAD_STUBS,
        "open",
        'sleep 30 </dev/null >/dev/null 2>&1 & echo $! > "$STATE/unregistered"\n'
        + _DOWNLOAD_STUBS["open"],
    )
    test_quarantined_browser_download_opens(
        tmp_path, "refused", {"BLOCKS": "0"}, False, "not notarised opened"
    )
    pid = (tmp_path / "state" / "unregistered").read_text().strip()
    status = subprocess.run(["ps", "-p", pid, "-o", "stat="], capture_output=True, text=True)
    assert status.returncode == 1 or (
        status.returncode == 0 and status.stdout.lstrip().startswith("Z")
    ), pid


@pytest.mark.skipif(sys.platform == "win32", reason="macOS signing scripts are POSIX bash")
def test_download_lookup_refuses_a_different_app(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setitem(
        _DOWNLOAD_STUBS,
        "pgrep",
        "lookup() (\n" + _DOWNLOAD_STUBS["pgrep"] + ")\n"
        'if [[ "$2" == */Contents/Resources/ragon ]]; then\n'
        '  if lookup -f "$STATE/other/Ragon.app/Contents/Resources/ragon"; then touch "$STATE/wrong"; fi\n'
        'fi\nlookup "$@"\n',
    )
    worker_dir = tmp_path / "gw[0]"
    test_quarantined_browser_download_opens(
        worker_dir, "opens", {"NOTARISED": "1"}, True, "The downloaded app opens."
    )
    assert (worker_dir / "state" / "tmp").is_dir()
    assert not (worker_dir / "state" / "wrong").exists()


def test_the_dmg_is_opened_as_a_download_before_it_is_uploaded() -> None:
    order = names("mac-preview.yml")
    title = "The dmg as a browser download"
    opened = step("mac-preview.yml", title)
    assert opened["env"] == {
        "EXPECTED": "${{ steps.apple.outputs.sign == 'true' && 'opens' || 'refused' }}"
    }
    assert opened["run"] == 'scripts/macos/open_quarantined.sh "dist/$DMG" "$EXPECTED"'
    upload = next(
        i for i, s in enumerate(steps("mac-preview.yml")) if "upload-artifact" in str(s.get("uses"))
    )
    assert order.index("Sign, notarise and staple the dmg") < order.index(title) < upload
    # It packages over the good app, so nothing may come after it.
    assert order[-1] == "A build that throws before its first render fails the session"
