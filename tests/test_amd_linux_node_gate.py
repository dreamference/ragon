"""Unit tests for the AMD Strix Halo Linux node gate (`scripts/amd_linux_node_gate.sh`).

Exercises dry runs, preview vs full staging, pinned threshold constants against
`specs/DREAMFERENCE_PLATFORM_QUALITY.md` and `dreamference/hardware/gpu_platform.py`, and full
end-to-end G1-G20 verification under fake sysfs/procfs, stubbed node binaries, and an ephemeral
loopback stand-in server without touching host hardware or Docker.
"""

from __future__ import annotations

import http.server
import json
import os
import re
import subprocess
import sys
import threading
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Final

import pytest
from node_gate_provenance import install_proving_writer

from dreamference.hardware.gpu_platform import (
    KFD_SVM_CAPABILITY,
    STRIX_ENTRY_MIN_RAM_GB,
    STRIX_FULL_MIN_RAM_GB,
    STRIX_HALO_GFX_TARGET,
    STRIX_HALO_PCI_DEVICE,
    STRIX_HALO_PCI_VENDOR,
    STRIX_MIN_VRAM_GB,
    STRIX_STUCK_GPU_MEMORY_BYTES,
)

pytestmark = pytest.mark.skipif(
    sys.platform == "win32", reason="POSIX shell script; the AMD Linux node gate runs on Linux"
)

REPO: Final[Path] = Path(__file__).resolve().parent.parent
GATE: Final[Path] = REPO / "scripts" / "amd_linux_node_gate.sh"
REAL_GATE: Final[Path] = GATE
PASSING_G12_PROBE: Final[str] = "#!/bin/sh\nprintf 'search_ok=1\\nvoice_ok=1\\nimages_ok=1\\n'\n"
ENGINE_CHECKS: Final[set[str]] = {"G4", "G5", "G6", "G8", "G15", "G19", "G20"}
ALL_CHECKS: Final[list[str]] = [f"G{n}" for n in range(1, 21)]
ROW: Final[re.Pattern[str]] = re.compile(r"^\| (G\d+) \| (\w+) \| (.*) \|$", re.MULTILINE)
CANDIDATE: Final[str] = "30fc47ea3c63"

# Pinned spec thresholds: loosening or changing any constant must fail here explicitly.
THRESHOLDS: Final[dict[str, str]] = {
    "STRIX_PCI_VENDOR": STRIX_HALO_PCI_VENDOR,
    "STRIX_PCI_DEVICE": STRIX_HALO_PCI_DEVICE,
    "STRIX_KFD_GFX_TARGET": STRIX_HALO_GFX_TARGET,
    "KFD_SVM_CAPABILITY": str(KFD_SVM_CAPABILITY),
    "KERNEL_FLOOR_MAINLINE": "6.18.4",
    "KERNEL_FLOOR_UBUNTU_HWE": "6.17.0-19",
    "KERNEL_FLOOR_UBUNTU_OEM": "6.14.0-1018",
    "STRIX_MIN_VRAM_GB": f"{STRIX_MIN_VRAM_GB:.0f}",
    "STRIX_FULL_MIN_RAM_GB": f"{STRIX_FULL_MIN_RAM_GB:.0f}",
    "STRIX_ENTRY_MIN_RAM_GB": f"{STRIX_ENTRY_MIN_RAM_GB:.0f}",
    "STRIX_STUCK_GPU_BYTES": str(STRIX_STUCK_GPU_MEMORY_BYTES),
    "G1_HEALTH_LIMIT_S": "180",
    "G4_DECODE_TOK_S_PASS": "50",
    "G4_DECODE_TOK_S_STOP": "40",
    "G5_PREFILL_PROMPT_TOKENS_MIN": "32000",
    "S3_CTEST_MIN_TESTS": "25",
    "C1_REFERENCE_RUNS_MIN": "5",
    "C1_PLATFORM_RUNS_REQ": "3",
    "C1_SLICE_TASKS": "39",
    "C1_MIN_GRADED_TASKS": "37",
    "C1_MCNEMAR_ALPHA": "0.05",
    "C2_PPL_RATIO_MIN": "0.99",
    "C2_PPL_RATIO_MAX": "1.01",
    "C3_ACCEPTANCE_REF_FRACTION_MIN": "0.75",
    "C4_NEEDLE_TOKENS": "120000",
    "C4_MIN_DEPTHS": "3",
    "C5_PARSE_RATE_FLOOR": "0.99",
    "C5_TWO_PROP_ALPHA": "0.05",
    "G15_OS_FLOOR_GB": "8",
    "G15_POOL_RELEASE_TOLERANCE_BYTES": str(2**30),
    "G16_RESTART_LIMIT_S": "180",
}


class _StandIn(http.server.BaseHTTPRequestHandler):
    """Minimal stand-in answering `/health`, `/v1/models` and `/v1/chat/completions`."""

    expected_token: str | None = None
    reply: object = "OK"
    role: str = "assistant"

    def do_GET(self) -> None:
        if self.path == "/health":
            self._reply(200, {"status": "ok"})
            return
        if self.path == "/v1/models":
            self._reply(
                200,
                {
                    "object": "list",
                    "data": [
                        {
                            "id": "RadixArk/Qwen3.8-27B-NVFP4",
                            "object": "model",
                            "owned_by": "ragon-engine",
                        }
                    ],
                },
            )
            return
        self._reply(404, {"error": "not found"})

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length", "0"))
        if length:
            _ = self.rfile.read(length)
        if self.expected_token is not None:
            auth = self.headers.get("Authorization", "")
            if auth != f"Bearer {self.expected_token}":
                self._reply(401, {"error": "unauthorized"})
                return
        self._reply(
            200,
            {
                "choices": [
                    {
                        "message": {"role": self.role, "content": self.reply},
                        "finish_reason": "stop",
                    }
                ],
                "usage": {"prompt_tokens": 4, "completion_tokens": 1},
            },
        )

    def _reply(self, code: int, payload: dict[str, object]) -> None:
        body = json.dumps(payload).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args: object) -> None:
        return


