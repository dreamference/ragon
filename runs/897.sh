#!/usr/bin/env bash
# est_minutes=10 needs=model platform=spark scope=shared kit=none tools=node,npm,python3.11
# Proves the four released SDKs against this commit's TLS gate and the resident model.
# Coverage stops at the SDK row. Terminal clients, editors and other platforms need separate runs.
set -euo pipefail
export TMPDIR="$PWD"
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 897 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=model' || exit 1
[[ $RUN_PLATFORM == spark ]] || exit 1

engine=
for port in ${RAGON_RUN_ENGINE_PORT:-18000 8000}; do
    if curl -q -fs --noproxy '*' -m 5 "http://127.0.0.1:$port/v1/models" | grep -q '"owned_by": *"ragon-engine"' &&
        curl -q -fs --noproxy '*' -m 5 -H 'Content-Type: application/json' \
            -d '{"messages":[{"role":"user","content":"one two"}]}' \
            "http://127.0.0.1:$port/tokenize" >/dev/null; then
        engine=$port
        break
    fi
done
if [[ -z $engine ]]; then
    # Same disposition as runs/920.sh. The planner records this as a run without a verdict.
    trap - EXIT
    rm -rf -- "$fixture"
    printf '%s\n' 'No verdict: no ragon-serve with /tokenize answers on this box (#914)'
    exit 75
fi

copy_source dreamference tests/fixtures/recorded_engine.py tests/vendor_sdks || exit 1
cd "$fixture/source"
export HOME="$fixture/home" PYTHONPATH="$PWD"
export XDG_CONFIG_HOME="$HOME/.config" XDG_CACHE_HOME="$HOME/.cache"
export XDG_DATA_HOME="$HOME/.local/share" XDG_STATE_HOME="$HOME/.local/state"
export XDG_RUNTIME_DIR="$fixture/runtime" NO_PROXY='localhost,127.0.0.1' no_proxy='localhost,127.0.0.1'
mkdir -p "$HOME" "$XDG_RUNTIME_DIR"
unset PYTHONOPTIMIZE NODE_OPTIONS NODE_TLS_REJECT_UNAUTHORIZED SSL_CERT_DIR
prepare_run_python anthropic==2.25.0 openai==3.76.1 >/dev/null || exit 1
cd tests/vendor_sdks
npm ci --ignore-scripts --no-audit --no-fund --cache "$fixture/npm-cache" >"$RUN_EVIDENCE/npm.log" 2>&1 || exit 1

cat > sdk-matrix.mjs <<'JS'
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import Anthropic from "@anthropic-ai/sdk";
import OpenAI from "openai";

const { RAGON_NODE_URL: baseURL, RAGON_API_KEY: apiKey, RAGON_MODEL: model } = process.env;
const a = new Anthropic({baseURL, apiKey});
const args = { model, messages: [{role: "user", content: "Reply with the single word ORBIT."}], max_tokens: 1024 };
const toolsAsk = [{role: "user", content: "Call weather with city Oslo."}];
const schema = {type: "object", properties: {city: {type: "string"}}, required: ["city"]};
const tool = {name: "weather", description: "Get the weather in a city."};
let failed = false;

async function check(name, run) {
    try {
        await run();
        console.log(`ok: ${name}`);
    } catch (error) {
        console.log(`FAIL: ${name} (${error.name}, HTTP ${error.status ?? "-"})`);
        failed = true;
    }
}

