# est_minutes=2
# Native Windows proof for tracker #881: fail-closed cloud-task admission across
# primary and secondary gate routes (with [features] remote_sessions off and on)
# and the worker sandbox, plus row4_sandbox_probe.py native Windows evidence.
$ErrorActionPreference = 'Stop'

$issue = if ($env:RUN_ISSUE) { $env:RUN_ISSUE } else { '881' }
$platform = if ($env:RUN_PLATFORM) { $env:RUN_PLATFORM } else { 'windows' }
$repo = if ($env:RUN_REPO) { $env:RUN_REPO } else { (Resolve-Path (Join-Path $PSScriptRoot '..')).Path }
$head = if ($env:RUN_HEAD) { $env:RUN_HEAD } else { (& git -C $repo rev-parse HEAD 2>$null).Trim() }
if (-not $head) { $head = 'unknown' }

$workRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("ragon-881-" + [guid]::NewGuid().ToString('N'))
$evidence = if ($env:RUN_EVIDENCE) { $env:RUN_EVIDENCE } else { Join-Path $workRoot 'evidence' }
New-Item -ItemType Directory -Force -Path $workRoot, $evidence | Out-Null

$result = 'FAIL'
$exitCode = 1

try {
    $pyExe = $null
    if ($env:RUN_KIT) {
        $candPy = Join-Path $env:RUN_KIT 'python\python.exe'
        $candZip = Join-Path $env:RUN_KIT 'python.zip'
        if (Test-Path $candPy) {
            $pyExe = $candPy
        } elseif (Test-Path $candZip) {
            $pyDir = Join-Path $workRoot 'python'
            Expand-Archive -LiteralPath $candZip -DestinationPath $pyDir -Force
            Get-ChildItem -Path $pyDir -Filter 'python*._pth' | ForEach-Object {
                $lines = Get-Content $_.FullName | ForEach-Object {
                    if ($_ -match '^#\s*import site') { 'import site' } else { $_ }
                }
                Set-Content -LiteralPath $_.FullName -Value ($lines + @($repo)) -Encoding UTF8
            }
            $pyExe = Join-Path $pyDir 'python.exe'
        }
    }
    if (-not $pyExe) {
        $cmd = Get-Command python.exe -ErrorAction SilentlyContinue
        if ($cmd) { $pyExe = $cmd.Source }
    }
    if (-not $pyExe -or -not (Test-Path $pyExe)) {
        throw 'No Python interpreter found for runs/881.ps1'
    }

    $ragonExe = $null
    $candidates = @()
    if ($env:RUN_KIT) {
        $candidates += (Join-Path $env:RUN_KIT 'ragon.exe')
        $candidates += (Join-Path $env:RUN_KIT 'resources\ragon.exe')
    }
    $candidates += (Join-Path $repo 'ragon-rs\target\release\ragon.exe')
    $candidates += (Join-Path $repo 'codex-rs\target\release\ragon.exe')
    foreach ($c in $candidates) {
        if ($c -and (Test-Path $c)) { $ragonExe = (Resolve-Path $c).Path; break }
    }
    if (-not $ragonExe) {
        $rcmd = Get-Command ragon.exe -ErrorAction SilentlyContinue
        if ($rcmd) { $ragonExe = $rcmd.Source }
    }
    if (-not $ragonExe -or -not (Test-Path $ragonExe)) {
        throw 'No ragon.exe binary found for runs/881.ps1'
    }

    $isoHome = Join-Path $workRoot 'home'
    New-Item -ItemType Directory -Force -Path $isoHome | Out-Null

    $driver = Join-Path $workRoot 'verify_881.py'
    $pyCode = @'
import asyncio
import hashlib
import json
import os
import shutil
import sys
import types
from pathlib import Path

repo = Path(sys.argv[1]).resolve()
ragon_exe = str(Path(sys.argv[2]).resolve())
evidence_dir = Path(sys.argv[3]).resolve()
work_root = Path(sys.argv[4]).resolve()

sys.path.insert(0, str(repo))
for pkg, rel in (
    ("dreamference", "dreamference"),
    ("dreamference.remote", "dreamference/remote"),
    ("dreamference.vllm_server", "dreamference/vllm_server"),
):
    if pkg not in sys.modules:
        mod = types.ModuleType(pkg)
        mod.__path__ = [str(repo / rel)]
        sys.modules[pkg] = mod

import subprocess
from dreamference.remote import cloud_task_platform as plat
from dreamference.remote.cloud_node_job import NodeJob
from dreamference.remote.cloud_task_isolation import Isolation
from dreamference.remote.cloud_task_sandbox import MODEL_ENDPOINT, Sandbox
from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server import model_gate_placement as mgp
from dreamference.vllm_server.model_gate_cloud import CloudTasks
from dreamference.vllm_server.model_gate_service import ModelGateService
import importlib.util

assert sys.platform == "win32", f"expected win32, got {sys.platform}"
assert plat.WINDOWS_NETWORK_DENIAL_PROVEN is False
assert "win32" in mgc.NO_SANDBOX

ver = subprocess.run([ragon_exe, "--version"], capture_output=True, text=True, timeout=30, check=False)
assert ver.returncode == 0, f"ragon.exe --version failed: {ver.returncode} {ver.stderr}"
ragon_version = ver.stdout.strip()
ragon_sha256 = hashlib.sha256(Path(ragon_exe).read_bytes()).hexdigest()

spec = importlib.util.spec_from_file_location(
    "row4_sandbox_probe", repo / "scripts" / "cloud_proof" / "row4_sandbox_probe.py"
)
assert spec and spec.loader
probe_mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe_mod)