@pytest.fixture(autouse=True)
def _evidence_with_provenance(monkeypatch: pytest.MonkeyPatch) -> None:
    """Evidence files written by these tests stand for an honest probe's output."""
    install_proving_writer(monkeypatch)


@pytest.fixture(autouse=True)
def _gate_with_a_stand_in_g12_probe(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """The live G12 probe needs a node's sidecars: unit runs use a copy of the gate whose G12 probe passes."""
    _gate_copy_with_probe(tmp_path, monkeypatch, PASSING_G12_PROBE)


@pytest.fixture
def stand_in() -> Iterator[str]:
    """Starts an ephemeral loopback stand-in engine server."""
    _StandIn.expected_token = None
    _StandIn.reply = "OK"
    _StandIn.role = "assistant"
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _StandIn)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    yield f"http://127.0.0.1:{server.server_address[1]}"
    server.shutdown()
    server.server_close()


@dataclass(frozen=True)
class _FakeStrixSpec:
    """Configuration for a synthetic Strix Halo sysfs/procfs tree."""

    pci_device: str = STRIX_HALO_PCI_DEVICE
    gfx_target: str = STRIX_HALO_GFX_TARGET
    svm_cap: int = KFD_SVM_CAPABILITY | 0x1000
    vram_total: int = 64 * 2**30
    gtt_total: int = 31 * 2**30
    vram_used: int = 256 * 2**20
    gtt_used: int = 128 * 2**20
    mem_total_gib: int = 62
    linger_user: str = "tester"
    avahi_txt: str = "platform=strix-halo-linux"


@dataclass(frozen=True)
class _StubSpec:
    """Configuration for stubbed external commands in unit tests."""

    os_name: str = "Linux"
    arch: str = "x86_64"
    kernel: str = "7.0.0-44-generic"
    groups: str = "tester video render docker"
    engine_running: bool = False
    container_running: bool = True
    sparse_head_log: bool = True
    egress_rc: int = 0


def _write_fake_strix_fs(root: Path, spec: _FakeStrixSpec | None = None) -> Path:
    """Builds a fake Strix Halo Linux sysfs/procfs/etc tree under `root`."""
    spec = spec or _FakeStrixSpec()
    (root / "dev" / "dri").mkdir(parents=True, exist_ok=True)
    (root / "dev" / "kfd").write_text("", encoding="utf-8")
    pci = root / "sys" / "bus" / "pci" / "devices" / "0000:c5:00.0"
    pci.mkdir(parents=True, exist_ok=True)
    (pci / "vendor").write_text(f"{STRIX_HALO_PCI_VENDOR}\n", encoding="utf-8")
    (pci / "device").write_text(f"{spec.pci_device}\n", encoding="utf-8")

    kfd = root / "sys" / "class" / "kfd" / "kfd" / "topology" / "nodes" / "1"
    kfd.mkdir(parents=True, exist_ok=True)
    (kfd / "properties").write_text(
        f"cpu_cores_count 0\nsimd_count 80\ngfx_target_version {spec.gfx_target}\n"
        f"capability {spec.svm_cap}\n",
        encoding="utf-8",
    )

    drm = root / "sys" / "class" / "drm" / "card1" / "device"
    drm.mkdir(parents=True, exist_ok=True)
    (drm / "vendor").write_text(f"{STRIX_HALO_PCI_VENDOR}\n", encoding="utf-8")
    (drm / "mem_info_vram_total").write_text(f"{spec.vram_total}\n", encoding="utf-8")
    (drm / "mem_info_gtt_total").write_text(f"{spec.gtt_total}\n", encoding="utf-8")
    (drm / "mem_info_vram_used").write_text(f"{spec.vram_used}\n", encoding="utf-8")
    (drm / "mem_info_gtt_used").write_text(f"{spec.gtt_used}\n", encoding="utf-8")

    proc = root / "proc"
    proc.mkdir(parents=True, exist_ok=True)
    mem_kb = spec.mem_total_gib * 1024 * 1024
    (proc / "meminfo").write_text(
        f"MemTotal:       {mem_kb} kB\nMemAvailable:   {mem_kb - 1024} kB\n", encoding="utf-8"
    )

    if spec.linger_user:
        linger = root / "var" / "lib" / "systemd" / "linger"
        linger.mkdir(parents=True, exist_ok=True)
        (linger / spec.linger_user).write_text("", encoding="utf-8")

    avahi = root / "etc" / "avahi" / "services"
    avahi.mkdir(parents=True, exist_ok=True)
    (avahi / "ragon-node.service").write_text(
        "<service-group><service><type>_ragon-node._tcp</type>"
        f"<txt-record>{spec.avahi_txt}</txt-record></service></service-group>\n",
        encoding="utf-8",
    )
    return root