if (process.argv[2] === "off") {
    const expected = JSON.parse(readFileSync(process.argv[3], "utf8"));
    await check("anthropic-typescript switched off", async () => {
        await assert.rejects(a.messages.create(args), error => {
            assert.ok(error instanceof Anthropic.NotFoundError);
            assert.ok(!error.headers.get("request-id"));
            if ("json" in expected) {
                assert.deepEqual(error.error, expected.json);
            } else {
                assert.equal(error.error, undefined);
                assert.ok(error.message.includes(expected.text));
            }
            return true;
        });
    });
} else {
    const chat = new OpenAI({baseURL: baseURL + "/v1", apiKey}).chat.completions;
    for (const [name, path] of [["anthropic", "@anthropic-ai/sdk"], ["openai", "openai"]]) {
        const {version} = JSON.parse(readFileSync(`node_modules/${path}/package.json`, "utf8"));
        console.log(`${name}-typescript ${version}`);
    }
    await check("anthropic-typescript plain", async () => {
        const turn = await a.messages.create(args);
        assert.match(turn.content.filter(b => b.type === "text").map(b => b.text).join(""), /\bORBIT\b/i);
    });
    await check("anthropic-typescript stream", async () => {
        const stream = a.messages.stream(args);
        let text = "";
        stream.on("text", delta => { text += delta; });
        assert.equal((await stream.finalMessage()).stop_reason, "end_turn");
        assert.match(text, /\bORBIT\b/i);
    });
    await check("anthropic-typescript tool", async () => {
        const turn = await a.messages.create({...args, messages: toolsAsk,
            tools: [{...tool, input_schema: schema}], tool_choice: {type: "tool", name: tool.name}});
        const calls = turn.content.filter(b => b.type === "tool_use");
        assert.equal(turn.stop_reason, "tool_use");
        assert.equal(calls.length, 1);
        assert.ok(calls[0].id);
        assert.equal(calls[0].name, tool.name);
        assert.deepEqual(calls[0].input, {city: "Oslo"});
    });
    await check("openai-typescript plain", async () => {
        assert.match((await chat.create(args)).choices[0].message.content, /\bORBIT\b/i);
    });
    await check("openai-typescript stream", async () => {
        let text = "", reason;
        for await (const chunk of await chat.create({...args, stream: true})) {
            for (const c of chunk.choices) {
                text += c.delta.content || "";
                reason = c.finish_reason || reason;
            }
        }
        assert.equal(reason, "stop");
        assert.match(text, /\bORBIT\b/i);
    });
    await check("openai-typescript tool", async () => {
        const [turn] = (await chat.create({...args, messages: toolsAsk,
            tools: [{type: "function", function: {...tool, parameters: schema}}],
            tool_choice: {type: "function", function: {name: tool.name}}})).choices;
        assert.equal(turn.finish_reason, "tool_calls");
        assert.equal(turn.message.tool_calls.length, 1);
        const [call] = turn.message.tool_calls;
        assert.ok(call.id);
        assert.equal(call.function.name, tool.name);
        assert.deepEqual(JSON.parse(call.function.arguments), {city: "Oslo"});
    });
}
process.exitCode = Number(failed);
JS
cd ../..
"$RUN_PYTHON" -u - "$fixture/state" "$engine" "$RUN_EVIDENCE" <<'PY'
import http.client
import json
import os
import re
import secrets
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path
from importlib.metadata import version

from anthropic import Anthropic, NotFoundError
from openai import OpenAI

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.vllm_server.model_gate_tls import STAGED_DIR, ModelGateTls

repo = Path.cwd()
sys.path.insert(0, str(repo / "tests" / "fixtures"))
from recorded_engine import with_accounts

state, port, evidence = Path(sys.argv[1]), int(sys.argv[2]), Path(sys.argv[3])
packages = repo / "tests" / "vendor_sdks"
operations = ("plain", "stream", "tool")
passed = set()


def engine_request(method, path, body=None):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    try:
        connection.request(method, path, json.dumps(body) if body else None,
                           {"Content-Type": "application/json"})
        reply = connection.getresponse()
        return reply.status, reply.read()
    finally:
        connection.close()


def check(name, run):
    try:
        run()
    except Exception as error:
        print(f"FAIL: {name} ({type(error).__name__}, HTTP {getattr(error, 'status_code', '-')})")
        return False
    print(f"ok: {name}")
    return True


def python_sdk(name, plain, stream, tool):
    print(f"{name}-python {version(name)}")
    for operation, run in zip(operations, (plain, stream, tool), strict=True):
        case = f"{name}-python {operation}"
        if check(case, run):
            passed.add(case)


def text_ok(text):
    assert re.search(r"\bORBIT\b", text or "", re.I)


def anthropic_cases(client, args, tool_args, tool, schema):
    def plain():
        turn = client.messages.create(**args)
        text_ok("".join(b.text for b in turn.content if b.type == "text"))

    def stream():
        with client.messages.stream(**args) as events:
            text_ok("".join(events.text_stream))
            assert events.get_final_message().stop_reason == "end_turn"

    def tools():
        turn = client.messages.create(**tool_args, tools=[dict(tool, input_schema=schema)],
                                      tool_choice={"type": "tool", "name": tool["name"]})
        call, = [b for b in turn.content if b.type == "tool_use"]
        assert turn.stop_reason == "tool_use" and call.id
        assert call.name == tool["name"] and call.input == {"city": "Oslo"}

    python_sdk("anthropic", plain, stream, tools)


def openai_cases(client, args, tool_args, tool, schema):
    create = client.chat.completions.create

    def plain():
        text_ok(create(**args).choices[0].message.content)

    def stream():
        with create(**args, stream=True) as events:
            choices = [choice for chunk in events for choice in chunk.choices]
        text_ok("".join(choice.delta.content or "" for choice in choices))
        assert choices[-1].finish_reason == "stop"

    def tools():
        turn = create(**tool_args,
                      tools=[{"type": "function", "function": dict(tool, parameters=schema)}],
                      tool_choice={"type": "function", "function": {"name": tool["name"]}}).choices[0]
        call, = turn.message.tool_calls
        assert turn.finish_reason == "tool_calls" and call.id
        assert call.function.name == tool["name"] and json.loads(call.function.arguments) == {"city": "Oslo"}

    python_sdk("openai", plain, stream, tools)