row4_out = evidence_dir / "row4-win32.txt"
rc = probe_mod.main([
    "--platform", "win32",
    "--ragon", ragon_exe,
    "--windows-evidence",
    "--out", str(row4_out),
])
assert rc == 0, f"row4_sandbox_probe exited {rc}"
row4_lines = [ln.strip() for ln in row4_out.read_text(encoding="utf-8").splitlines() if ln.strip()]
assert any(ln == "ROW4 PASS windows-gate proven=False refused=True" for ln in row4_lines), row4_lines
evidence_map = {}
for ln in row4_lines:
    parts = ln.split(" ", 3)
    if len(parts) == 4 and parts[1] == "EVIDENCE":
        evidence_map[parts[2]] = parts[3]
for key in ("write-task-folder", "write-user-home", "read-user-home", "net-loopback", "net-outside"):
    assert key in evidence_map, f"missing row4 evidence {key}: {row4_lines}"
for key in ("write-user-home", "read-user-home", "net-loopback", "net-outside"):
    assert "control allowed (exit 0)" in evidence_map[key], (key, evidence_map[key])
# While WINDOWS_NETWORK_DENIAL_PROVEN is False, the unelevated sandbox does not yet
# deny outside reads and network access; verify the native evidence confirms why the
# gate and worker keep admission closed.
unisolated = [
    key for key in ("read-user-home", "net-loopback", "net-outside")
    if evidence_map[key].startswith("allowed (exit 0)")
]
assert unisolated, f"expected unisolated read/network evidence while proven=False: {evidence_map}"

# Worker and sandbox fail-closed checks on win32
calls = []
def fake_runner(argv, **kwargs):
    calls.append(argv)
    raise AssertionError("runner must never execute while Windows sandbox is unproven")

model = {MODEL_ENDPOINT: "http://127.0.0.1:8000"}
job_doc = {
    "task_id": "task_win881",
    "repo_url": "https://forge.example/acme/repo.git",
    "branch": "main",
    "prompt": "add y",
}
for verified in (False, True):
    sb = Sandbox("win32", model, ragon=ragon_exe, windows_verified=verified)
    assert not sb.ready(), f"Sandbox ready() opened for verified={verified}"
    jobs_root = work_root / f"jobs-{int(verified)}"
    nj = NodeJob(
        Isolation(str(jobs_root), plat.own_sandbox_namespace, plat.keep_namespace),
        sb,
        fake_runner,
    )
    out = nj.run(job_doc, lambda _d: True)
    assert out.status == "failed" and calls == [], (out, calls)
    assert not jobs_root.exists(), f"task root created despite closed admission: {jobs_root}"
    sp = Isolation(str(work_root / f"sp-{int(verified)}"), plat.own_sandbox_namespace, plat.keep_namespace).create("task_sp")
    assert sp is not None
    try:
        sb.wrap(sp, ["ragon", "exec", "-"])
    except plat.SandboxUnavailableError:
        pass
    else:
        raise AssertionError(f"wrap succeeded for verified={verified}")

# Negative control 1: worker guard opens only when WINDOWS_NETWORK_DENIAL_PROVEN is True
plat.WINDOWS_NETWORK_DENIAL_PROVEN = True
try:
    sb_ctrl = Sandbox("win32", model, ragon=ragon_exe, windows_verified=True)
    assert sb_ctrl.ready(), "negative control failed: Sandbox stayed closed when flag flipped"
    sp_ctrl = Isolation(str(work_root / "sp-ctrl"), plat.own_sandbox_namespace, plat.keep_namespace).create("task_ctrl")
    assert sp_ctrl is not None
    wrapped = sb_ctrl.wrap(sp_ctrl, ["ragon", "exec", "-"])
    assert wrapped[:4] == [ragon_exe, "-c", 'windows.sandbox="unelevated"', "sandbox"], wrapped
