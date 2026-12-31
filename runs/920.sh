#!/usr/bin/env bash
# est_minutes=15 needs=model platform=spark,mac,linux kit=none tools=python3.11
# covers: CA13 on this box, a DGX Spark, a Mac, or Linux with an AMD or RTX card: every Claude field against the gate of
# this commit with the box's own model, the switch off and on. A model without image input must refuse images, and its
# image fields stay unproven; on a DGX Spark that is a failure.
# Not covered: Windows, and each platform this run is not on; each needs its own run with a model served there.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 920 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=model' || exit 1
# The platform by its name in the public table.
case "$RUN_PLATFORM $(uname -s) $(uname -m)" in
    'spark Linux aarch64') proven=dgx-spark ;;
    'mac Darwin arm64') proven=macos ;;
    'linux Linux x86_64')
        if command -v nvidia-smi > /dev/null && nvidia-smi -L 2> /dev/null | grep -q '^GPU '; then
            proven=linux-rtx
        elif [[ -e /dev/kfd ]]; then
            proven=linux-amd
        else
            block_run 'no AMD or RTX card on this box'
        fi
        ;;
    *) exit 1 ;;
esac

# The engine behind the box's own gate, or alone at the public port. It is asked and never changed.
engine=
for port in ${RAGON_RUN_ENGINE_PORT:-18000 8000}; do
    if curl -q -fs -m 10 "http://127.0.0.1:$port/v1/models" | grep -q '"owned_by": *"ragon-engine"' &&
        curl -q -fs -m 10 -H 'Content-Type: application/json' -d '{"messages": [{"role": "user", "content": "one two"}]}' \
            "http://127.0.0.1:$port/tokenize" > /dev/null; then
        engine=$port
        break
    fi
done
if [[ -z $engine ]]; then
    printf '%s\n' 'No verdict: no ragon-serve with /tokenize (#914) answers on this box'
    trap - EXIT
    rm -rf -- "$fixture"
    exit 75
fi

copy_source dreamference tests/fixtures tests/claude_api scripts pyproject.toml || exit 1
prepare_run_python > /dev/null || exit 1
cd "$fixture/source" || exit 1
# The gate, the accounts service, the account, its key and the certificate are the product's own, in a
# state folder of this run and on free loopback ports. No file of the user's node is read.
export HOME="$fixture/home" PYTHONPATH="$PWD"
mkdir -p "$HOME" || exit 1
python3 - "$fixture/state" "$engine" "$RUN_EVIDENCE" "$proven" <<'PY' || exit 1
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

repo = Path.cwd()
sys.path.insert(0, str(repo / "tests" / "fixtures"))
from recorded_engine import with_accounts

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.vllm_server.model_gate_tls import STAGED_DIR, ModelGateTls

state, engine, evidence, platform = Path(sys.argv[1]), sys.argv[2], Path(sys.argv[3]), sys.argv[4]
gate_dir = state / "gate"
gate_dir.mkdir(parents=True)
assert ModelGateTls.stage(ModelGateTls.ensure(state / "tls", ["localhost", "127.0.0.1"]), gate_dir)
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
        "localhost", port, timeout=60, context=ssl.create_default_context(cafile=str(ca)))
    try:
        client.request(method, path, json.dumps(body) if body else None,
                       {"Authorization": "Bearer " + key, "Content-Type": "application/json"})
        reply = client.getresponse()
        return reply.status, reply.getheader("request-id"), json.loads(reply.read() or b"{}")
    finally:
        client.close()


def switched_off(when):
    """The node answers as it did before the switch existed: the OpenAI list, and no Messages route."""
    status, _, listed = ask("GET", "/v1/models")
    assert status == 200 and listed.get("object") == "list" and "has_more" not in listed, (when, status, listed)
    model = listed["data"][0]["id"]
    status, named, answer = ask("POST", "/v1/messages", {
        "model": model, "max_tokens": 1, "messages": [{"role": "user", "content": "ping"}]})
    assert status == 404 and not named and answer.get("type") != "error", (when, status, answer)
    print(f"ok: {when}, the switch is off: no Messages route, the model list as before")
    return model


switch(False)
with socket.socket() as free:
    free.bind(("127.0.0.1", 0))
    port = free.getsockname()[1]
with (evidence / "gate.log").open("w") as log:
    gate = subprocess.Popen(
        [sys.executable, "-c", with_accounts(repo / "dreamference" / "vllm_server", accounts.server_address[1]),
         "--listen", f"127.0.0.1:{port}", "--upstream", f"127.0.0.1:{engine}", "--state", str(gate_dir)],
        stdout=log, stderr=log)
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
        [sys.executable, "scripts/claude_conformance_node.py", "--url", f"https://localhost:{port}", "--ca", str(ca),
         "--counts", "100", "--platform", platform, "--out", str(report)],
        env={**os.environ, "RAGON_API_KEY": key}, text=True, check=False,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    (evidence / "conformance.log").write_text(done.stdout)
    print(done.stdout[-3000:])
    assert done.returncode == 0, f"the conformance command ended with {done.returncode}"
    found = json.loads(report.read_text())
    assert found["platform"] == platform and found["model"] == model, "the report names another node"
    assert found["rows"].get("agree", 0) > 0 and not found["rows"].get("disagree"), found["rows"]
    assert found["observed_fields"], "no field was observed"
    assert len(found["checks"]) == 6 and not any(found["checks"].values()), found["checks"]
    print(f"ok: {len(found['observed_fields'])} fields proven on {model}")
    switch(False)
    switched_off("after")
finally:
    gate.terminate()
    gate.wait(20)
    accounts.shutdown()
PY
finish_run
