"""Synthetic release-gate receipts for the FrontDoor proof."""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
from pathlib import Path
from typing import Any

import pytest

REPO = Path(__file__).resolve().parents[1]
HEAD = "a" * 40
OTHER = "b" * 40
ENGINE = "e" * 40
IMAGE = "ghcr.io/dreamference/ragon-serve@sha256:" + "1" * 64
IMAGE_ID = "sha256:" + "2" * 64
MACHINES = ("3" * 64, "4" * 64)
SCENARIOS = (
    "node-dies-before-the-first-token",
    "node-dies-in-the-answer",
    "queue-when-all-seats-are-taken",
    "queue-position",
    "user-cap",
    "node-takes-the-primary-only",
)
SLICE = "docs/dev/swe-bench/verified357-1.txt"


def digest(data: bytes) -> str:
    """Hash synthetic artifact bytes."""
    return hashlib.sha256(data).hexdigest()


class Fixture:
    """A synthetic planner delivery exercising the real gate entry point."""

    def __init__(self, path: Path) -> None:
        self.repo, self.kit, self.evidence = (path / x for x in ("repo", "kit", "evidence"))
        self.artifacts = self.kit / "fd-1086"
        self.artifacts.mkdir(parents=True)
        for file in (
            "runs/1086.sh",
            "runs/1086.py",
            "runs/common.bash",
            "scripts/frontdoor_two_box.py",
            SLICE,
        ):
            source = REPO / file
            target = self.repo / file
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, target)
        registry = self.repo / "dreamference/hardware/model_matrix_registry.py"
        registry.parent.mkdir(parents=True)
        registry.write_text(
            f'QWEN38_RAGON_ENGINE_COMMIT: Final[str] = "{ENGINE}"\n'
            f'QWEN38_RAGON_IMAGE: Final[str] = (\n    "{IMAGE}"\n)\n',
            encoding="utf-8",
        )
        launcher = self.kit / "bin/ragon"
        launcher.parent.mkdir()
        launcher.write_bytes(b"synthetic launcher")
        launcher.chmod(0o755)
        self.manifest = {
            "format": "fd-1086/1",
            "booking": "synthetic-booking",
            "door": "https://primary.invalid",
            "primary": MACHINES[0],
            "nodes": dict(zip(("local", "remote"), MACHINES, strict=True)),
        }
        candidate = {
            "head": HEAD,
            "launcher_sha256": digest(launcher.read_bytes()),
            "engine_commit": ENGINE,
            "engine_image": IMAGE,
            "image_id": IMAGE_ID,
            "models_http": 200,
        }
        self.candidate = dict.fromkeys(MACHINES, candidate)
        as_found = {
            **candidate,
            "head": OTHER,
            "guard_active": True,
            "gpu_lock_free": True,
            "setup_sha256": "5" * 64,
            "inventory": {
                "images": [IMAGE_ID],
                "containers": ["engine"],
                "networks": ["default"],
                "units": ["guard"],
            },
        }
        snapshots = dict.fromkeys(MACHINES, as_found)
        run_base: dict[str, Any] = {
            "booking": self.manifest["booking"],
            "door": self.manifest["door"],
            "before": snapshots,
            "after": snapshots,
        }
        self.write(
            "functional-run.json",
            {
                **run_base,
                "exit_code": 0,
                "suite_sha256": digest((self.repo / "scripts/frontdoor_two_box.py").read_bytes()),
                "scenarios": dict.fromkeys(SCENARIOS, self.candidate),
            },
        )
        self.write(
            "functional.json",
            {"scenarios": [{"scenario": name, "result": "pass"} for name in SCENARIOS]},
        )
        self.write(
            "counted-run.json",
            {
                **run_base,
                "runs": [{"name": f"run-{i}", "during": self.candidate} for i in range(1, 4)],
            },
        )
        tasks = [
            line.partition("#")[0].strip() for line in (self.repo / SLICE).read_text().splitlines()
        ]
        self.tasks = [task for task in tasks if task]
        assert len(self.tasks) == 39
        for index in range(1, 4):
            rows, routes = [], []
            for j, task in enumerate(self.tasks):
                thread = f"synthetic-{index}-{j}"
                rows.append(
                    {
                        "instance_id": task,
                        "run": f"run-{index}",
                        "threads": [thread],
                        "counted": True,
                        "graded": True,
                        "status": "done",
                        "resolved": j < 26 + index,
                        "commit": HEAD,
                        "image": IMAGE,
                        "bin_sha": candidate["launcher_sha256"],
                        "rt_hash": "6" * 64,
                    }
                )
                key = digest(f"bench-subject\x00thread-id:{thread}".encode())
                routes.append(
                    {
                        "session": key,
                        "user": "bench-subject",
                        "status": 200,
                        "outcome": "finished",
                        "node": "local" if j % 2 else "remote",
                    }
                )
            self.write_rows(f"counted-{index}.jsonl", rows)
            self.write_rows(f"routing-{index}.jsonl", routes)
        self.write(
            "band.json",
            {
                "image": IMAGE,
                "status": "accepted",
                "by": "synthetic approval",
                "runs": [25, 28, 30],
            },
        )

    def write(self, name: str, data: Any) -> None:
        """Write one artifact."""
        (self.artifacts / name).write_text(json.dumps(data), encoding="utf-8")

    def read(self, name: str) -> Any:
        """Read one artifact for mutation."""
        return json.loads((self.artifacts / name).read_bytes())

    def rows(self, name: str) -> list[dict[str, Any]]:
        """Read a fixture's native row data."""
        return [json.loads(row) for row in (self.artifacts / name).read_bytes().splitlines()]

    def write_rows(self, name: str, rows: list[dict[str, Any]]) -> None:
        """Keep the original newline-delimited shape."""
        (self.artifacts / name).write_text(
            "".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8"
        )

    def seal(self) -> None:
        """Represent publication by the synthetic planner."""
        self.manifest["files"] = {p.name: digest(p.read_bytes()) for p in self.artifacts.iterdir()}
        (self.kit / "manifest.json").write_text(
            json.dumps(
                {
                    "head": HEAD,
                    "platform": "spark",
                    "frontdoor_1086": self.manifest,
                }
            ),
            encoding="utf-8",
        )

    def run(self, *, seal: bool = True) -> subprocess.CompletedProcess[str]:
        """Run the actual script with fixture paths only."""
        if seal:
            self.seal()
        return subprocess.run(
            ["bash", str(self.repo / "runs/1086.sh")],
            env={
                **os.environ,
                "RUN_REPO": str(self.repo),
                "RUN_EVIDENCE": str(self.evidence),
                "RUN_KIT": str(self.kit),
                "RUN_ISSUE": "1086",
                "RUN_PLATFORM": "spark",
                "RUN_HEAD": HEAD,
            },
            capture_output=True,
            text=True,
            timeout=15,
            check=False,
        )

    def fails(self, message: str) -> None:
        """Require a failing final receipt and no passing evidence file."""
        done = self.run()
        assert done.returncode == 1
        assert done.stdout.strip().splitlines()[-1] == final_line("FAIL")
        assert message in done.stderr
        assert not (self.evidence / "receipt.json").exists()


