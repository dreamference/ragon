"""Qualify the signed watchdog in a previous-release client update."""

import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ISSUE = "5041"
WATCHDOG = "ragon-primary-watchdog"
MAC = "mac"
WINDOWS = "windows"
GUEST_ATTESTED = "1"
WORKFLOW = ".github/workflows/build-clients.yml"
WORKFLOW_EVENT = "workflow_dispatch"
PRODUCT_REPO = "dreamference/ragon"
COMPLETED = "completed"
SKIPPED = "skipped"
SUCCESS = "success"
NO_LAUNCHD_JOB = 113
NO_SCM_SERVICE = 1060
SHA = re.compile(r"[0-9a-f]{40}")
MAC_STEPS = (
    "Sign the binaries with the Developer ID",
    "Test the primary's watchdog against launchd",
    "Notarise the binaries",
    "Package",
)


class BlockedError(Exception):
    """The placement program must supply another input or guest."""


def _need(name):
    value = os.getenv(name)
    if not value:
        raise BlockedError(name)
    return value


def _read_json(path):
    return json.loads(Path(path).read_text(encoding="utf-8-sig"))


def _require(condition, message):
    if not condition:
        raise ValueError(message)


def _hosted(run, jobs, head, target):
    _require(
        run["head_sha"] == head
        and run["path"] == WORKFLOW
        and run["event"] == WORKFLOW_EVENT
        and run["repository"]["full_name"] == PRODUCT_REPO
        and run["head_repository"]["full_name"] == PRODUCT_REPO,
        "Hosted signing receipt does not identify this workflow and kit head",
    )
    if run["status"] != COMPLETED:
        raise BlockedError("completed macOS signing workflow")
    matches = [
        job
        for job in jobs["jobs"]
        if job["name"] == target
        and job["run_id"] == run["id"]
        and job["run_attempt"] == run["run_attempt"]
        and job["head_sha"] == head
    ]
    _require(len(matches) == 1, "Expected one hosted job for this kit architecture and attempt")
    steps = matches[0]["steps"]
    numbers = []
    for name in MAC_STEPS:
        matches = [step for step in steps if step["name"] == name]
        _require(len(matches) == 1, f"Missing or ambiguous hosted step: {name}")
        if matches[0]["conclusion"] == SKIPPED:
            raise BlockedError(f"hosted step {name}")
        _require(matches[0]["conclusion"] == SUCCESS, f"Hosted step failed: {name}")
        numbers.append(matches[0]["number"])
    _require(
        numbers == sorted(set(numbers)),
        "Hosted signing, watchdog, notarization and package order differs",
    )


def _kit(path, head, system):
    root = Path(path).resolve(strict=True)
    metadata = _read_json(root / "manifest.json")
    _require(
        metadata["head"] == head and metadata["platform"] == system,
        "Kit manifest does not match the requested head and platform",
    )
    return root


def _verify_bytes(installed, supplied):
    with installed.open("rb") as actual, supplied.open("rb") as expected:
        _require(
            hashlib.file_digest(actual, "sha256").digest()
            == hashlib.file_digest(expected, "sha256").digest(),
            f"Installed {installed.name} differs from the staged signed kit",
        )


def _invoke(args, log, env, *, accepted=(0,)):
    with log.open("wb") as stream:
        completed = subprocess.run(
            args,
            stdin=subprocess.DEVNULL,
            stdout=stream,
            stderr=subprocess.STDOUT,
            env=env,
            timeout=600,
            check=False,
        )
    _require(
        completed.returncode in accepted, f"Command failed ({completed.returncode}); see {log.name}"
    )
    return completed.returncode


def _windows_command(script):
    return ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script]


def _inactive(system, log, env):
    if system == MAC:
        result = _invoke(
            ["launchctl", "print", "system/ai.dreamference.ragon-primary-watchdog"],
            log,
            env,
            accepted=(0, NO_LAUNCHD_JOB),
        )
        _require(
            result == NO_LAUNCHD_JOB
            and re.search(r"Could not find service", log.read_text(errors="replace")),
            "Watchdog launchd job exists",
        )
    else:
        result = _invoke(["sc.exe", "query", WATCHDOG], log, env, accepted=(0, NO_SCM_SERVICE))
        _require(result == NO_SCM_SERVICE, "Watchdog SCM service exists")


def _verify_signer(system, program, signer, evidence, env):
    if system == MAC:
        _require(re.fullmatch(r"[A-Z0-9]{10}", signer), "Invalid Apple team ID")
        requirement = f'anchor apple generic and certificate leaf[subject.OU] = "{signer}"'
        _invoke(
            ["codesign", "--verify", "--strict", "-R=" + requirement, str(program)], evidence, env
        )
    else:
        _require(
            re.fullmatch(r"[A-Fa-f0-9]{40}", signer), "Invalid Authenticode certificate thumbprint"
        )
        command = (
            "$s = Get-AuthenticodeSignature -LiteralPath $env:RUN_VERIFY_FILE; "
            "$s | Select-Object Status,StatusMessage | Format-List; "
            "if ($s.Status -ne 'Valid' -or $s.SignerCertificate.Thumbprint -ne $env:RUN_RELEASE_SIGNER) { exit 1 }"
        )
        _invoke(_windows_command(command), evidence, env | {"RUN_VERIFY_FILE": str(program)})


