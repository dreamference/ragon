"""runs/92.sh, the proof on three Macs, rehearsed on three folders with stand-ins for everything of a Mac."""

import hashlib
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parents[1]
HEAD = "a" * 40
pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="a Bash script for a Mac")

# One program for `ragon` and `ragon-admin`, installed on each "Mac" by the kit's install.sh below.
RAGON = r"""#!/usr/bin/env python3
import json, os, pathlib, shutil, signal, subprocess, sys
home, words = pathlib.Path.home(), sys.argv[1:]
macs = home.parent
me = home.name
advisor, nodes = home / ".local/share/dreamference/advisor", home / ".config/dreamference/nodes"
hold, fault = home / "mac/state/advisor-half", os.environ.get("REHEARSAL_FAULT", "")
order = ["first", "second", "third"]


def alive(mac):
    try:
        os.kill(int((macs / mac / ".local/share/dreamference/advisor/engine.pid").read_text().split()[0]), 0)
    except (OSError, ValueError):
        return False
    return True


def call(kind, outcome):
    log = pathlib.Path(os.environ["RAGON_ADVISOR_HOME"]) / "calls.jsonl"
    log.parent.mkdir(exist_ok=True)
    with log.open("a") as out:
        out.write(json.dumps({"kind": kind, "outcome": outcome}, separators=(",", ":")) + "\n")


whole = all(alive(mac) for mac in order)
if words[:2] == ["node", "id"]:
    print(f"id-{me}\n{me}.local")
elif words[:2] == ["node", "pair"]:
    peer = words[2].partition("@")[2]
    nodes.mkdir(parents=True, exist_ok=True)
    (nodes / f"id-{peer}.json").write_text("{}")
elif words[:2] == ["node", "unpair"]:
    peer = macs / words[2].removeprefix("id-")
    assert (peer / ".local/bin/ragon").exists(), "the other side has no Ragon any more"
    (nodes / f"{words[2]}.json").unlink()
elif words[0] == "uninstall":
    assert words[1:] == ["--node", "--purge", "--yes"] and not hold.is_symlink()
    shutil.rmtree(home / "mac/lib")
    for name in ("ragon", "ragon-admin"):
        (home / ".local/bin" / name).unlink()
elif words[0] == "advise":
    assert me == "first" and whole
    call("manual", "answered")
    if fault != "empty answer":
        print("Because of the shared state.")
elif words == ["app-server"]:
    assert os.environ["RAGON_NODE"] == "fourth"
    for message in map(json.loads, sys.stdin):
        method, answer = message["method"], {"thread": {"id": "t"}}
        if method == "initialized":
            continue
        print(json.dumps({"id": message["id"], "result": answer}), flush=True)
        if method == "turn/start":
            pathlib.Path("double.py").write_text("def double(n):\n    return n * 2\n")
            call("verdict", "answered" if whole else "unreachable")
            lost = {"kind": "warning", "text": "The advisor did not answer, so this session goes on without advice."}
            entries = [] if whole or fault == "loss not said" else [lost]
            run = {"eventName": "stop", "entries": entries}
            print(json.dumps({"method": "hook/completed", "params": {"threadId": "t", "run": run}}))
            ended = {"threadId": "t", "turn": {"id": "u", "status": "completed"}}
            print(json.dumps({"method": "turn/completed", "params": ended}), flush=True)
elif words[:2] == ["advisor", "setup"]:
    assert "advisor_mac_chain = true" in (home / ".config/dreamference/config.toml").read_text()
    assert words[2:] == ["--machines", *(f"{mac}.local" for mac in order)]
    stage = order.index(me)
    assert all(alive(mac) for mac in order[stage + 1:]), "the stage after this one is not there"
    advisor.mkdir(parents=True, exist_ok=True)
    (advisor / "model").mkdir(exist_ok=True)
    if not alive(me):
        quiet = {"stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL}
        front = ["sh", "-c", "sleep 60 & wait; sleep 240"]  # its child stands for the stage
        process = subprocess.Popen(front, start_new_session=True, **quiet)
        (advisor / "engine.pid").write_text(f"{process.pid} then")
    if not hold.is_symlink():
        hold.symlink_to(advisor)
    print("✅ Advisor is set up (stage 0 of 3)." if stage == 0 else f"This machine is set up (stage {stage}).")
elif words[:2] == ["advisor", "status"]:
    for stage, mac in enumerate(order):
        seen = alive(mac) or fault == "loss not seen"
        print(f"stage {stage} {mac}.local{' (this machine)' if mac == me else ''}: {'' if seen else 'not '}answering")
    sys.exit(0 if whole or fault == "loss not seen" else 1)
elif words[:2] == ["advisor", "remove"]:
    if alive(me):
        os.kill(int((advisor / "engine.pid").read_text().split()[0]), signal.SIGKILL)
    (advisor / "engine.pid").unlink(missing_ok=True)
    if "--purge" in words:
        shutil.rmtree(advisor / "model", ignore_errors=True)
    if fault != "server stays off":
        hold.unlink(missing_ok=True)
else:
    sys.exit(f"the stand-in does not know {words}")
"""
INSTALL = """#!/bin/bash
set -eu
[ "$1 $2 $3" = "--role node --from" ]
echo "$HOME" >> "$REHEARSAL/installs"
mkdir -p "$HOME/mac/lib/engine/bin" "$HOME/mac/state" "$HOME/.local/bin"
tar -xzf "$4"/ragon-engine-macos-arm64-*.tar.gz -C "$HOME/mac/lib/engine"
for name in ragon ragon-admin; do cp "$4/ragon" "$HOME/.local/bin/$name"; chmod 755 "$HOME/.local/bin/$name"; done
"""
# Its own `ssh` leads to another folder, and `curl` asks the "Mac" of the folder it runs in.
TOOLS = {
    "ssh": """[ "$1 $2" = "-o BatchMode=yes" ] || exit 64
HOME="$REHEARSAL/${3#*@}" exec bash -c "${*:4}"
""",
    "curl": '[ -d "$HOME/mac/lib/engine" ] && [ ! -L "$HOME/mac/state/advisor-half" ]\n',
    "sudo": '[ -z "${REHEARSAL_NO_SUDO:-}" ]\n',
}