def variant(on):
    replacement = gate_dir / "node.json.new"
    replacement.write_text(json.dumps({"claude_api": on}))
    replacement.replace(gate_dir / "node.json")


def node_sdk(*args):
    reply = subprocess.run(["node", "sdk-matrix.mjs", *args], cwd=packages, timeout=360,
                           text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    # The driver prints case names and error types. Keep SDK diagnostics out of the receipt.
    lines = reply.stdout.splitlines()
    for line in lines:
        if re.fullmatch(r"(ok: |FAIL: )?(anthropic|openai)-typescript [A-Za-z0-9. ()/,\-]+", line):
            print(line)
    return reply.returncode, {line.removeprefix("ok: ") for line in lines if line.startswith("ok: ")}


def interrupted(signum, _frame):
    raise SystemExit(128 + signum)


for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
    signal.signal(sig, interrupted)

status, catalog = engine_request("GET", "/v1/models")
assert status == 200
model = next(entry["id"] for entry in json.loads(catalog)["data"] if entry.get("owned_by") == "ragon-engine")
args = dict(model=model, messages=[{"role": "user", "content": "Reply with the single word ORBIT."}],
            max_tokens=1024)
tool_args = dict(args, messages=[{"role": "user", "content": "Call weather with city Oslo."}])
tool = {"name": "weather", "description": "Get the weather in a city."}
schema = {"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]}

gate_dir = state / "gate"
gate_dir.mkdir(parents=True)
assert ModelGateTls.stage(ModelGateTls.ensure(state / "tls", ["localhost", "127.0.0.1"]), gate_dir)
ca = str(gate_dir / STAGED_DIR / "ca.pem")
os.environ.update(SSL_CERT_FILE=ca, NODE_EXTRA_CA_CERTS=ca)
store = AccountsStore(state / "accounts.db", primary_name="box", audit_sink=lambda _line: None)
signer = AccountsJwt(state / "key.pem", AccountsService.issuer("box"), "node-1", "box")
store.create_user("sample", secrets.token_urlsafe(24))
key = store.mint_key("sample", "proof")
accounts = AccountsService.server(AccountsOauth(store, signer, log=lambda _line: None), port=0)
threading.Thread(target=accounts.serve_forever, daemon=True).start()
(gate_dir / "auth.json").write_text(json.dumps({"enforce": True}))
variant(True)

gate_log = evidence / "gate.log"
with gate_log.open("w") as log:
    gate = subprocess.Popen(
        [sys.executable, "-c", with_accounts(repo / "dreamference" / "vllm_server", accounts.server_address[1]),
         "--listen", "127.0.0.1:0", "--upstream", f"127.0.0.1:{port}", "--state", str(gate_dir)],
        stdout=log, stderr=log)
try:
    deadline = time.monotonic() + 30
    while True:
        match = re.search(r"on 127\.0\.0\.1:(\d+) in front of", gate_log.read_text())
        if match:
            break
        assert gate.poll() is None and time.monotonic() < deadline, "gate did not start; see gate.log"
        time.sleep(0.1)
    base = f"https://127.0.0.1:{match[1]}"
    os.environ.update(RAGON_NODE_URL=base, RAGON_API_KEY=key, RAGON_MODEL=model)
    with Anthropic(base_url=base, api_key=key) as anthropic, OpenAI(base_url=base + "/v1", api_key=key) as openai:
        anthropic_cases(anthropic, args, tool_args, tool, schema)
        openai_cases(openai, args, tool_args, tool, schema)
        js_status, js_passes = node_sdk()
        passed.update(js_passes)
        expected = {f"{vendor}-{language} {operation}" for vendor in ("anthropic", "openai")
                    for language in ("python", "typescript") for operation in operations}
        print(f"{len(passed & expected)}/12 passed")

        variant(False)
        status, route_error = engine_request("POST", "/v1/messages", args)
        assert status == 404, "the engine did not provide the disabled route baseline"

        try:
            baseline_error = {"json": json.loads(route_error)}
        except json.JSONDecodeError:
            baseline_error = {"text": route_error.decode("utf-8")}

        def python_off():
            try:
                anthropic.messages.create(**args)
            except NotFoundError as error:
                assert not error.response.headers.get("request-id")
                if "json" in baseline_error:
                    assert error.response.json() == baseline_error["json"]
                else:
                    assert error.response.text == baseline_error["text"]
            else:
                raise AssertionError("Messages stayed on")

        python_control = check("anthropic-python switched off", python_off)
        baseline = state / "route-error.json"
        baseline.write_text(json.dumps(baseline_error))
        ts_control, _ = node_sdk("off", str(baseline))
        assert passed == expected and js_status == 0 and python_control and ts_control == 0
finally:
    if gate.poll() is None:
        gate.terminate()
        try:
            gate.wait(timeout=10)
        except subprocess.TimeoutExpired:
            gate.kill()
            gate.wait()
    accounts.shutdown()
    accounts.server_close()
PY
finish_run