def _write_full_evidence(evidence: Path, candidate: str = CANDIDATE) -> Path:
    """Writes passing G2-G20 evidence files for a complete Strix Halo gate run."""
    evidence.mkdir(parents=True, exist_ok=True)
    files: dict[str, str] = {
        "G2.env": "mdns_discovered=1\ntxt_platform=strix-halo-linux\n",
        "G3.env": "pair_ok=1\nwrong_key_refused=1\napi_chat_ok=1\nfresh_0910_only=1\n",
        "G4.env": (
            f"candidate={candidate}\n"
            "determinism_pass=1\ngraph_check_pass=1\nspec_check_pass=1\n"
            "prefix_check_pass=1\nchunk_check_pass=1\nbatch_check_pass=1\n"
            "ctest_passed=25\nctest_failed=0\nc3_reps=3\nsparse_head_verified=1\n"
            "drafter_off_lines=0\ndecode_tok_s=55.71\nc3_tau=6.838\ngb10_tau_mean=6.74\n"
        ),
        "G5.env": "prefill_prompt_tokens=35275\nprefill_tok_s=334.2\n",
        "G6.env": (
            f"candidate={candidate}\n"
            "c2_ppl_ratio=1.000911\nc4_needle_tokens=120000\n"
            "c4_depths_total=3\nc4_ref_depths=3\nc4_depths_matched=3\n"
        ),
        "G7.env": "ask_ok=1\nwork_ok=1\n",
        "G8.env": (
            f"candidate={candidate}\n"
            "structured_server_tests_pass=1\nstructured_tests_failed=0\n"
            "structured_tests_skipped=0\nbatch_check_pass=1\n"
        ),
        "G9.env": "job_run_ok=1\ndisconnect_survived=1\nshell_refused=1\ngpu_masked_in_sandbox=1\n",
        "G10.env": "model_present=1\ndrafter_present=1\nsparse_head_present=1\n",
        "G11.env": "worktree_commit_ok=1\nnothing_pushed=1\n",
        "G12.env": "search_ok=1\nvoice_ok=1\nimages_ok=1\n",
        "G13.env": "forge_ok=1\n",
        "G14.env": "web_policy_ok=1\n",
        "G15.env": (
            f"candidate={candidate}\n"
            "short_memory_refused=1\npressure_503_ok=1\nfreezes=0\nsilent_drops=0\n"
            "watchdog_cycles_pass=1\nos_floor_gb=8\n"
            "max_leaked_vram_bytes=0\nmax_leaked_gtt_bytes=0\n"
        ),
        "G16.env": "restart_ok=1\nrestart_s=24\nservice_enabled=1\n",
        "G17.env": "egress_audit_exit=0\nexternal_connections=0\ndns_queries=0\n",
        "G18.env": "update_ok=1\nrolled_back=1\nmodels_ok_after=1\n",
        "G19.env": "restarts=0\nsoak_ok=1\n",
        "G20.env": (
            f"candidate={candidate}\n"
            "c1_ref_runs=5\nc1_runs=3\nc1_slice_tasks=39\n"
            "c1_run1_graded=39\nc1_run2_graded=39\nc1_run3_graded=39\n"
            "c1_run1_resolved=27\nc1_run2_resolved=26\nc1_run3_resolved=28\n"
            "c1_band_min=26\nc1_mcnemar_p=1.0\n"
            "c5_total_calls=11500\nc5_parse_rate=0.998500\nc5_ref_band_min=0.997102\n"
            "c5_two_prop_p=0.92\nc5_structured_server_pass=1\n"
        ),
    }
    for name, content in files.items():
        (evidence / name).write_text(content, encoding="utf-8")
    return evidence


def _base_env(tmp_path: Path, spec: _StubSpec | None = None) -> dict[str, str]:
    """Creates stubbed external binaries so tests never invoke host Docker or ragon-admin."""
    spec = spec or _StubSpec()
    stubs = tmp_path / "stubs"
    stubs.mkdir(exist_ok=True)
    ran_log = tmp_path / "ran"

    uname = stubs / "uname"
    uname.write_text(
        "#!/bin/sh\n"
        f'echo "UNAME $*" >> "{ran_log}"\n'
        'case "$*" in\n'
        f'  *-s*) echo "{spec.os_name}" ;;\n'
        f'  *"-m -r"*) echo "{spec.arch} {spec.kernel}" ;;\n'
        f'  *-m*) echo "{spec.arch}" ;;\n'
        f'  *-r*) echo "{spec.kernel}" ;;\n'
        f'  *) echo "{spec.os_name}" ;;\n'
        "esac\n",
        encoding="utf-8",
    )
    uname.chmod(0o755)

    id_cmd = stubs / "id"
    id_cmd.write_text(
        "#!/bin/sh\n"
        f'echo "ID $*" >> "{ran_log}"\n'
        'if [ "$1" = "-un" ]; then echo "tester"; else '
        f'echo "{spec.groups}"; fi\n',
        encoding="utf-8",
    )
    id_cmd.chmod(0o755)

    docker = stubs / "docker"
    log_line = "drafter head: sparse" if spec.sparse_head_log else "drafter head: dense"
    running_str = "true" if spec.container_running else "false"
    docker.write_text(
        "#!/bin/sh\n"
        f'echo "DOCKER $*" >> "{ran_log}"\n'
        'case "$1" in\n'
        f'  inspect) echo "{running_str}" ;;\n'
        f'  logs) echo "{log_line}" ;;\n'
        "  *) exit 0 ;;\n"
        "esac\n",
        encoding="utf-8",
    )
    docker.chmod(0o755)

    ragon_admin = stubs / "ragon-admin"
    ragon_admin.write_text(
        f'#!/bin/sh\necho "RAGON_ADMIN $*" >> "{ran_log}"\nexit {spec.egress_rc}\n',
        encoding="utf-8",
    )
    ragon_admin.chmod(0o755)

    avahi = stubs / "avahi-browse"
    avahi.write_text(f'#!/bin/sh\necho "AVAHI $*" >> "{ran_log}"\nexit 1\n', encoding="utf-8")
    avahi.chmod(0o755)

    return {
        **os.environ,
        "PATH": "/usr/bin:/bin",
        "TMPDIR": str(tmp_path),
        "UNAME": str(uname),
        "ID_CMD": str(id_cmd),
        "DOCKER": str(docker),
        "RAGON_ADMIN": str(ragon_admin),
        "AVAHI_BROWSE": str(avahi),
        "ENGINE_PID_CMD": "true" if spec.engine_running else "false",
    }


