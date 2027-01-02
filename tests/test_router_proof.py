"""The router's box proof driver on loopback (scripts/router_proof, row 5 of the router, S25).

The placement tests' cluster (two gates, test certificates) runs with the router on, in front of a
stand-in app-server that keeps threads and turns across its own restart. The proof's driver
attaches at the primary like a client; its break and mend stop and start the secondary's
app-server. The same driver runs on the two nodes from `scripts/router_proof/run.sh`.
"""

import ast
import asyncio
import contextlib
import importlib.util
import json
import shutil
import subprocess
import sys
from pathlib import Path

import test_model_gate_placement as tgp
from test_model_gate_placement import ALICE, TEXT, cluster, run
from test_model_gate_router_wiring import RpcAppServer
from test_model_gate_session_ws import frame

from dreamference.vllm_server import model_gate_placement as mgp
from dreamference.vllm_server.model_gate_service import ModelGateService

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "router_proof" / "router_proof.py"
spec = importlib.util.spec_from_file_location("router_proof", SCRIPT)
proof = importlib.util.module_from_spec(spec)
spec.loader.exec_module(proof)

HELD = "S-held"


class ThreadAppServer(RpcAppServer):
    """Keeps threads and their user inputs (a restart keeps them, like the real rollout files)."""

    threads: dict[str, list[str]]

    def thread(self, ident):
        turns = [
            {
                "id": f"{ident}-u{n}",
                "items": [{"type": "userMessage", "content": [{"type": "text", "text": t}]}],
            }
            for n, t in enumerate(self.threads[ident])
        ]
        preview = self.threads[ident][0] if self.threads[ident] else ""
        return {
            "id": ident,
            "name": None,
            "preview": preview,
            "createdAt": 5,
            "updatedAt": 5,
            "status": {"type": "idle"},
            "turns": turns,
        }

    def answer(self, method, params):
        params = params or {}
        if not hasattr(self, "threads"):
            self.threads = {}
        if method == "thread/start":
            ident = f"{self.name}-t{len(self.threads) + 1}"
            self.threads[ident] = []
            return {"thread": self.thread(ident)}
        if method == "thread/fork":
            ident = f"{self.name}-t{len(self.threads) + 1}"
            self.threads[ident] = list(self.threads[params["threadId"]])
            return {"thread": self.thread(ident)}
        if method == "turn/start":
            texts = self.threads[params["threadId"]]
            texts.append(params["input"][0]["text"])
            return {
                "turn": {"id": f"{params['threadId']}-u{len(texts) - 1}", "status": "inProgress"}
            }
        if method in ("thread/read", "thread/resume"):
            return {"thread": self.thread(params["threadId"])}
        if method == "thread/list":
            rows = [self.thread(t) | {"turns": []} for t in self.threads]
            return {"data": rows, "nextCursor": None, "backwardsCursor": None}
        return super().answer(method, params)

    async def converse(self, reader, writer):
        """Answers like the parent, then completes every started turn at once."""
        original = writer.write

        def write(data):
            original(data)
            if b'"turn": {"id"' in data and b'"inProgress"' in data:
                done = json.loads(data[data.index(b"{") :])["result"]["turn"]["id"]
                thread = done.rsplit("-u", 1)[0]
                note = {
                    "method": "turn/completed",
                    "params": {"threadId": thread, "turn": {"id": done, "status": "completed"}},
                }
                original(frame(TEXT, json.dumps(note).encode(), masked=False))

        writer.write = write
        await super().converse(reader, writer)


def routed_cluster(tmp_path, monkeypatch):
    monkeypatch.setattr(tgp, "AppServer", ThreadAppServer)
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: None))
    return cluster(tmp_path)


def route_on(c):
    """The router on (the default with peers), and S holds a thread from before."""
    c.nodes["S"]["app"].threads = {HELD: ["an older question"]}
    path = c.nodes["P"]["state"] / mgp.PLACEMENT_FILE
    document = json.loads(path.read_text())
    document.pop("router")
    path.write_text(json.dumps(document))


