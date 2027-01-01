"""The supervisor starts both messenger bridges and each answers `/healthz` with 200 (tracker #4771).

    python tests/windows/supervised-bridges-proof.py <folder> <ragon> <new folder>

<folder> holds the built ragon-supervisor, ragon-standin-engine and ragon-signal, <ragon> is the
launcher, and the new folder keeps the logs. The descriptors are the shipped ones. A second run is
the red control: the Telegram descriptor names an argument that the bridge does not take, and then
Signal alone may answer, with Telegram's refusal in its log. Everything stays in the new folder and
on loopback ports of the system's choice.
"""

import contextlib
import json
import os
import shutil
import socket
import subprocess
import sys
import time
from pathlib import Path
from urllib.request import ProxyHandler, build_opener

DESCRIPTORS = Path(__file__).resolve().parents[2] / "ragon-rs/supervisor/sidecars"
SIGNAL, TELEGRAM = "bridge-signal", "bridge-telegram"
TAKEN, REFUSED = "--state-dir", "--state-dir-broken"
OPENER = build_opener(ProxyHandler({}))


def free_ports(count: int) -> list[int]:
    with contextlib.ExitStack() as stack:
        listeners = [stack.enter_context(socket.socket()) for _ in range(count)]
        for listener in listeners:
            listener.bind(("127.0.0.1", 0))
        return [listener.getsockname()[1] for listener in listeners]


def answers(port: int) -> bool:
    try:
        with OPENER.open(f"http://127.0.0.1:{port}/healthz", timeout=2) as response:
            return response.status == 200
    except OSError:
        return False


def refused(root: Path) -> bool:
    """The Telegram bridge's own words, not only its silence."""
    said = f'unknown argument "{REFUSED}"'
    logs = [path for path in root.rglob("*.log") if TELEGRAM in path.name]
    return any(said in path.read_text(encoding="utf-8", errors="replace") for path in logs)


def lay_out(tools: Path, ragon: Path, root: Path, broken: bool) -> None:
    """The programs and the shipped descriptors in the new folder."""
    programs, descriptors = root / "bin", root / "descriptors"
    for folder in (programs, root / "node", descriptors, root / "home/codex"):
        folder.mkdir(parents=True)
    # The descriptors name the programs as Windows does, and the supervisor looks for them beside itself.
    suffix = ".exe" if os.name == "nt" else ""
    for name in ("ragon-supervisor", "ragon-standin-engine", "ragon-signal"):
        shutil.copy2(tools / f"{name}{suffix}", programs / f"{name}.exe")
    shutil.copy2(ragon, programs / "ragon.exe")
    for name in ("policy", SIGNAL, TELEGRAM):
        shutil.copy2(DESCRIPTORS / f"{name}.json", descriptors)
    if broken:
        path = descriptors / f"{TELEGRAM}.json"
        descriptor = json.loads(path.read_text(encoding="utf-8"))
        descriptor["args"][descriptor["args"].index(TAKEN)] = REFUSED
        path.write_text(json.dumps(descriptor), encoding="utf-8")


def running(state: Path, ports: dict[str, int]) -> set[str]:
    """The supervisor's own word too: an answer on the port alone may be another program's."""
    try:
        status = (state / "sidecars.txt").read_text(encoding="utf-8")
    except OSError:
        return set()
    return {
        name
        for name, port in ports.items()
        if f"({name}): running, port {port}" in status and answers(port)
    }


def watch(node: subprocess.Popen, root: Path, ports: dict[str, int], broken: bool) -> set[str]:
    answered: set[str] = set()
    until = time.monotonic() + 90
    while time.monotonic() < until:
        if node.poll() is not None:
            raise SystemExit(f"FAIL the supervisor ended with {node.returncode}")
        answered |= running(root / "node", ports)
        if answered == {SIGNAL, TELEGRAM} or (broken and SIGNAL in answered and refused(root)):
            break
        time.sleep(0.25)
    return answered


def stop(node: subprocess.Popen, state: Path) -> None:
    (state / "stop").touch()
    try:
        node.wait(timeout=45)
    except subprocess.TimeoutExpired:
        node.kill()
        node.wait(timeout=5)
        raise


def probe(tools: Path, ragon: Path, root: Path, broken: bool) -> None:
    lay_out(tools, ragon, root, broken)
    programs, state, home = root / "bin", root / "node", root / "home"
    engine, *free = free_ports(3)
    ports = dict(zip((SIGNAL, TELEGRAM), free, strict=True))
    settings = {name: {"enabled": True, "ports": {"http": port}} for name, port in ports.items()}
    (root / "sidecars.json").write_text(json.dumps(settings), encoding="utf-8")
    env = dict(
        os.environ,
        HOME=str(home),
        USERPROFILE=str(home),
        CODEX_HOME=str(home / "codex"),
        DREAMFERENCE_CONFIG_PATH=str(home / "config.toml"),
    )
    command = [programs / "ragon-supervisor.exe", "server", "run", "--state-dir", state]
    command += ["--port", str(engine), "--sidecars-dir", root / "descriptors"]
    command += ["--", programs / "ragon-standin-engine.exe", "--port", str(engine)]
    with (root / "supervisor.log").open("wb") as log:
        node = subprocess.Popen(command, env=env, stdout=log, stderr=subprocess.STDOUT)
        try:
            answered = watch(node, root, ports, broken)
        finally:
            stop(node, state)
    said = f"answered: {', '.join(sorted(answered)) or 'none'}"
    if broken:
        if answered != {SIGNAL} or not refused(root):
            raise SystemExit(
                f"FAIL with {REFUSED} Telegram alone must fail, by its refusal; {said}"
            )
        print(f"PASS with {REFUSED} the Telegram bridge alone is refused")
    else:
        if answered != {SIGNAL, TELEGRAM}:
            raise SystemExit(f"FAIL both supervised bridges must answer /healthz with 200; {said}")
        print("PASS both supervised bridges answer /healthz with 200")


def main() -> None:
    tools, ragon, work = (Path(word).resolve() for word in sys.argv[1:])
    work.mkdir()
    try:
        probe(tools, ragon, work / "live", broken=False)
        probe(tools, ragon, work / "red-control", broken=True)
    except BaseException:
        for path in sorted([*work.rglob("*.log"), *work.rglob("sidecars.txt")]):
            print(f"== {path.relative_to(work)}")
            print(path.read_text(encoding="utf-8", errors="replace")[-4000:])
        raise


if __name__ == "__main__":
    main()