# A hang guard for one gate run, not a speed bound: a run is hundreds of short processes, which a
# loaded macOS host stretches past a minute. It must stay above the gate's own G1 health limit, so a
# gate that is waiting for the engine still writes its report.
GATE_RUN_TIMEOUT_S = 600


def _run_gate(
    tmp_path: Path,
    *args: str,
    stub_spec: _StubSpec | None = None,
    env_overrides: dict[str, str] | None = None,
) -> tuple[int, dict[str, tuple[str, str]], str, str]:
    report = tmp_path / "gate-report.md"
    env = _base_env(tmp_path, stub_spec)
    if env_overrides:
        env.update(env_overrides)
    done = subprocess.run(
        ["bash", str(GATE), "--report", str(report), *args],
        cwd=tmp_path,
        env=env,
        capture_output=True,
        text=True,
        timeout=GATE_RUN_TIMEOUT_S,
        check=False,
    )
    text = report.read_text(encoding="utf-8") if report.is_file() else ""
    rows = {g: (status, detail) for g, status, detail in ROW.findall(text)}
    return done.returncode, rows, text, done.stderr + done.stdout


def test_script_parses_is_executable_and_stays_portable() -> None:
    """Script passes `bash -n`, has +x, and avoids non-portable bash-4 / gawk constructs."""
    subprocess.run(["bash", "-n", str(GATE)], check=True)
    assert os.access(GATE, os.X_OK)
    non_comment = "\n".join(
        line
        for line in GATE.read_text(encoding="utf-8").splitlines()
        if not line.lstrip().startswith("#")
    )
    for forbidden in ("declare -A", "mapfile", "readarray", "strtonum", "python", "jq "):
        assert forbidden not in non_comment, forbidden


def test_threshold_constants_match_spec_and_gpu_platform() -> None:
    """Every threshold constant is named at top of script and matches the spec and gpu_platform.py."""
    text = GATE.read_text(encoding="utf-8")
    found = dict(re.findall(r"^([A-Z][A-Z0-9_]+)=(\S+)", text, re.MULTILINE))
    for name, expected in THRESHOLDS.items():
        assert found.get(name) == expected, (
            f"{name}: got {found.get(name)!r}, expected {expected!r}"
        )


def test_dry_run_default_full_and_preview_staging(tmp_path: Path, stand_in: str) -> None:
    """`--dry-run` runs no mutating command, emits all 20 rows, and skips engine rows in preview."""
    code, rows, text, _ = _run_gate(tmp_path, "--dry-run", "--engine-url", stand_in)
    assert code == 0, text
    assert list(rows) == ALL_CHECKS
    assert all(status == "dry" for status, _ in rows.values())
    assert "DRY RUN" in text

    ran_log = (tmp_path / "ran").read_text(encoding="utf-8")
    assert "RAGON_ADMIN" not in ran_log
    assert "DOCKER" not in ran_log

    code_prev, rows_prev, _, _ = _run_gate(
        tmp_path, "--dry-run", "--stage", "preview", "--engine-url", stand_in
    )
    assert code_prev == 0
    for check, (status, detail) in rows_prev.items():
        if check in ENGINE_CHECKS:
            assert status == "skip"
            assert "preview staging" in detail
        else:
            assert status == "dry", (check, detail)


@pytest.mark.parametrize("required_passes", [True, False])
def test_short_stage_runs_only_required_amd_rows(
    tmp_path: Path, stand_in: str, required_passes: bool
) -> None:
    """Short runs every G1-G18 row and never starts the deferred probes."""
    _StandIn.expected_token = "test-gate-token"
    token_file = tmp_path / "token"
    token_file.write_text("test-gate-token\n", encoding="utf-8")
    fs_root = _write_fake_strix_fs(tmp_path / "fs")
    evidence = _write_full_evidence(tmp_path / "evidence")
    probes = GATE.parent / "node_gate_probes"
    for row in ("G18", "G19", "G20"):
        probe = probes / f"{row}.sh"
        fixture = evidence / f"{row}.env"
        if row == "G18" and not required_passes:
            fixture.write_text("", encoding="utf-8")
        probe.write_text(
            f'#!/bin/sh\ntouch "{tmp_path / row}"\ngrep -v "^probe_" "{fixture}"\n',
            encoding="utf-8",
        )
        probe.chmod(0o755)

    code, rows, report, output = _run_gate(
        tmp_path,
        "--stage",
        "short",
        "--engine-url",
        stand_in,
        "--evidence",
        str(evidence),
        "--candidate",
        CANDIDATE,
        "--auth-token-file",
        str(token_file),
        env_overrides={"AMD_LINUX_FS": str(fs_root)},
    )

    assert list(rows) == ALL_CHECKS, output
    assert code == (0 if required_passes else 1), report
    for row in ALL_CHECKS[:17]:
        assert rows[row][0] == "pass", rows[row]
    assert rows["G18"][0] == ("pass" if required_passes else "fail")
    assert (tmp_path / "G18").exists()
    for row in ("G19", "G20"):
        assert rows[row] == ("deferred", "0.9.13 (#5250)")
        assert not (tmp_path / row).exists()


