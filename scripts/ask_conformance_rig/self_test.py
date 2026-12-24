"""Live self-test for the isolated container created by run.sh."""

from __future__ import annotations

import http
import json
import os
import shlex
import shutil
import ssl
import stat
import subprocess
import sys
import time
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any, Final, TextIO

REPO: Final = Path("/rig/repo")
STATE: Final = Path("/rig/state")
HOME: Final = STATE / "node"
LOG: Final = STATE / "node.log"
URL: Final = "http://localhost:8787"
ADMIN: Final = STATE / "askconf-ragon-admin"
UNIT_WAIT_S: Final = 240
RIG_UID: Final = 2000
PRIVATE_MODE: Final = 0o600
DOCKER_RUNNING: Final = "true"


def run_python(script: str, *args: str, stdout: TextIO | None = None) -> None:
    """Run a repository entry point with the node's Python dependencies."""
    subprocess.run(
        [sys.executable, str(REPO / "scripts" / script), *args],
        check=True,
        stdout=stdout,
        timeout=300,
    )


def seed_node() -> dict[str, Any]:
    """Start real member SSH and the web and account services, saving the values privately."""
    path = STATE / "seed.json"
    with path.open("w", encoding="utf-8") as out:
        run_python(
            "ask_conformance_node.py",
            "--home",
            str(HOME),
            "--log",
            str(LOG),
            "--url",
            URL,
            "--serve",
            shlex.join(["bash", str(Path(__file__).with_name("run.sh")), "--serve"]),
            "--member-admin",
            "auto",
            "--remote-reach",
            stdout=out,
        )
    return json.loads(path.read_text(encoding="utf-8"))


def remote_endpoint(values: dict[str, Any]) -> None:
    """Exercise the fixture's distinct TLS origin for the remote browser row."""
    host = urllib.parse.urlsplit(values["$remote_url"]).hostname
    proxy = STATE / "nginx"
    proxy.mkdir()
    with (proxy / "certificate.log").open("w", encoding="utf-8") as log:
        subprocess.run(
            [
                "openssl",
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "1",
                "-subj",
                "/CN=askconf-node",
                "-addext",
                f"subjectAltName=IP:{host}",
                "-keyout",
                "key.pem",
                "-out",
                "cert.pem",
            ],
            cwd=proxy,
            stdout=log,
            stderr=log,
            timeout=30,
            check=True,
        )
    config = proxy / "nginx.conf"
    shutil.copyfile(Path(__file__).with_name(config.name), config)
    subprocess.run(["nginx", "-p", str(proxy) + "/", "-c", str(config)], check=True, timeout=30)
    values["$remote_url"] = f"https://{host}:8788"
    request = urllib.request.Request(
        values["$remote_url"] + "/api/admin/v1/nodes",
        headers={"Authorization": f"Bearer {values['token']}"},
    )
    context = ssl.create_default_context(cafile=str(proxy / "cert.pem"))
    with urllib.request.urlopen(request, context=context, timeout=15) as result:
        if result.status != http.HTTPStatus.OK:
            raise RuntimeError("the TLS rig endpoint did not list its seeded nodes")


def start_forge(values: dict[str, Any]) -> None:
    """Start the real Forgejo service through the product's forge.on job."""
    from dreamference.admin.jobs import FINAL_STATES, STATE_DONE, AdminJobs

    record = AdminJobs.start(
        {
            "node": values["$node_primary"],
            "action": "forge.on",
            "inputs": {},
            "admin": {"id": "askconf-proof", "username": values["$admin_user"]},
        },
        str(ADMIN),
    )
    until = time.monotonic() + UNIT_WAIT_S
    while record["state"] not in FINAL_STATES and time.monotonic() < until:
        time.sleep(0.5)
        record = AdminJobs.read(record["id"]) or record
    if record["state"] != STATE_DONE:
        raise RuntimeError(f"forge.on job ended in state {record['state']}")
    subprocess.run(
        ["systemctl", "--user", "is-active", "--quiet", "ragon-forge.service"],
        check=True,
        timeout=15,
    )
    running = subprocess.run(
        ["docker", "container", "inspect", "-f", "{{.State.Running}}", "ragon-forge"],
        capture_output=True,
        text=True,
        check=True,
        timeout=15,
    )
    if running.stdout.strip() != DOCKER_RUNNING:
        raise RuntimeError("the Forgejo container is not running")