class Rehearsal:
    """Three home folders, a kit and the script with a Mac's fixed places inside each home."""

    def __init__(self, tmp_path):
        self.macs, self.evidence = tmp_path / "macs", tmp_path / "evidence"
        self.homes = [self.macs / name for name in ("first", "second", "third")]
        for home in self.homes:
            home.mkdir(parents=True)
        self.repo, self.kit, self.tools = (tmp_path / name for name in ("repo", "kit", "tools"))
        (self.repo / "runs").mkdir(parents=True)
        for name in ("common.bash", "92.py"):
            shutil.copy2(REPO / "runs" / name, self.repo / "runs")
        text = (REPO / "runs/92.sh").read_text()
        for place, inside in {
            "/usr/local/lib/ragon": "$HOME/mac/lib",
            "/Library/Application Support/Ragon": "$HOME/mac/state",
            "/usr/bin/sudo": "sudo",
            "/usr/bin/footprint": "false",
            "WAIT_MIN=30": "WAIT_MIN=0",
        }.items():
            assert place in text
            text = text.replace(place, inside)
        self.script = self.repo / "runs/92.sh"
        self.script.write_text(text)
        self.kit.mkdir()
        self.program = b"the stage program"
        with tarfile.open(self.kit / "ragon-engine-macos-arm64-9.9.9.tar.gz", "w:gz") as tar:
            for name in ("bin/ragon-mac-stage", "bin/ragon-admin"):
                info = tarfile.TarInfo(name)
                info.size = len(self.program)
                tar.addfile(info, io.BytesIO(self.program))
        (self.kit / "manifest.json").write_text(json.dumps({"head": HEAD, "platform": "mac"}))
        (self.kit / "install.sh").write_text(INSTALL)
        (self.kit / "ragon").write_text(RAGON)
        (self.kit / "VERSION").write_text("this-aaaaaaaaaaaa\n")
        self.sums = self.kit / "SHA256SUMS"
        self.sums.write_text(
            "".join(
                f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n"
                for path in sorted(self.kit.iterdir())
                if path.name not in ("manifest.json", "SHA256SUMS")
            )
            + f"{'0' * 64}  a-file-for-another-system.gz\n"
        )
        self.tools.mkdir()
        for name, body in TOOLS.items():
            (self.tools / name).write_text(f"#!/bin/bash\n{body}")
            (self.tools / name).chmod(0o755)

    def files(self):
        """Every file and link of the three homes, with its content."""
        return {
            str(path.relative_to(self.macs)): str(path.readlink())
            if path.is_symlink()
            else hashlib.sha256(path.read_bytes()).hexdigest()
            for path in sorted(self.macs.rglob("*"))
            if path.is_symlink() or path.is_file()
            if path.name != "installs"
        }

    def installs(self):
        log = self.macs / "installs"
        return sorted(Path(line).name for line in log.read_text().split()) if log.exists() else []

    def run(self, **env):
        done = subprocess.run(
            ["bash", str(self.script)],
            capture_output=True,
            text=True,
            timeout=120,
            check=False,
            env={
                "PATH": f"{self.tools}:{os.environ['PATH']}",
                "HOME": str(self.homes[0]),
                "TMPDIR": str(self.macs.parent),
                "REHEARSAL": str(self.macs),
                "RUN_ISSUE": "92",
                "RUN_PLATFORM": "mac",
                "RUN_HEAD": HEAD,
                "RUN_REPO": str(self.repo),
                "RUN_KIT": str(self.kit),
                "RUN_EVIDENCE": str(self.evidence),
                "RUN_ADVISOR_MACS": "u@first u@second u@third",
                "RUN_SESSION_NODE": "fourth",
                **env,
            },
        )
        last = done.stdout.strip().splitlines()[-1]
        result = "PASS" if done.returncode == 0 else "FAIL"
        assert last == (
            f"RUN-RESULT issue=92 result={result} platform=mac head={HEAD} needs=model,gpu,clean-install"
        ), done.stdout + done.stderr
        return done