# The rows 0.9.12 is gated on (install, start, pairing, answer, restart) and the ones moved to #5250.
RELEASE12_ROWS = ["G1", "G2", "G3", "G16"]
# Replies that are not the number 51, two of them with its digits in the text.
WRONG_REPLIES: Final[dict[str, object]] = {
    "answer": "I cannot say.",
    "minus": "-51",
    "denied": "The answer is not 51.",
    "number": 51,
    "role": "51",  # the right text, but not the assistant's
}


@pytest.mark.parametrize("broken", ["", "G2", "G3", "G16", *WRONG_REPLIES, "key"])
def test_release12_stage_requires_exactly_its_named_rows(
    tmp_path: Path, stand_in: str, broken: str
) -> None:
    """Each named row can fail the stage; the moved rows are listed, and their probes never start."""
    _StandIn.expected_token = "test-gate-token"
    _StandIn.reply = WRONG_REPLIES.get(broken, " 51\n")
    _StandIn.role = "user" if broken == "role" else "assistant"
    token_file = tmp_path / "token"
    token_file.write_text(
        "wrong-token\n" if broken == "key" else "test-gate-token\n", encoding="utf-8"
    )
    fs_root = _write_fake_strix_fs(tmp_path / "fs")
    evidence = _write_full_evidence(tmp_path / "evidence")
    if broken in ("G2", "G3", "G16"):
        (evidence / f"{broken}.env").write_text("nothing=1\n", encoding="utf-8")
    probe = GATE.parent / "node_gate_probes" / "G12.sh"
    probe.write_text(f'#!/bin/sh\ntouch "{tmp_path / "deferred-ran"}"\n', encoding="utf-8")
    probe.chmod(0o755)

    code, rows, report, output = _run_gate(
        tmp_path,
        "--stage",
        "release12",
        "--engine-url",
        stand_in,
        "--evidence",
        str(evidence),
        "--candidate",
        CANDIDATE,
        "--auth-token-file",
        str(token_file),
        env_overrides={"AMD_LINUX_FS": str(fs_root)},
    )

    assert code == (1 if broken else 0), report + output
    assert list(rows) == ALL_CHECKS, output
    failed = {row for row, (status, _) in rows.items() if status == "fail"}
    assert failed == ({"G3"} if broken in ("G3", "key") else {broken} & set(RELEASE12_ROWS))
    for row in ALL_CHECKS:
        if row not in RELEASE12_ROWS:
            assert rows[row] == ("deferred", "0.9.13 (#5250)")
    assert not (tmp_path / "deferred-ran").exists()
    answer = re.search(r"^\| ANSWER \| (\w+) \|", report, re.MULTILINE)
    assert answer, report
    assert answer[1] == ("fail" if broken in (*WRONG_REPLIES, "key") else "pass")


def test_full_live_gate_passes_on_valid_strix_halo_node(tmp_path: Path, stand_in: str) -> None:
    """All 20 checks pass and exit 0 when Strix Halo hardware, node services and C1-C5 pass."""
    _StandIn.expected_token = "test-gate-token"
    token_file = tmp_path / "token"
    token_file.write_text("test-gate-token\n", encoding="utf-8")
    fs_root = _write_fake_strix_fs(tmp_path / "fs")
    evidence = _write_full_evidence(tmp_path / "evidence")

    code, rows, text, _ = _run_gate(
        tmp_path,
        "--stage",
        "full",
        "--engine-url",
        stand_in,
        "--evidence",
        str(evidence),
        "--candidate",
        CANDIDATE,
        "--auth-token-file",
        str(token_file),
        env_overrides={"AMD_LINUX_FS": str(fs_root)},
    )
    assert code == 0, text
    assert list(rows) == ALL_CHECKS
    assert all(status == "pass" for status, _ in rows.values()), rows
    assert "tier=full" in rows["G1"][1]
    assert "sparse_head=ok" in rows["G1"][1]
    assert "live_auth_chat=ok" in rows["G3"][1]
    assert "test-gate-token" not in text
    # G2 browses the type node_service_file.py advertises (_ragon-node._tcp), not a bare _ragon._tcp.
    assert "AVAHI -rtkp _ragon-node._tcp" in (tmp_path / "ran").read_text(encoding="utf-8")


@pytest.mark.parametrize(
    ("kernel", "expected_status"),
    [
        ("7.0.0-44-generic", "pass"),
        ("6.19.0-1-generic", "pass"),
        ("6.18.4", "pass"),
        ("6.17.0-19-generic", "pass"),
        ("6.14.0-1018-oem", "pass"),
        ("6.18.3", "fail"),
        ("6.17.0-18-generic", "fail"),
        ("6.15.0-20-generic", "fail"),
        ("6.14.0-1017-oem", "fail"),
    ],
)
def test_kernel_floor_check(
    tmp_path: Path, stand_in: str, kernel: str, expected_status: str
) -> None:
    """G1 enforces the exact Strix Halo KFD kernel floors."""
    fs_root = _write_fake_strix_fs(tmp_path / "fs")
    evidence = _write_full_evidence(tmp_path / "evidence")

    code, rows, _, _ = _run_gate(
        tmp_path,
        "--engine-url",
        stand_in,
        "--evidence",
        str(evidence),
        "--candidate",
        CANDIDATE,
        stub_spec=_StubSpec(kernel=kernel),
        env_overrides={"AMD_LINUX_FS": str(fs_root)},
    )
    assert rows["G1"][0] == expected_status, rows["G1"]
    assert code == (0 if expected_status == "pass" else 1)