def dry_run(values: dict[str, Any]) -> None:
    """Verify the actual dry-run CLI stages every supported catalogue row."""
    from ask_conformance import load_cases
    from ask_conformance_stage_a import MODELS_ABSENT
    from ask_conformance_staging import product_gap

    values_path = STATE / "seed.json"
    values_path.write_text(json.dumps(values), encoding="utf-8")
    out = STATE / "dry.jsonl"
    run_python(
        "ask_conformance_run.py",
        "--dry-run",
        "--home",
        str(HOME),
        "--log",
        str(LOG),
        "--url",
        URL,
        "--values",
        str(values_path),
        "--out",
        str(out),
        "--platform",
        "linux",
        "--surface",
        "browser",
    )
    *rows, counts = [json.loads(line) for line in out.read_text(encoding="utf-8").splitlines()]
    # The rig's node is the product, which registers the Models picker: that row does not apply.
    expected = {
        case["id"]: "product_gap"
        if product_gap(case)
        else "left_out"
        if MODELS_ABSENT in case["setup"]
        else "staged"
        for case in load_cases()
    }
    if len(rows) != len(expected) or {row["case"]: row["status"] for row in rows} != expected:
        raise RuntimeError("the dry run omitted a row or failed to stage it")
    sys.stdout.write(json.dumps(counts) + "\n")


def prove_member(values: dict[str, Any]) -> None:
    """Check all wipe rows' staged record and exercise the real one-time member authorization."""
    from ask_conformance import load_cases
    from ask_conformance_stage_a import member_home, member_record
    from ask_conformance_staging import WIPING_ROWS, stage

    from dreamference.node.node_pairing import NodePairing
    from dreamference.node.node_remove import WIPE_OPERATION

    held = member_record(HOME)
    record = json.loads(held.read_text(encoding="utf-8"))
    member = record["node"]
    if not record.get("wipe_token") or stat.S_IMODE(held.stat().st_mode) != PRIVATE_MODE:
        raise RuntimeError("the live pairing has no private wipe token")
    if member != values["$node_member"] or record["name"] != values["$name_member"]:
        raise RuntimeError("the live pairing did not identify the disposable member")
    for case in load_cases():
        if case["id"] not in WIPING_ROWS:
            continue
        staged = stage(HOME, case, values)
        path = NodePairing.record_path(member)
        private = stat.S_IMODE(path.stat().st_mode) == PRIVATE_MODE
        if member not in staged.values() or not private:
            raise RuntimeError(f"row {case['id']} did not stage the private member record")
        if json.loads(path.read_text(encoding="utf-8")).get("wipe_token") != record["wipe_token"]:
            raise RuntimeError(f"row {case['id']} changed the member's wipe token")
    before = member_home(HOME) / ".config" / "dreamference" / "node-id"
    if not before.is_file():
        raise RuntimeError("the disposable member is already missing")
    rejected = NodePairing.run(record, WIPE_OPERATION, input_text="invalid-fixture-token\n")
    if rejected.returncode == 0 or not before.is_file():
        raise RuntimeError("the member accepted an invalid wipe token")
    wiped = NodePairing.run(record, WIPE_OPERATION, input_text=record["wipe_token"] + "\n")
    if wiped.returncode != 0 or before.exists():
        raise RuntimeError("the disposable member did not accept its staged wipe token")
    sys.stdout.write(
        "Real SSH member authorization rejected the invalid token and wiped the seeded member.\n"
    )


def main() -> None:
    """Run the proof in a fresh container only, without invoking a model."""
    if not Path("/.dockerenv").is_file() or os.getuid() != RIG_UID or Path.cwd() != STATE:
        raise RuntimeError("run the self-test through the isolated container wrapper")
    os.umask(0o077)
    sys.path[:0] = [str(REPO / "tests"), str(REPO)]
    values = seed_node()
    # Forge's user unit resolves the admin executable the same way it does on an installed node.
    admin_link = HOME / ".local" / "bin" / "ragon-admin"
    admin_link.parent.mkdir(parents=True, exist_ok=True)
    admin_link.symlink_to(ADMIN)
    os.environ["HOME"] = str(HOME)
    remote_endpoint(values)
    start_forge(values)
    sys.stdout.write("Real forge.on completed and the Forgejo container is running.\n")
    dry_run(values)
    prove_member(values)


if __name__ == "__main__":
    main()