@pytest.fixture
def fixture(tmp_path: Path) -> Fixture:
    """Supply an isolated delivery."""
    return Fixture(tmp_path)


def final_line(result: str) -> str:
    """Build the expected coord-run receipt."""
    return f"RUN-RESULT issue=1086 result={result} platform=spark head={HEAD} needs=two-nodes,gpu,model"


def test_matching_candidate_passes(fixture: Fixture) -> None:
    done = fixture.run()
    assert done.returncode == 0, done.stdout + done.stderr
    assert done.stdout.strip().splitlines()[-1] == final_line("PASS")
    receipt = json.loads((fixture.evidence / "receipt.json").read_bytes())
    assert receipt["head"] == HEAD
    assert receipt["engine_commit"] == ENGINE
    assert receipt["functional"] == list(SCENARIOS)
    assert receipt["counted"] == {"solved": [27, 28, 29], "median": 28, "band": [25, 30]}


@pytest.mark.parametrize("proof", ["functional", "counted"])
@pytest.mark.parametrize(
    "field,bad",
    [
        ("engine_commit", OTHER),
        ("head", OTHER),
        ("engine_image", "another-image"),
        ("image_id", "sha256:" + "7" * 64),
        ("launcher_sha256", "8" * 64),
    ],
)
def test_candidate_mismatch(fixture: Fixture, proof: str, field: str, bad: str) -> None:
    file = f"{proof}-run.json"
    data = fixture.read(file)
    during = data["scenarios"][SCENARIOS[2]] if proof == "functional" else data["runs"][1]["during"]
    during[MACHINES[1]][field] = bad
    fixture.write(file, data)
    fixture.fails("different immutable image IDs" if field == "image_id" else f"{field} mismatch")