def _qualify(head, system):
    expected_os = {"mac": "Darwin", "windows": "Windows"}.get(system)
    if expected_os is None or platform.system() != expected_os:
        raise BlockedError("native Mac or Windows guest")
    guard = {"mac": "RUN_DISPOSABLE_MAC", "windows": "RUN_DISPOSABLE_WINDOWS"}[system]
    if os.getenv(guard) != GUEST_ATTESTED:
        raise BlockedError(f"throwaway guest attestation {guard}=1")
    _need("RUN_RELEASE_SIGNER")
    prior_head = _need("RUN_PREVIOUS_HEAD")
    _require(SHA.fullmatch(prior_head) and prior_head != head, "Invalid prior kit head")
    candidate = _kit(_need("RUN_KIT"), head, system)
    previous = _kit(_need("RUN_PREVIOUS_KIT"), prior_head, system)
    evidence = Path(_need("RUN_EVIDENCE")).resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    if system == MAC:
        cpu = {"arm64": "aarch64", "x86_64": "x86_64"}[platform.machine()]
        run_path, jobs_path = _need("RUN_HOSTED_RUN"), _need("RUN_HOSTED_JOBS")
        _hosted(_read_json(run_path), _read_json(jobs_path), head, f"{cpu}-apple-darwin")
        shutil.copyfile(run_path, evidence / "hosted-run.json")
        shutil.copyfile(jobs_path, evidence / "hosted-jobs.json")

    suffix = ".exe" if system == WINDOWS else ""
    reference_ragon = candidate / "bin" / ("ragon" + suffix)
    reference_watchdog = candidate / "bin" / (WATCHDOG + suffix)
    if not reference_ragon.is_file() or not reference_watchdog.is_file():
        raise BlockedError("unpacked candidate launcher and watchdog in RUN_KIT/bin")
    prior_version = _read_json(previous / "manifest.json")["version"]
    _require(
        re.fullmatch(r"[0-9]+(?:\.[0-9]+)+(?:-rc[0-9]+)?", prior_version),
        "Invalid previous release version",
    )

    shutil.copyfile(candidate / "manifest.json", evidence / "candidate-kit.json")
    shutil.copyfile(previous / "manifest.json", evidence / "previous-kit.json")
    _upgrade(system, previous, prior_version, reference_ragon, reference_watchdog, evidence)


def _upgrade(system, previous, prior_version, reference_ragon, reference_watchdog, evidence):
    signer = _need("RUN_RELEASE_SIGNER")
    with tempfile.TemporaryDirectory(prefix="ragon-5041-") as work:
        root = Path(work)
        home = root / "home"
        home.mkdir()
        bin_dir = root / "install" / "bin"
        env = os.environ.copy()
        env.update(
            HOME=str(home), RAGON_INSTALL_DIR=str(bin_dir.parent if system == MAC else bin_dir)
        )
        if os.getenv("RUN_RELEASE_REPO"):
            env["RAGON_RELEASE_REPO"] = os.environ["RUN_RELEASE_REPO"]
        launcher = bin_dir / reference_ragon.name
        watchdog = bin_dir / reference_watchdog.name
        if system == MAC:
            install = [
                "bash",
                str(previous / "install.sh"),
                "--role",
                "client",
                "--from",
                str(previous),
                "--version",
                prior_version,
                "--no-app",
                "--no-model",
                "--no-advertise",
            ]
        else:
            install = [
                "powershell.exe",
                "-NoProfile",
                "-NonInteractive",
                "-File",
                str(previous / "install.ps1"),
                "-Role",
                "client",
                "-Source",
                str(previous),
                "-Version",
                prior_version,
                "-NoPath",
                "-NoApp",
                "-NoSandbox",
            ]
        _inactive(system, evidence / "service-before.log", env)
        try:
            _invoke(install, evidence / "install-previous.log", env)
            _verify_bytes(launcher, previous / "bin" / launcher.name)
            _invoke([str(launcher), "--version"], evidence / "previous-version.log", env)
            _inactive(system, evidence / "service-after-install.log", env)
            _invoke([str(launcher), "update"], evidence / "update.log", env)
            _verify_bytes(launcher, reference_ragon)
            _verify_bytes(watchdog, reference_watchdog)
            _verify_signer(system, watchdog, signer, evidence / "signature.log", env)
            _invoke([str(watchdog), "--version"], evidence / "watchdog-version.log", env)
            _inactive(system, evidence / "service-after-update.log", env)
        finally:
            if launcher.is_file():
                _invoke([str(launcher), "uninstall", "--yes"], evidence / "uninstall.log", env)
                _require(
                    not launcher.exists() and not watchdog.exists(),
                    "Uninstall left the client or watchdog behind",
                )
                _inactive(system, evidence / "service-after-uninstall.log", env)


def _main():
    head, system = os.getenv("RUN_HEAD", "unknown"), os.getenv("RUN_PLATFORM", "unknown")
    try:
        _require(
            os.getenv("RUN_ISSUE") == ISSUE and SHA.fullmatch(head), "Invalid run issue or head"
        )
        _qualify(head, system)
    except BlockedError as error:
        print(f"BLOCKED issue={ISSUE} needs={error}")  # noqa: T201 - CLI contract
        return 75
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        print(f"Proof failed: {error}")  # noqa: T201 - CLI contract
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(_main())