@pytest.fixture
def rehearsal(tmp_path):
    made = Rehearsal(tmp_path)
    yield made
    for record in made.macs.glob("*/.local/share/dreamference/advisor/engine.pid"):
        subprocess.run(["kill", record.read_text().split()[0]], check=False, capture_output=True)


def test_the_run_passes_and_leaves_three_fresh_macs_as_they_were(rehearsal):
    before = rehearsal.files()
    done = rehearsal.run()
    assert done.returncode == 0, done.stdout + done.stderr
    assert rehearsal.files() == before == {}
    assert rehearsal.installs() == ["first", "second", "third"]
    speed = (rehearsal.evidence / "speed.log").read_text()
    assert len(re.findall(r"^question \d+: \d+ s, 5 words$", speed, re.M)) == 10
    assert (rehearsal.evidence / "memory.log").read_text().count("Mac ") == 3
    first = (rehearsal.evidence / "memory-first-stage.log").read_text()
    assert re.search(r"^resident KB: +\d+$", first, re.M)
    listed = hashlib.sha256(rehearsal.sums.read_bytes()).hexdigest()
    receipt = f"kit: unsigned, this-aaaaaaaaaaaa, SHA256SUMS {listed}\n"
    assert (rehearsal.evidence / "kit.log").read_text() == receipt and receipt in done.stdout
    said = (rehearsal.evidence / "without-advice.log").read_text()
    assert "goes on without advice" in said and "turn: completed" in said


def test_a_kit_with_a_signature_is_named_as_signed(rehearsal):
    (rehearsal.kit / "SHA256SUMS.sig").write_text("install.sh checks it")
    done = rehearsal.run()
    assert done.returncode == 0, done.stdout + done.stderr
    assert (rehearsal.evidence / "kit.log").read_text().startswith("kit: signed, ")


@pytest.mark.parametrize("why", ["changed", "not listed", "no sums"])
def test_a_damaged_kit_is_refused_before_any_change(rehearsal, why):
    if why == "changed":
        with (rehearsal.kit / "ragon").open("a") as program:
            program.write("# one more line\n")
    elif why == "not listed":
        (rehearsal.kit / "added").touch()
    else:
        rehearsal.sums.unlink()
    done = rehearsal.run()
    assert done.returncode == 1 and "the kit is damaged; nothing was changed" in done.stderr
    assert rehearsal.files() == {} and rehearsal.installs() == []


def test_a_mac_that_has_this_build_keeps_it_with_its_settings_pairings_and_model(rehearsal):
    home = rehearsal.homes[1]
    subprocess.run(
        ["bash", str(rehearsal.kit / "install.sh"), "--role", "node", "--from", str(rehearsal.kit)],
        env={**os.environ, "HOME": str(home), "REHEARSAL": str(rehearsal.macs)},
        check=True,
    )
    (rehearsal.macs / "installs").unlink()
    for name, text in {
        ".config/dreamference/config.toml": '[features]\nother = true\n\n[ui]\ntheme = "x"\n',
        ".config/dreamference/nodes/id-first.json": "{}",
        ".local/share/dreamference/advisor/model/part.safetensors": "weights",
    }.items():
        (home / name).parent.mkdir(parents=True, exist_ok=True)
        (home / name).write_text(text)
    before = rehearsal.files()
    done = rehearsal.run()
    assert done.returncode == 0, done.stdout + done.stderr
    assert rehearsal.files() == before
    assert rehearsal.installs() == ["first", "third"]


@pytest.mark.parametrize("fault", ["empty answer", "loss not seen", "loss not said"])
def test_a_fault_of_the_product_fails_the_run_and_still_puts_the_macs_back(rehearsal, fault):
    done = rehearsal.run(REHEARSAL_FAULT=fault)
    assert done.returncode == 1
    assert rehearsal.files() == {}, done.stdout + done.stderr


def test_a_model_server_that_stays_off_fails_and_keeps_the_notes_for_a_person(rehearsal):
    done = rehearsal.run(REHEARSAL_FAULT="server stays off")
    assert done.returncode == 1 and "still set up here" in done.stderr
    assert all(list(home.glob(".ragon-run-92.*")) for home in rehearsal.homes)
    assert all((home / "mac/lib/engine").exists() for home in rehearsal.homes)


@pytest.mark.parametrize("why", ["another node", "sudo asks", "an advisor", "no fourth node"])
def test_a_mac_that_is_not_fit_is_refused_before_any_change(rehearsal, why):
    env, home = {}, rehearsal.homes[2]
    if why == "another node":
        (home / "mac/lib/engine/bin").mkdir(parents=True)
        (home / "mac/lib/engine/bin/ragon-mac-stage").write_text("another build")
    elif why == "an advisor":
        (home / "mac/state").mkdir(parents=True)
        (home / "mac/state/advisor-half").symlink_to("somewhere")
    else:
        env = {"REHEARSAL_NO_SUDO": "1"} if why == "sudo asks" else {"RUN_SESSION_NODE": ""}
    before = rehearsal.files()
    assert rehearsal.run(**env).returncode == 1
    assert rehearsal.files() == before and rehearsal.installs() == []