@pytest.mark.parametrize("vram_gib", [2, 40, 48])
def test_hardware_kfd_carveout_stuck_vram_and_sparse_head_failures(
    tmp_path: Path, stand_in: str, vram_gib: int
) -> None:
    """G1 fails on a carve-out that starts no session, stuck GPU memory, missing SVM, or dense head."""
    evidence = _write_full_evidence(tmp_path / "evidence")

    # 1. A carve-out too small for one session is refused
    fs_auto = _write_fake_strix_fs(
        tmp_path / "fs_auto", _FakeStrixSpec(vram_total=vram_gib * 2**30)
    )
    code, rows, _, _ = _run_gate(
        tmp_path,
        "--engine-url",
        stand_in,
        "--evidence",
        str(evidence),
        "--candidate",
        CANDIDATE,
        env_overrides={"AMD_LINUX_FS": str(fs_auto)},
    )
    assert code == 1
    assert rows["G1"][0] == "fail"
    assert "carveout-refused" in rows["G1"][1]

    # 2. Stuck GTT > 8 GiB with no running ragon-serve process fails; with ragon-serve alive passes
    fs_stuck = _write_fake_strix_fs(tmp_path / "fs_stuck", _FakeStrixSpec(gtt_used=12 * 2**30))
    code, rows, _, _ = _run_gate(
        tmp_path,
        "--engine-url",
        stand_in,
        "--evidence",
        str(evidence),
        "--candidate",
        CANDIDATE,
        env_overrides={"AMD_LINUX_FS": str(fs_stuck), "ENGINE_PID_CMD": "false"},
    )
    assert code == 1
    assert "stuck-gpu-memory" in rows["G1"][1]

    code_alive, rows_alive, _, _ = _run_gate(
        tmp_path,
        "--engine-url",
        stand_in,
        "--evidence",
        str(evidence),
        "--candidate",
        CANDIDATE,
        env_overrides={"AMD_LINUX_FS": str(fs_stuck), "ENGINE_PID_CMD": "true"},
    )
    assert code_alive == 0
    assert rows_alive["G1"][0] == "pass"

    # 3. Missing KFD SVM capability or missing sparse head fails G1
    fs_nosvm = _write_fake_strix_fs(tmp_path / "fs_nosvm", _FakeStrixSpec(svm_cap=0x1000))
    code_ns, rows_ns, _, _ = _run_gate(
        tmp_path,
        "--engine-url",
        stand_in,
        "--evidence",
        str(evidence),
        "--candidate",
        CANDIDATE,
        stub_spec=_StubSpec(sparse_head_log=False),
        env_overrides={"AMD_LINUX_FS": str(fs_nosvm)},
    )
    assert code_ns == 1
    assert "missing-kfd-svm" in rows_ns["G1"][1]
    assert "missing-sparse-head" in rows_ns["G1"][1]


def test_avahi_egress_and_candidate_mismatch_failures(tmp_path: Path, stand_in: str) -> None:
    """Wrong Avahi TXT, failing egress audit, or candidate SHA mismatch exits 1."""
    fs_root = _write_fake_strix_fs(tmp_path / "fs", _FakeStrixSpec(avahi_txt="platform=gb10"))
    evidence = _write_full_evidence(tmp_path / "evidence")
    (evidence / "G2.env").unlink()

    code, rows, _, _ = _run_gate(
        tmp_path,
        "--engine-url",
        stand_in,
        "--evidence",
        str(evidence),
        "--candidate",
        "wrong-sha",
        stub_spec=_StubSpec(egress_rc=1),
        env_overrides={"AMD_LINUX_FS": str(fs_root)},
    )
    assert code == 1
    assert rows["G2"][0] == "fail"
    assert rows["G17"][0] == "fail"
    for check in ("G4", "G6", "G8", "G15", "G20"):
        assert rows[check][0] == "fail", check
        assert "candidate=" in rows[check][1]