@pytest.mark.parametrize("proof", ["functional", "counted"])
@pytest.mark.parametrize("field", ["inventory", "guard_active", "gpu_lock_free", "setup_sha256"])
def test_missing_handback_is_refused(fixture: Fixture, proof: str, field: str) -> None:
    file = f"{proof}-run.json"
    data = fixture.read(file)
    # Symmetrically absent evidence must still fail.
    for phase in ("before", "after"):
        del data[phase][MACHINES[0]][field]
    fixture.write(file, data)
    fixture.fails(f"{proof} before")


def test_changed_handback_is_refused(fixture: Fixture) -> None:
    data = fixture.read("counted-run.json")
    data["after"][MACHINES[1]]["inventory"]["networks"].append("temporary")
    fixture.write("counted-run.json", data)
    fixture.fails("machines were not restored")


def test_expected_fail_is_not_a_functional_pass(fixture: Fixture) -> None:
    report = fixture.read("functional.json")
    report["scenarios"][2]["result"] = "expected-fail"
    fixture.write("functional.json", report)
    fixture.fails("all six scenarios must pass")


@pytest.mark.parametrize(
    "field,bad,hint",
    [
        ("commit", OTHER, "row commit mismatch"),
        ("image", "other", "row image mismatch"),
        ("graded", False, "incomplete grade"),
        ("rt_hash", "9" * 64, "runtime changed"),
    ],
)
def test_native_counted_provenance(fixture: Fixture, field: str, bad: object, hint: str) -> None:
    name = "counted-2.jsonl"
    rows = fixture.rows(name)
    rows[0][field] = bad
    fixture.write_rows(name, rows)
    fixture.fails(hint)


def test_one_answering_node_is_refused(fixture: Fixture) -> None:
    name = "routing-3.jsonl"
    rows = fixture.rows(name)
    for row in rows:
        row["node"] = "local"
    fixture.write_rows(name, rows)
    fixture.fails("both booked nodes did not answer")


def test_unattributed_task_is_refused(fixture: Fixture) -> None:
    name = "routing-2.jsonl"
    fixture.write_rows(name, fixture.rows(name)[1:])
    fixture.fails("no attributable door answer")


def test_missing_artifact_is_refused(fixture: Fixture) -> None:
    (fixture.artifacts / "counted-3.jsonl").unlink()
    fixture.fails("incomplete artifact inventory")


def test_tampered_artifact_removes_previous_pass(fixture: Fixture) -> None:
    assert fixture.run().returncode == 0
    (fixture.artifacts / "functional.json").write_text("{}", encoding="utf-8")
    done = fixture.run(seal=False)
    assert done.returncode == 1
    assert done.stdout.strip().splitlines()[-1] == final_line("FAIL")
    assert "artifact digest mismatch" in done.stderr
    assert not (fixture.evidence / "receipt.json").exists()


def test_band_on_another_image_is_refused(fixture: Fixture) -> None:
    band = fixture.read("band.json")
    band["image"] = "another-image"
    fixture.write("band.json", band)
    fixture.fails("no accepted band")


@pytest.mark.parametrize("reference_size,passes", [(31, True), (35, False)])
def test_under_band_is_paired_against_reference(
    fixture: Fixture, reference_size: int, passes: bool
) -> None:
    band = fixture.read("band.json")
    band["runs"] = [29, reference_size, 36]
    band["median_run"] = {task: i < reference_size for i, task in enumerate(fixture.tasks)}
    fixture.write("band.json", band)
    if passes:
        done = fixture.run()
        assert done.returncode == 0, done.stdout + done.stderr
        receipt = json.loads((fixture.evidence / "receipt.json").read_bytes())
        assert receipt["counted"]["one_sided_p"] == 0.125
    else:
        fixture.fails("significant quality loss")
