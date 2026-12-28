"""runs/92.sh, the proof on three Macs, rehearsed on three folders with stand-ins for everything of a Mac."""

import gzip
import hashlib
import io
import json
import os
import re
import runpy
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
found = {name: f"192.0.2.{number}" for number, name in enumerate([*order, "fourth"], 1)}  # by a browse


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


def resolved():
    # As ragon-rs/src/node.rs: a configured host is used before a node is looked for by its name.
    config = home / ".config/dreamference/config.toml"
    for line in config.read_text().splitlines() if config.exists() else []:
        if line.startswith("vllm_host"):
            return line.split('"')[1], None
    name = os.environ["RAGON_NODE"]
    if name not in found:
        sys.exit(f"Error: RAGON_NODE={name}: no such node on this network.")
    node = {"node": f"id-{name}", "name": name, "address": found[name], "model_port": 8000}
    return f"http://{found[name]}:8000", node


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
    shutil.rmtree(home / ".local/share/dreamference/ragon")
    for name in ("ragon", "ragon-admin"):
        (home / ".local/bin" / name).unlink()
elif words[0] == "advise":
    assert me == "first" and whole
    call("manual", "answered")
    if fault != "empty answer":
        print("Because of the shared state.")
elif words == ["app-server"]:
    host, node = resolved()
    told = {"set": {"RAGON_SESSION_NODE": json.dumps(node)}} if node else None
    settings = {"model_providers": {"ragon": {"base_url": f"{host}/v1"}}, "shell_environment_policy": told}
    for message in map(json.loads, sys.stdin):
        method, answer = message["method"], {"thread": {"id": "t"}, "modelProvider": "ragon", "config": settings}
        if method == "initialized":
            continue
        print(json.dumps({"id": message["id"], "result": answer}), flush=True)
        if method == "turn/start":
            pathlib.Path("double.py").write_text("def double(n):\n    return n * 2\n")
            call("verdict", "answered" if whole else "unreachable")
            words = "The advisor did not answer, so this session goes on without advice."
            lost = {"kind": "warning", "text": words}
            entries = [] if whole or fault in ("loss not said", "only the agent says it") else [lost]
            if fault == "only the agent says it":
                item = {"type": "agentMessage", "text": f"I read this:\nhook stop: {words}\n"}
                print(json.dumps({"method": "item/completed", "params": {"threadId": "t", "item": item}}))
                print(f"hook stop: {words}", file=sys.stderr)
            event = "userPromptSubmit" if fault == "another event says it" else "stop"
            run = {"eventName": event, "entries": entries}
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
        front = ["sh", "-c", "sleep 60 & wait; sleep 240", "front"]  # its child stands for the stage
        if stage < 2:
            front += ["--stage-argv", json.dumps(["stage", "--peer", f"{found[order[stage + 1]]}:7611"])]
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
# The real installer's own lines that say which programs it takes, here as on a Mac.
NAMES = "".join(
    line
    for line in (REPO / "install.sh").read_text().splitlines(keepends=True)
    if re.search(r'(^|&& )(REQUIRED|OPTIONAL)="', line)
)
INSTALL = """#!/bin/bash
set -eu
uname() { echo Darwin; }
@NAMES@
[ "$1 $2 $3" = "--role node --from" ]
echo "$HOME" >> "$REHEARSAL/installs"
lib="$HOME/mac/lib" client="$HOME/.local/share/dreamference/ragon"
mkdir -p "$lib/engine-9" "$lib/bin" "$client/bin" "$HOME/mac/state" "$HOME/.local/bin"
ln -s engine-9 "$lib/engine"
tar -xzf "$4"/ragon-engine-macos-arm64-*.tar.gz -C "$lib/engine"
echo "the installer's own notes" > "$lib/engine/.install-record"
for name in $REQUIRED $OPTIONAL; do
    [ ! -f "$4/$name-aarch64-apple-darwin.gz" ] || gzip -dc "$4/$name-aarch64-apple-darwin.gz" > "$client/bin/$name"
done
cp "$client/bin/ragon" "$client/bin/ragon-telemetry-export" "$lib/bin/"
cp "$4/VERSION" "$client/VERSION"
chmod 755 "$client/bin/ragon" "$lib/engine/bin/ragon-admin"
ln -s "$client/bin/ragon" "$HOME/.local/bin/ragon"
ln -s "$lib/engine/bin/ragon-admin" "$HOME/.local/bin/ragon-admin"
""".replace("@NAMES@", NAMES)
# Its own `ssh` leads to another folder, and `curl` asks the "Mac" of the folder it runs in.
TOOLS = {
    "ssh": """[ "$1 $2" = "-o BatchMode=yes" ] || exit 64
HOME="$REHEARSAL/${3#*@}" exec bash -c "${*:4}"
""",
    "curl": '[ -d "$HOME/mac/lib/engine" ] && [ ! -L "$HOME/mac/state/advisor-half" ]\n',
    "sudo": '[ -z "${REHEARSAL_NO_SUDO:-}" ]\n',
    "route": """[ "$1 $2 $3" = "-n get -inet" ] || exit 64
case "$4" in 192.0.2.2) port=bridge0 ;; *) port=en0 ;; esac
printf '   route to: %s\\n  interface: %s\\n' "$4" "$port"
""",
    "networksetup": """printf 'Hardware Port: %s\\nDevice: %s\\nEthernet Address: none\\n\\n' \\
    Wi-Fi en0 'Thunderbolt Bridge' bridge0
""",
}