def test_c1_c2_c3_c4_c5_quality_bounds(tmp_path: Path, stand_in: str) -> None:
    """Verifies C1 median/McNemar, C2 [0.99, 1.01], C3 speed/tau, C4 depths, and C5 parse bounds."""
    fs_root = _write_fake_strix_fs(tmp_path / "fs")
    evidence = _write_full_evidence(tmp_path / "evidence")

    # C2 out of bounds (1.012) and C4 missing a reference depth (2 != 3)
    (evidence / "G6.env").write_text(
        f"candidate={CANDIDATE}\nc2_ppl_ratio=1.012\nc4_needle_tokens=120000\n"
        "c4_depths_total=3\nc4_ref_depths=3\nc4_depths_matched=2\n",
        encoding="utf-8",
    )
    # C3 speed 45 tok/s without DECISION and tau < 75% without diagnostic
    (evidence / "G4.env").write_text(
        f"candidate={CANDIDATE}\ndeterminism_pass=1\ngraph_check_pass=1\nspec_check_pass=1\n"
        "prefix_check_pass=1\nchunk_check_pass=1\nbatch_check_pass=1\n"
        "ctest_passed=25\nctest_failed=0\nc3_reps=3\nsparse_head_verified=1\n"
        "drafter_off_lines=0\ndecode_tok_s=45.0\nc3_tau=4.80\ngb10_tau_mean=6.74\n",
        encoding="utf-8",
    )
    # C1 median 25 < 26 with significant loss (p=0.01 < 0.05) and C5 below band min (p=0.01 <= 0.05)
    (evidence / "G20.env").write_text(
        f"candidate={CANDIDATE}\nc1_ref_runs=5\nc1_runs=3\nc1_slice_tasks=39\n"
        "c1_run1_graded=39\nc1_run2_graded=39\nc1_run3_graded=39\n"
        "c1_run1_resolved=24\nc1_run2_resolved=25\nc1_run3_resolved=26\n"
        "c1_band_min=26\nc1_mcnemar_p=0.01\n"
        "c5_total_calls=9000\nc5_parse_rate=0.9910\nc5_ref_band_min=0.997102\n"
        "c5_two_prop_p=0.01\nc5_structured_server_pass=1\n",
        encoding="utf-8",
    )
    code, rows, _, _ = _run_gate(
        tmp_path,
        "--engine-url",
        stand_in,
        "--evidence",
        str(evidence),
        "--candidate",
        CANDIDATE,
        env_overrides={"AMD_LINUX_FS": str(fs_root)},
    )
    assert code == 1
    assert rows["G6"][0] == "fail"
    assert "c2_ppl_ratio=1.012>1.01" in rows["G6"][1]
    assert "c4_depths_matched=2!=3" in rows["G6"][1]
    assert rows["G4"][0] == "fail"
    assert "decode_tok_s=45.0<50" in rows["G4"][1]
    assert rows["G20"][0] == "fail"
    assert "c1_median=25<26" in rows["G20"][1]
    assert "c5_parse_rate=0.9910<0.997102" in rows["G20"][1]

    # Stage-2 McNemar (p=0.25 >= 0.05) and two-proportion (p=0.18 > 0.05) pass when non-significant
    (evidence / "G6.env").write_text(
        f"candidate={CANDIDATE}\nc2_ppl_ratio=0.995\nc4_needle_tokens=120000\n"
        "c4_depths_total=3\nc4_ref_depths=3\nc4_depths_matched=3\n",
        encoding="utf-8",
    )
    (evidence / "G4.env").write_text(
        f"candidate={CANDIDATE}\ndeterminism_pass=1\ngraph_check_pass=1\nspec_check_pass=1\n"
        "prefix_check_pass=1\nchunk_check_pass=1\nbatch_check_pass=1\n"
        "ctest_passed=25\nctest_failed=0\nc3_reps=3\nsparse_head_verified=1\n"
        "drafter_off_lines=0\ndecode_tok_s=45.0\nspeed_decision_recorded=1\n"
        "c3_tau=4.80\ngb10_tau_mean=6.74\ndrafter_diagnostic_done=1\n",
        encoding="utf-8",
    )
    (evidence / "G20.env").write_text(
        f"candidate={CANDIDATE}\nc1_ref_runs=5\nc1_runs=3\nc1_slice_tasks=39\n"
        "c1_run1_graded=39\nc1_run2_graded=39\nc1_run3_graded=39\n"
        "c1_run1_resolved=24\nc1_run2_resolved=25\nc1_run3_resolved=26\n"
        "c1_band_min=26\nc1_mcnemar_p=0.25\n"
        "c5_total_calls=9000\nc5_parse_rate=0.9965\nc5_ref_band_min=0.997102\n"
        "c5_two_prop_p=0.18\nc5_structured_server_pass=1\n",
        encoding="utf-8",
    )
    code2, rows2, _, _ = _run_gate(
        tmp_path,
        "--engine-url",
        stand_in,
        "--evidence",
        str(evidence),
        "--candidate",
        CANDIDATE,
        env_overrides={"AMD_LINUX_FS": str(fs_root)},
    )
    assert code2 == 0
    assert rows2["G4"][0] == "pass"
    assert rows2["G6"][0] == "pass"
    assert rows2["G20"][0] == "pass"


def test_usage_and_non_linux_refusal(tmp_path: Path) -> None:
    """Unknown flags and non-Linux hosts without --dry-run exit 2."""
    bad_flag = _run_gate(tmp_path, "--bogus")
    assert bad_flag[0] == 2

    non_linux = _run_gate(tmp_path, stub_spec=_StubSpec(os_name="Darwin"))
    assert non_linux[0] == 2


