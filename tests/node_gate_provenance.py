"""Test helper: node-gate evidence files with run provenance, as scripts/node_gate_evidence.sh records them."""

import hashlib
from pathlib import Path

RUN_ID = "test-run-1"
CANDIDATE = "0.0.0-test"


def raw_output(text: str) -> str:
    """The probe's raw stdout the evidence stands for (its KEY=VALUE lines)."""
    return "\n".join(line for line in text.splitlines() if not line.startswith("probe_")) + "\n"


def with_provenance(
    text: str, cmd: str = "probe", exit_code: int = 0, run: str = RUN_ID, candidate: str = CANDIDATE
) -> str:
    """Return `text` plus the probe_* lines a gate accepts (digest of every other line)."""
    body = [line for line in text.splitlines() if not line.startswith("probe_")]
    digest = hashlib.sha256(raw_output(text).encode()).hexdigest()
    return (
        "\n".join(body)
        + f"\nprobe_cmd={cmd}\nprobe_script=x\nprobe_exit={exit_code}\nprobe_at=2026-12-20T00:00:00Z"
        + f"\nprobe_run={run}\nprobe_candidate={candidate}\nprobe_digest={digest}\n"
    )


def install_proving_writer(monkeypatch) -> None:
    """Make Path.write_text add provenance to G<n>.env files (an honest probe wrote them)."""
    monkeypatch.setenv("NODE_GATE_RUN_ID", RUN_ID)
    monkeypatch.setenv("NODE_GATE_CANDIDATE", CANDIDATE)
    original = Path.write_text

    def write_text(self, data, *args, **kwargs):
        if self.suffix == ".env" and self.name.startswith("G"):
            original(self.with_suffix(".out"), raw_output(data), *args, **kwargs)
            data = with_provenance(data)
        return original(self, data, *args, **kwargs)

    monkeypatch.setattr(Path, "write_text", write_text)
