"""Grade matching hosted Forge and search conformance receipts."""

import json
import sys
from pathlib import Path
from typing import Any, Final

SUCCESS: Final = "success"
COMPLETED: Final = "completed"

REQUIREMENTS = {
    "windows-sidecars.yml": {
        "Programs": {"Test the forge crate"},
    },
    "search-service-conformance.yml": {
        "conformance": {
            "Check the search listener default",
            "Conformance cases against the built service",
            "Run the live sidecar gate",
        },
    },
}


def grade(run: dict[str, Any], jobs: list[dict[str, Any]], workflow: str, head: str) -> None:
    """Require successful named workflow steps on the requested product head."""
    if run["head_sha"] != head or run["path"].partition("@")[0] != f".github/workflows/{workflow}":
        raise ValueError(f"{workflow}: receipt is from a different workflow or head")
    if run["status"] != COMPLETED or run["conclusion"] != SUCCESS:
        raise ValueError(f"{workflow}: workflow did not complete successfully")
    for name, required in REQUIREMENTS[workflow].items():
        matching = [job for job in jobs if job["name"].split(" / ")[-1] == name]
        if len(matching) != 1 or matching[0]["conclusion"] != SUCCESS:
            raise ValueError(f"{workflow}: {name} did not complete successfully")
        passed = {step["name"] for step in matching[0]["steps"] if step["conclusion"] == SUCCESS}
        if not required <= passed:
            raise ValueError(f"{workflow}: missing successful steps {sorted(required - passed)}")


def main() -> None:
    """Read the recorded Actions run and its paginated job receipts."""
    evidence, head = Path(sys.argv[1]), sys.argv[2]
    for workflow in REQUIREMENTS:
        run = json.loads((evidence / f"{workflow}.run.json").read_text())
        pages = json.loads((evidence / f"{workflow}.jobs.json").read_text())
        jobs = [job for page in pages for job in page["jobs"]]
        if run["head_sha"] == head and run["status"] in {
            "queued",
            "in_progress",
            "waiting",
            "pending",
            "requested",
        }:
            sys.exit(75)
        try:
            grade(run, jobs, workflow, head)
        except ValueError as error:
            sys.exit(str(error))
        sys.stdout.write(f"{workflow}: run {run['id']} passed the required steps at {head}\n")


if __name__ == "__main__":
    main()