PACKED = "sidecars/python/lib/python3.12/site-packages/dreamference/__init__.py"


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
            "/sbin/route": "route",
            "/usr/sbin/networksetup": "networksetup",
            "WAIT_MIN=30": "WAIT_MIN=0",
        }.items():
            text = text.replace(place, inside)
        self.script = self.repo / "runs/92.sh"
        self.script.write_text(text)
        self.kit.mkdir()
        with tarfile.open(self.kit / "ragon-engine-macos-arm64-9.9.9.tar.gz", "w:gz") as tar:
            for name, content in {
                "bin/ragon-mac-stage": b"the stage program",
                "bin/ragon-admin": RAGON.encode(),
                PACKED: b"VERSION = 1\n",
            }.items():
                info = tarfile.TarInfo(name)
                info.size = len(content)
                tar.addfile(info, io.BytesIO(content))
            link = tarfile.TarInfo("sidecars/python/bin/python3")
            link.type, link.linkname = tarfile.SYMTYPE, "python3.12"
            tar.addfile(link)
        (self.kit / "manifest.json").write_text(json.dumps({"head": HEAD, "platform": "mac"}))
        (self.kit / "install.sh").write_text(INSTALL)
        (self.kit / "ragon-aarch64-apple-darwin.gz").write_bytes(gzip.compress(RAGON.encode()))
        for name in ("ragon-telemetry-export", "ragon-docs"):  # it installs the first of them only
            (self.kit / f"{name}-aarch64-apple-darwin.gz").write_bytes(gzip.compress(name.encode()))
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

    def install(self, home):
        """What a run of the kit's installer before this one left there."""
        subprocess.run(
            ["bash", str(self.kit / "install.sh"), "--role", "node", "--from", str(self.kit)],
            env={**os.environ, "HOME": str(home), "REHEARSAL": str(self.macs)},
            check=True,
        )
        (self.macs / "installs").unlink()

    def sign(self):
        """Signs the kit, and has the checkout's install.sh name that key as the release's."""
        key = self.macs.parent / "release-key"
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key)], check=True)
        subprocess.run(
            ["ssh-keygen", "-q", "-Y", "sign", "-f", str(key), "-n", "ragon-release", self.sums],
            check=True,
            capture_output=True,
        )
        kind, public = key.with_suffix(".pub").read_text().split()[:2]
        text = (
            f"#!/bin/bash\nRELEASE_KEYS='{kind} {public} a-release-key'\nSIGNED_SINCE=\"0.9.0\"\n"
        )
        (self.repo / "install.sh").write_text(text)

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
    assert said.startswith("node: fourth (id-fourth)\n")
    assert (rehearsal.evidence / "link.log").read_text() == (
        "link from Mac 1 to Mac 2: bridge0 (Thunderbolt Bridge)\n"
        "link from Mac 2 to Mac 3: en0 (Wi-Fi)\n"
    )


@pytest.mark.parametrize("kept", [False, True])
def test_a_kit_that_a_release_key_signed_is_named_as_signed(rehearsal, kept):
    rehearsal.sign()
    for home in rehearsal.homes if kept else []:
        rehearsal.install(home)
    done = rehearsal.run()
    assert done.returncode == 0, done.stdout + done.stderr
    assert (rehearsal.evidence / "kit.log").read_text().startswith("kit: signed, ")
    assert rehearsal.installs() == ([] if kept else ["first", "second", "third"])


@pytest.mark.parametrize("why", ["no signature", "changed sums", "another key"])
def test_a_signature_that_does_not_hold_is_refused_also_when_every_mac_keeps_its_node(
    rehearsal, why
):
    rehearsal.sign()
    if why == "no signature":
        (rehearsal.kit / "SHA256SUMS.sig").write_text("install.sh would check it")
    elif why == "changed sums":
        with rehearsal.sums.open("a") as sums:
            sums.write(f"{'1' * 64}  another-file-for-another-system.gz\n")
    else:
        shutil.copy2(REPO / "install.sh", rehearsal.repo)
    for home in rehearsal.homes:
        rehearsal.install(home)
    before = rehearsal.files()
    done = rehearsal.run()
    assert done.returncode == 1 and "nothing was changed" in done.stderr
    assert rehearsal.files() == before and not (rehearsal.evidence / "kit.log").exists()