finally:
    plat.WINDOWS_NETWORK_DENIAL_PROVEN = False

# Live loopback ModelGateService HTTP checks on native win32: switch off, default, and switch on
ALICE = "sk-ragon-alice"
USERS = {ALICE: "alice"}
DIFF = "diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -1 +1,2 @@\n a\n+b\n"

async def serve_json(handler):
    async def one(reader, writer):
        head = await reader.readuntil(b"\r\n\r\n")
        lines = head.decode("latin-1").split("\r\n")
        method, path, _ = lines[0].split(" ", 2)
        headers = {k.lower(): v.strip() for k, _, v in (ln.partition(":") for ln in lines[1:] if ln)}
        code, doc = handler(method, path, headers)
        payload = json.dumps(doc).encode("utf-8")
        writer.write(
            f"HTTP/1.1 {code} OK\r\nContent-Length: {len(payload)}\r\nConnection: close\r\n\r\n".encode("ascii")
            + payload
        )
        await writer.drain()
        writer.close()
    srv = await asyncio.start_server(one, "127.0.0.1", 0)
    return srv, srv.sockets[0].getsockname()[1]

async def http_call(port, method, path, bearer=ALICE, doc=None):
    data = json.dumps(doc).encode("utf-8") if doc is not None else b""
    lines = [f"{method} {path} HTTP/1.1", "Host: localhost"]
    if bearer:
        lines.append(f"Authorization: Bearer {bearer}")
    lines += [f"Content-Length: {len(data)}", "Connection: close"]
    reader, writer = await asyncio.open_connection("127.0.0.1", port)
    writer.write(("\r\n".join(lines) + "\r\n\r\n").encode("ascii") + data)
    await writer.drain()
    raw = await asyncio.wait_for(reader.read(), 10)
    writer.close()
    head_bytes, _, body_bytes = raw.partition(b"\r\n\r\n")
    status_code = int(head_bytes.split(b" ", 2)[1])
    parsed = json.loads(body_bytes.decode("utf-8")) if body_bytes else {}
    return status_code, parsed