async def proved(c, hooks, wait_s=30.0):
    async def open_client():
        address = ("127.0.0.1", c.nodes["P"]["port"])
        link, _ = await proof.attach(address, "localhost", c.cas["P"], ALICE)
        return proof.Client(link)

    return await proof.prove(open_client, hooks, HELD, wait_s)


def test_the_proof_passes_through_an_outage_of_the_secondary(tmp_path, monkeypatch, capsys):
    calls = []

    async def go():
        async with routed_cluster(tmp_path, monkeypatch) as c:
            route_on(c)
            app = c.nodes["S"]["app"]

            async def breaks():
                calls.append("break")
                await app.stop()
                return True

            async def mends():
                calls.append("mend")
                await app.start()
                return True

            async def on_paused():
                calls.append("paused")
                return True

            hooks = {"break": breaks, "mend": mends, "on_paused": on_paused, "on_ready": None}
            passed = await proved(c, hooks)
            return passed, dict(app.threads), dict(c.nodes["P"]["app"].threads)

    passed, on_s, on_p = run(go())
    lines = capsys.readouterr().out.splitlines()
    assert [line for line in lines if "FAIL" in line] == []
    assert passed is True
    assert calls == ["break", "paused", "mend"]
    # each thread stays on its node, and S gets no new one
    assert list(on_s) == [HELD] and list(on_p) == ["P-t1"]
    held = [t for t in on_s[HELD] if " S held: " in t]
    assert len(held) == 1  # delivered once, after the mend
    for check in (
        "paused: retrying line",
        "list: name says Paused since",
        "held: no answer",
        "delivered: one answer",
        "t17 fork of the S thread is refused",
        "kept: every proof thread is listed",
        "kept: the input is in the thread once",
    ):
        assert any(line.startswith(f"PROOF PASS {check}") for line in lines), check


def test_a_secondary_that_never_returns_fails_the_proof_and_keeps_its_thread(
    tmp_path, monkeypatch, capsys
):
    async def go():
        async with routed_cluster(tmp_path, monkeypatch) as c:
            route_on(c)
            app = c.nodes["S"]["app"]

            async def breaks():
                await app.stop()
                return True

            async def mends():
                return True  # the node stays down

            passed = await proved(c, {"break": breaks, "mend": mends}, wait_s=3.0)
            return passed, dict(app.threads)

    passed, on_s = run(go())
    out = capsys.readouterr().out
    assert passed is False
    assert "PROOF FAIL delivered: the held turn/start is answered" in out
    assert list(on_s) == [HELD]  # paused, never deleted


def test_a_refused_attach_names_the_status_and_never_prints_the_bearer(tmp_path, monkeypatch):
    async def go():
        async with routed_cluster(tmp_path, monkeypatch) as c:
            route_on(c)
            try:
                await proof.attach(
                    ("127.0.0.1", c.nodes["P"]["port"]), "localhost", c.cas["P"], "wrong-token"
                )
            except ConnectionError as error:
                return str(error)
            return ""

    message = run(go())
    assert message.startswith("the primary refused the attach: HTTP/1.1 401")
    assert "wrong-token" not in message


def test_the_command_line_needs_the_bearer_in_its_variable(monkeypatch, capsys):
    monkeypatch.delenv("PROOF_TOKEN", raising=False)
    code = proof.main(
        [
            "--address",
            "127.0.0.1:1",
            "--server-name",
            "x",
            "--ca",
            "/nonexistent",
            "--token-env",
            "PROOF_TOKEN",
            "--thread",
            "t",
        ]
    )
    assert code == 2
    assert "PROOF FAIL setup: PROOF_TOKEN is empty" in capsys.readouterr().out


def test_a_hook_is_a_shell_command_and_reports_its_exit():
    assert asyncio.run(proof.shell_hook("exit 0")()) is True
    assert asyncio.run(proof.shell_hook("exit 3")()) is False
    assert proof.shell_hook(None) is None