@pytest.mark.parametrize("why", ["changed", "not listed", "no sums"])
def test_a_damaged_kit_is_refused_before_any_change(rehearsal, why):
    if why == "changed":
        with (rehearsal.kit / "install.sh").open("a") as program:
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
    rehearsal.install(home)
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


CLIENT = ".local/share/dreamference/ragon"


@pytest.mark.parametrize(
    "older",
    [
        "mac/lib/engine/bin/ragon-admin",
        f"mac/lib/engine/{PACKED}",
        "mac/lib/engine/a-file-that-the-kit-has-not",
        "mac/lib/bin/ragon",
        f"{CLIENT}/bin/ragon",
        f"{CLIENT}/bin/ragon-telemetry-export",
        f"{CLIENT}/VERSION",
    ],
)
def test_an_older_head_with_the_same_stage_program_is_not_taken_for_this_build(rehearsal, older):
    """It works as well as this one, so nothing but its files can tell."""
    home = rehearsal.homes[1]
    rehearsal.install(home)
    with (home / older).open("a") as file:
        file.write("# of an older head\n")
    before = rehearsal.files()
    done = rehearsal.run()
    assert done.returncode == 1, done.stdout
    assert "another Ragon node than this kit's is installed on Mac 2" in done.stderr
    assert rehearsal.files() == before and rehearsal.installs() == []


@pytest.mark.parametrize(
    ("node", "configured"),
    [("fourth", True), ("forth", True), ("forth", False), ("second", False)],
)
def test_a_session_that_would_not_use_the_fourth_node_fails_the_run(rehearsal, node, configured):
    """A configured host is used before the name is looked at, so a wrong name alone would not show."""
    config = rehearsal.homes[0] / ".config/dreamference/config.toml"
    config.parent.mkdir(parents=True)
    config.write_text('vllm_host = "http://192.0.2.9:8000"\n' if configured else "")
    before = rehearsal.files()
    done = rehearsal.run(RUN_SESSION_NODE=node)
    assert done.returncode == 1, done.stdout
    assert not (rehearsal.evidence / "setup-2.log").exists(), "it is known before the first setup"
    assert rehearsal.files() == before


@pytest.mark.parametrize(
    ("address", "url", "fits"),
    [
        ("192.0.2.4", "http://192.0.2.4:8000/v1", True),
        ("192.0.2.4", "https://fourth.local:8000/v1", True),
        ("fourth.lan", "https://fourth.lan:8000/v1", True),
        ("2001:db8::4", "http://[2001:db8::4]:8000/v1", True),
        ("2001:db8::4", "https://fourth.local:8000/v1", True),
        ("192.0.2.4", "http://192.0.2.4:8001/v1", False),
        ("192.0.2.4", "https://fourth.local:8001/v1", False),
        ("2001:db8::4", "http://[2001:db8::4]:8001/v1", False),
        ("192.0.2.4", "http://192.0.2.9:8000/v1", False),
        ("192.0.2.4", "https://fifth.local:8000/v1", False),
        ("2001:db8::4", "http://[2001:db8::5]:8000/v1", False),
        ("fourth.lan", "https://fourth.local:8000/v1", False),
        ("192.0.2.4", "https://192.0.2.4:8000/v1", False),  # its certificate names no address
    ],
)
def test_the_session_goes_to_its_node_by_an_endpoint_that_the_client_builds(address, url, fits):
    """The plain one, or the HTTPS gate as `https_gate_for` in ragon-rs/src/auth/mod.rs names it."""
    script = Path(__file__).resolve().parents[1] / "runs/92.py"
    session_node = runpy.run_path(str(script))["session_node"]
    node = {"node": "4" * 32, "name": "fourth", "address": address, "model_port": 8000}
    config = {
        "model_providers": {"ragon": {"base_url": url}},
        "shell_environment_policy": {"set": {"RAGON_SESSION_NODE": json.dumps(node)}},
    }
    if fits:
        assert session_node(config, "ragon") == node
    else:
        with pytest.raises(SystemExit, match="and not to its node fourth"):
            session_node(config, "ragon")


SAID_BY_ANOTHER = ["only the agent says it", "another event says it"]


@pytest.mark.parametrize(
    "fault", ["empty answer", "loss not seen", "loss not said", *SAID_BY_ANOTHER]
)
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
        (home / "mac/lib/bin").mkdir()
        (home / CLIENT / "bin").mkdir(parents=True)
        (home / "mac/lib/engine/bin/ragon-mac-stage").write_text("another build")
    elif why == "an advisor":
        (home / "mac/state").mkdir(parents=True)
        (home / "mac/state/advisor-half").symlink_to("somewhere")
    else:
        env = {"REHEARSAL_NO_SUDO": "1"} if why == "sudo asks" else {"RUN_SESSION_NODE": ""}
    before = rehearsal.files()
    assert rehearsal.run(**env).returncode == 1
    assert rehearsal.files() == before and rehearsal.installs() == []