async def check_gates():
    def accounts_handler(_m, _p, headers):
        user = USERS.get(headers.get("authorization", "").removeprefix("Bearer "))
        if not user:
            return 401, {"error": {"message": "unauthorized"}}
        return 200, {"preferred_username": user, "sub": f"id-{user}", "user_id": f"id-{user}", "username": user}

    def engine_handler(_m, path, _h):
        if path != "/v1/models":
            return 404, {}
        return 200, {"object": "list", "data": [{"id": "qwen", "object": "model"}]}

    acc_srv, acc_port = await serve_json(accounts_handler)
    eng_srv, eng_port = await serve_json(engine_handler)
    state_p = work_root / "gate-primary"
    state_s = work_root / "gate-secondary"
    state_p.mkdir()
    state_s.mkdir()
    gate_p = ModelGateService(
        ("127.0.0.1", 0),
        ("127.0.0.1", eng_port),
        str(state_p),
        accounts=("127.0.0.1", acc_port),
        app_server_socket=str(work_root / "p.sock"),
    )
    gate_s = ModelGateService(
        ("127.0.0.1", 0),
        ("127.0.0.1", eng_port),
        str(state_s),
        accounts=("127.0.0.1", acc_port),
        app_server_socket=str(work_root / "s.sock"),
    )
    port_p = await gate_p.start()
    port_s = await gate_s.start()
    try:
        key_hex = "11" * 32
        (state_p / mgp.PLACEMENT_FILE).write_text(json.dumps({
            "node_id": "P",
            "role": "primary",
            "capacity": 12,
            "peers": [],
            "router": False,
        }), encoding="utf-8")
        (state_s / "node.json").write_text(json.dumps({"secondary": True}), encoding="utf-8")
        (state_s / mgp.PLACEMENT_FILE).write_text(json.dumps({
            "node_id": "S",
            "role": "secondary",
            "key": key_hex,
            "primary": {
                "node_id": "P",
                "host": "127.0.0.1",
                "port": port_p,
                "ca_file": str(work_root / "ca.pem"),
                "server_name": "localhost",
            },
        }), encoding="utf-8")

        env_id = CloudTasks(str(state_p)).add_environment("acme", "https://forge.example/acme/repo.git")
        base_create = {
            "new_task": {"environment_id": env_id, "branch": "main"},
            "input_items": [
                {"type": "message", "role": "user", "content": [{"content_type": "text", "text": "add b"}]}
            ],
        }
        multi_create = {**base_create, "metadata": {"best_of_n": 2}}
        patch_create = {
            "new_task": {"environment_id": env_id, "branch": "main"},
            "input_items": [
                {"type": "pre_apply_patch", "output_diff": {"diff": DIFF}},
                {"type": "message", "role": "user", "content": [{"content_type": "text", "text": "add b"}]},
            ],
        }

        checked = 0
        for cloud_doc in ({"enabled": True}, {"enabled": True, "host": "win32"}):
            (state_p / mgc.CLOUD_FILE).write_text(json.dumps(cloud_doc), encoding="utf-8")
            (state_s / mgc.CLOUD_FILE).write_text(json.dumps(cloud_doc), encoding="utf-8")
            assert not CloudTasks(str(state_p)).can_run()

            for switch_mode in (None, False, True):
                feat_p = state_p / mgc.FEATURES_FILE
                feat_s = state_s / mgc.FEATURES_FILE
                if switch_mode is None:
                    feat_p.unlink(missing_ok=True)
                    feat_s.unlink(missing_ok=True)
                else:
                    feat_p.write_text(json.dumps({"remote_sessions": switch_mode}), encoding="utf-8")
                    feat_s.write_text(json.dumps({"remote_sessions": switch_mode}), encoding="utf-8")
                assert CloudTasks(str(state_p)).remote_sessions_enabled() is (switch_mode is True)

                for payload in (base_create, multi_create, patch_create):
                    code, doc = await http_call(port_p, "POST", "/backend-api/wham/tasks", doc=payload)
                    assert code == 409, (switch_mode, code, doc)
                    assert doc["error"]["code"] == "cloud_needs_linux", doc
                    assert doc["error"]["message"] == mgc.LINUX_ONLY, doc
                    checked += 1

                lcode, ldoc = await http_call(port_p, "GET", "/backend-api/wham/tasks/list")
                assert lcode == 200 and ldoc.get("items") == [], (lcode, ldoc)
                spool_p = state_p / mgc.SPOOL_DIR
                assert not spool_p.exists() or list(spool_p.glob("*.json")) == []

                scode, sdoc = await http_call(port_s, "POST", "/backend-api/wham/tasks", doc=base_create)
                assert scode == 409, (switch_mode, scode, sdoc)
                assert "nodes only compute the model" in sdoc["error"]["message"], sdoc
                assert "Send it to the primary, P." in sdoc["error"]["message"], sdoc
                jcode, _ = await http_call(port_s, "POST", mgc.JOB_PATH, bearer=None, doc=job_doc)
                assert jcode == 401, jcode
                spool_s = state_s / mgc.SPOOL_DIR
                assert not spool_s.exists() or list(spool_s.glob("*.json")) == []
                checked += 1

        # Negative control 2: NO_SANDBOX is the live gate guard
        orig_no_sandbox = mgc.NO_SANDBOX
        mgc.NO_SANDBOX = frozenset({"darwin"})
        try:
            assert CloudTasks(str(state_p)).can_run(), "negative control failed: can_run stayed False"
        finally:
            mgc.NO_SANDBOX = orig_no_sandbox
        return checked
    finally:
        gate_p.server.close()
        gate_s.server.close()
        acc_srv.close()
        eng_srv.close()

gate_checks = asyncio.run(asyncio.wait_for(check_gates(), 30))

summary = {
    "issue": 881,
    "platform": sys.platform,
    "python": sys.version.split()[0],
    "ragon_version": ragon_version,
    "ragon_sha256": ragon_sha256,
    "windows_network_denial_proven": plat.WINDOWS_NETWORK_DENIAL_PROVEN,
    "row4_gate": "ROW4 PASS windows-gate proven=False refused=True",
    "row4_evidence": evidence_map,
    "gate_http_checks": gate_checks,
    "negative_controls": 2,
}
(evidence_dir / "summary.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
print(json.dumps(summary))
'@
    Set-Content -LiteralPath $driver -Value $pyCode -Encoding UTF8

    $prevHome = $env:HOME
    $prevProf = $env:USERPROFILE
    try {
        $env:HOME = $isoHome
        $env:USERPROFILE = $isoHome
        & $pyExe -B $driver $repo $ragonExe $evidence $workRoot
        if ($LASTEXITCODE -ne 0) {
            throw "verify_881.py failed with exit code $LASTEXITCODE"
        }
    } finally {
        $env:HOME = $prevHome
        $env:USERPROFILE = $prevProf
    }

    $result = 'PASS'
    $exitCode = 0
} catch {
    Write-Error $_ -ErrorAction Continue
    $result = 'FAIL'
    $exitCode = 1
} finally {
    if ($env:RUN_EVIDENCE) {
        Remove-Item -LiteralPath $workRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}

Write-Output "RUN-RESULT issue=$issue result=$result platform=$platform head=$head needs=none"
exit $exitCode