def test_run_sh_stages_every_module_the_gate_imports(tmp_path):
    """A staged proof gate starts, and every sibling the gate can import is beside it."""
    repo = Path(__file__).resolve().parents[1]
    server = repo / "dreamference" / "vllm_server"
    script = repo / "scripts" / "router_proof" / "run.sh"
    lines = script.read_text().splitlines()
    line = next(x for x in lines if x.startswith("GATE_FILES="))
    staged = {f"model_gate_{name}" for name in line.split("=", 1)[1].strip('"').split()}
    support = next(x for x in lines if x.startswith("GATE_SUPPORT_FILES="))

    modules = {path.stem for path in server.glob("model_gate_*.py")}
    needed: set[str] = set()
    todo = ["model_gate_service"]
    while todo:
        name = todo.pop()
        if name in needed:
            continue
        needed.add(name)
        for node in ast.walk(ast.parse((server / f"{name}.py").read_text(encoding="utf-8"))):
            if isinstance(node, ast.Import):
                named = [alias.name for alias in node.names]
            elif isinstance(node, ast.ImportFrom):
                named = [node.module or "", *(alias.name for alias in node.names)]
            elif isinstance(node, ast.Constant) and isinstance(node.value, str):
                named = [node.value]  # `import_module("...")` and a lazy loader's module name
            else:
                continue
            todo += [leaf for x in named if (leaf := x.rsplit(".", 1)[-1]) in modules]
    assert sorted(needed - staged) == [], "GATE_FILES misses modules the gate imports"

    for name in staged:
        shutil.copy(server / f"{name}.py", tmp_path)
    for path in support.split("=", 1)[1].strip('"').split():
        shutil.copy(repo / "dreamference" / path, tmp_path)
    start = subprocess.run(
        [
            sys.executable,
            "-I",
            "-c",
            "import sys; sys.path.insert(0, '.'); import model_gate_service",
        ],
        cwd=tmp_path,
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=60,
    )
    assert start.returncode == 0, start.stderr[-800:]


def test_run_sh_leaves_the_nodes_alone_when_its_preflight_fails(tmp_path):
    """A refused start (its port busy: another run's gate) must not stop that gate or delete its folder."""
    import os
    import shutil
    import subprocess

    bash = shutil.which("bash")  # the path: Windows would start System32's WSL `bash`
    if bash is None:
        return
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    log = tmp_path / "ssh.log"
    ssh = bin_dir / "ssh"
    ssh.write_text(
        f'#!/bin/bash\necho "$*" >> "{log.as_posix()}"\ncase "$*" in *"sys.version_info"*) exit 1 ;; esac\nexit 0\n',
        encoding="utf-8",
        newline="\n",
    )
    ssh.chmod(0o755)
    script = Path(__file__).resolve().parents[1] / "scripts" / "router_proof" / "run.sh"
    command = [bash]
    if os.name == "nt":
        # Git's `bash.exe` puts `/usr/bin`, with its own `ssh`, in front of what it inherits, so
        # the stand-in's folder is put first from inside.
        command += ["-c", 'PATH="$(cygpath -u "$0"):$PATH" exec bash "$@"', str(bin_dir)]
    done = subprocess.run(
        [
            *command,
            script.as_posix(),
            "--primary",
            "p.example",
            "--secondary",
            "s.example",
            "--thread",
            "t",
        ],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
        env=(
            {**os.environ, "HOME": str(tmp_path)}  # Windows programs need the system's variables
            if os.name == "nt"
            else {"PATH": f"{bin_dir}:/usr/bin:/bin", "HOME": str(tmp_path)}
        ),
    )
    assert done.returncode == 2, done.stdout + done.stderr
    calls = log.read_text()
    assert "rm -rf" not in calls
    assert "kill" not in calls


def test_a_dropped_link_after_the_break_still_mends_the_secondary(capsys):
    calls = []

    class Dropped(proof.Proof):
        async def paused(self):
            raise ConnectionResetError("the link dropped")

    async def breaks():
        calls.append("break")
        return True

    async def mends():
        calls.append("mend")
        return True

    async def go():
        return await proof.outage_run(Dropped(None, "m-s", 1.0), breaks, mends, None)

    with contextlib.suppress(ConnectionResetError):
        asyncio.run(go())
    assert calls == ["break", "mend"]