def test_a_gate_run_is_not_cut_off_before_the_gates_own_health_limit(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Tracker #1633: a slow run on a loaded host must end with the gate's answer, not TimeoutExpired."""
    limit = re.search(r"^G1_HEALTH_LIMIT_S=(\d+)", REAL_GATE.read_text(encoding="utf-8"), re.M)
    assert limit
    real_run = subprocess.run
    bounds: list[float] = []

    def run(*args, **kwargs):
        bounds.append(kwargs["timeout"])
        return real_run(*args, **kwargs)

    monkeypatch.setattr(subprocess, "run", run)
    assert _run_gate(tmp_path, "--bogus")[0] == 2
    assert bounds[0] > int(limit.group(1))


def _gate_with_evidence_file(
    tmp_path: Path, stand_in: str, rewrite, row: str = "G12"
) -> dict[str, tuple[str, str]]:
    _StandIn.expected_token = "test-gate-token"
    token_file = tmp_path / "token"
    token_file.write_text("test-gate-token\n")
    fs_root = _write_fake_strix_fs(tmp_path / "fs")
    evidence = _write_full_evidence(tmp_path / "evidence")
    rewrite(evidence / f"{row}.env")
    _, rows, _, _ = _run_gate(
        tmp_path,
        "--stage",
        "full",
        "--engine-url",
        stand_in,
        "--evidence",
        str(evidence),
        "--candidate",
        CANDIDATE,
        "--auth-token-file",
        str(token_file),
        env_overrides={"AMD_LINUX_FS": str(fs_root)},
    )
    return rows


def _mutate(old: bytes, new: bytes):
    return lambda p: Path.write_bytes(p, p.read_bytes().replace(old, new))


@pytest.mark.parametrize(
    "rewrite",
    [
        # typed by hand: the keys, no run provenance
        lambda p: Path.write_bytes(p, b"forge_ok=1\n"),
        # the probe ran and failed
        _mutate(b"probe_exit=0", b"probe_exit=1"),
        # content edited after the probe recorded it
        lambda p: Path.write_bytes(
            p, p.read_bytes().replace(b"forge_ok=1\n", b"forge_ok=1\nforge_extra=1\n")
        ),
        # the probe's raw output edited (its digest no longer matches)
        lambda p: Path.write_text(p.with_suffix(".out"), "forge_ok=1\nextra=1\n"),
        # no raw output kept
        lambda p: p.with_suffix(".out").unlink(),
        # recorded by an earlier run
        _mutate(b"probe_run=test-run-1", b"probe_run=yesterday"),
        # recorded for another candidate (the previous release)
        _mutate(b"probe_candidate=0.0.0-test", b"probe_candidate=0.9.9"),
    ],
    ids=[
        "hand-written",
        "probe-failed",
        "edited-after",
        "out-edited",
        "no-out",
        "earlier-run",
        "other-candidate",
    ],
)
def test_evidence_without_run_provenance_fails_its_check(
    tmp_path: Path, stand_in: str, rewrite
) -> None:
    rows = _gate_with_evidence_file(tmp_path, stand_in, rewrite, row="G13")
    assert rows["G13"][0] == "fail", rows["G13"]


def _gate_copy_with_probe(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, probe_body: str) -> None:
    """A copy of the gate, its evidence library and a probe for G12: the checked-in gate cannot be redirected."""
    scripts = tmp_path / "gate-copy"
    (scripts / "node_gate_probes").mkdir(parents=True, exist_ok=True)
    for name in ("amd_linux_node_gate.sh", "node_gate_evidence.sh"):
        (scripts / name).write_text((REAL_GATE.parent / name).read_text())
        (scripts / name).chmod(0o755)
    probe = scripts / "node_gate_probes" / "G12.sh"
    probe.write_text(probe_body)
    probe.chmod(0o755)
    monkeypatch.setattr(sys.modules[__name__], "GATE", scripts / "amd_linux_node_gate.sh")


def test_the_gate_runs_the_rows_probe_itself_and_a_passing_probe_passes(
    tmp_path: Path, stand_in: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    rows = _gate_with_evidence_file(
        tmp_path, stand_in, lambda p: Path.write_bytes(p, b"search_ok=0\n")
    )
    # the file the caller supplied (here failing) is dropped: the gate's own run of the probe decides
    assert rows["G12"][0] == "pass", rows["G12"]


def test_supplied_g12_evidence_cannot_stand_in_for_the_live_probe(
    tmp_path: Path, stand_in: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(sys.modules[__name__], "GATE", REAL_GATE)
    # fully valid, provenance-bearing evidence for G12, but the checked-in probe (the live sidecar
    # suites) runs instead and fails on this unarmed box
    rows = _gate_with_evidence_file(tmp_path, stand_in, lambda p: None)
    assert rows["G12"][0] == "fail", rows["G12"]


def test_a_failing_probe_fails_the_row(
    tmp_path: Path, stand_in: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    _gate_copy_with_probe(
        tmp_path,
        monkeypatch,
        "#!/bin/sh\nprintf 'search_ok=1\\nvoice_ok=1\\nimages_ok=1\\n'\nexit 3\n",
    )
    rows = _gate_with_evidence_file(tmp_path, stand_in, lambda p: None)
    assert rows["G12"][0] == "fail", rows["G12"]


def test_a_row_without_a_probe_script_cannot_be_recorded(tmp_path: Path) -> None:
    recorder = REAL_GATE.parent / "node_gate_evidence.sh"
    env = {**os.environ, "NODE_GATE_RUN_ID": "r", "NODE_GATE_CANDIDATE": "c"}
    done = subprocess.run(
        ["bash", str(recorder), "record", str(tmp_path), "G2"],
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    assert done.returncode == 2 and "no probe for G2" in done.stderr


def test_the_g12_probe_is_the_live_sidecar_suite_and_fails_unarmed(tmp_path: Path) -> None:
    probe = REAL_GATE.parent / "node_gate_probes" / "G12.sh"
    assert 'release_check_suites.py" --only sidecars' in probe.read_text()
    env = {"PATH": os.environ["PATH"]}
    done = subprocess.run(
        ["bash", str(probe)], env=env, capture_output=True, text=True, check=False
    )
    assert done.returncode != 0 and "search_ok=1" not in done.stdout


@pytest.mark.parametrize(
    "platform,gate",
    [
        ("amd", "amd_linux_node_gate.sh"),
        ("mac", "mac_node_gate.sh"),
    ],
)
def test_every_required_evidence_row_has_a_probe(platform: str, gate: str) -> None:
    """The actual gate's full evidence checks have executable probes for their platform."""
    scripts = REPO / "scripts"
    source = (scripts / gate).read_text()
    required = set(re.findall(r"^  need_evidence (G\d+) \|\| return", source, re.MULTILINE))
    assert required
    probes = scripts / "node_gate_probes"
    split = {"G4", "G5", "G6", "G8"}
    missing = {
        row
        for row in required
        if not os.access(
            probes / f"{row}{'-mac' if platform == 'mac' and row in split else ''}.sh",
            os.X_OK,
        )
    }
    assert not missing, f"{platform} lacks executable probes for {sorted(missing)}"
