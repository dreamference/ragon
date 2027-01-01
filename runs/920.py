"""What runs/920.sh and runs/920.ps1 share (tracker #920).

    920.py card PORT                          which card the ragon-serve at this port of a Linux box runs on
    920.py run STATE PORT EVIDENCE PLATFORM   the Claude fields against this commit's gate and that engine

`run` starts in a copy of the checkout. Exit code 1 of `card`: it cannot be told.
"""

import http.client
import json
import os
import socket
import ssl
import subprocess
import sys
import threading
import time
from pathlib import Path

# The processes that hold an AMD card, as the kernel's compute driver lists them for everybody.
KFD_PROCESSES = Path(os.environ.get("RAGON_RUN_KFD_PROCESSES", "/sys/class/kfd/kfd/proc"))


def engines(port: str) -> set[str]:
    """The process ids of the ragon-serve that was started for a port, also one in a container."""
    found = set()
    for file in Path("/proc").glob("[0-9]*/cmdline"):
        try:
            words = file.read_bytes().decode(errors="replace").split("\0")
        except OSError:
            continue  # it has ended
        given = [
            *zip(words, words[1:], strict=False),
            *(tuple(word.split("=", 1)) for word in words),
        ]
        if Path(words[0]).name == "ragon-serve" and ("--port", port) in given:
            found.add(file.parent.name)
    return found


def card(port: str) -> str | None:
    """The platform whose card the engine holds; None when neither or both say so."""
    pids = engines(port)
    try:
        listed = subprocess.run(
            ["nvidia-smi", "--query-compute-apps=pid", "--format=csv,noheader"],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        ).stdout.split()
    except OSError:
        listed = []
    held = {
        "linux-amd": any((KFD_PROCESSES / pid).exists() for pid in pids),
        "linux-rtx": bool(pids & set(listed)),
    }
    names = [name for name, holds in held.items() if holds]
    return names[0] if len(names) == 1 else None


def memory_of(platform: str) -> list[str]:
    """The option that names this Mac's memory in GiB: it picks the recipe that the node runs."""
    if platform != "macos":
        return []
    size = subprocess.run(
        ["/usr/sbin/sysctl", "-n", "hw.memsize"], capture_output=True, text=True, check=True
    ).stdout
    return ["--memory-gb", str(int(size) >> 30)]


def run(state: Path, engine: str, evidence: Path, platform: str) -> None:
    """The table put to a gate of this commit, with the switch off before and after."""
    repo = Path.cwd()
    sys.path.insert(0, str(repo / "tests" / "fixtures"))
    from recorded_engine import with_accounts

    from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
    from dreamference.vllm_server.model_gate_tls import STAGED_DIR, ModelGateTls

    gate_dir = state / "gate"
    gate_dir.mkdir(parents=True)
    assert ModelGateTls.stage(
        ModelGateTls.ensure(state / "tls", ["localhost", "127.0.0.1"]), gate_dir
    )
    ca = gate_dir / STAGED_DIR / "ca.pem"
    store = AccountsStore(state / "accounts.db", primary_name="box", audit_sink=lambda _line: None)
    signer = AccountsJwt(state / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    store.create_user("sample", "first-password-long-enough")
    key = store.mint_key("sample", "proof")
    accounts = AccountsService.server(AccountsOauth(store, signer, log=lambda _line: None), port=0)
    threading.Thread(target=accounts.serve_forever, daemon=True).start()
    (gate_dir / "auth.json").write_text(json.dumps({"enforce": True}))

    def switch(on):
        """[features] claude_api as the node hands it to its gate, which reads it anew for each request."""
        made = gate_dir / "node.json.new"
        made.write_text(json.dumps({"claude_api": True} if on else {}))
        made.replace(gate_dir / "node.json")

    def ask(method, path, body=None):
        client = http.client.HTTPSConnection(
            "127.0.0.1", port, timeout=60, context=ssl.create_default_context(cafile=str(ca))
        )
        try:
            client.request(
                method,
                path,
                json.dumps(body) if body else None,
                {"Authorization": "Bearer " + key, "Content-Type": "application/json"},
            )
            reply = client.getresponse()
            return reply.status, reply.getheader("request-id"), json.loads(reply.read() or b"{}")
        finally:
            client.close()

    def switched_off(when):
        """The node answers as it did before the switch existed: the OpenAI list, and no Messages route."""
        status, _, listed = ask("GET", "/v1/models")
        assert status == 200 and listed.get("object") == "list" and "has_more" not in listed, (
            when,
            status,
            listed,
        )
        model = listed["data"][0]["id"]
        status, named, answer = ask(
            "POST",
            "/v1/messages",
            {"model": model, "max_tokens": 1, "messages": [{"role": "user", "content": "ping"}]},
        )
        assert status == 404 and not named and answer.get("type") != "error", (when, status, answer)
        print(f"ok: {when}, the switch is off: no Messages route, the model list as before")
        return model

    switch(False)
    with socket.socket() as free:
        free.bind(("127.0.0.1", 0))
        port = free.getsockname()[1]
    with (evidence / "gate.log").open("w") as log:
        gate = subprocess.Popen(
            [
                sys.executable,
                "-c",
                with_accounts(repo / "dreamference" / "vllm_server", accounts.server_address[1]),
                "--listen",
                f"127.0.0.1:{port}",
                "--upstream",
                f"127.0.0.1:{engine}",
                "--state",
                str(gate_dir),
            ],
            stdout=log,
            stderr=log,
        )
    try:
        for _ in range(120):
            assert gate.poll() is None, "the gate ended at its start; see gate.log"
            try:
                socket.create_connection(("127.0.0.1", port), timeout=2).close()
                break
            except OSError:
                time.sleep(0.5)
        model = switched_off("before")
        switch(True)
        report = evidence / f"{platform}.json"
        done = subprocess.run(
            [
                sys.executable,
                "scripts/claude_conformance_node.py",
                "--url",
                f"https://127.0.0.1:{port}",
                "--ca",
                str(ca),
                "--counts",
                "100",
                "--platform",
                platform,
                "--out",
                str(report),
                *memory_of(platform),
            ],
            env={**os.environ, "RAGON_API_KEY": key},
            text=True,
            check=False,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )
        (evidence / "conformance.log").write_text(done.stdout)
        print(done.stdout[-3000:])
        assert done.returncode == 0, f"the conformance command ended with {done.returncode}"
        found = json.loads(report.read_text())
        assert found["platform"] == platform and found["model"] == model, (
            "the report names another node"
        )
        assert found["rows"].get("agree", 0) > 0 and not found["rows"].get("disagree"), found[
            "rows"
        ]
        assert found["observed_fields"], "no field was observed"
        assert len(found["checks"]) == 6 and not any(found["checks"].values()), found["checks"]
        print(
            "ok: pictures by recipe" if found["images"]["recipe"] else "ok: no pictures by recipe"
        )
        print(f"ok: {len(found['observed_fields'])} fields proven on {model}")
        switch(False)
        switched_off("after")
    finally:
        gate.terminate()
        gate.wait(20)
        accounts.shutdown()


if __name__ == "__main__":
    if sys.argv[1] == "card":
        name = card(sys.argv[2])
        print(name or "")
        sys.exit(0 if name else 1)
    run(Path(sys.argv[2]), sys.argv[3], Path(sys.argv[4]), sys.argv[5])
