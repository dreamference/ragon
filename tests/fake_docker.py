"""A stand-in `docker` executable with state: the one process boundary the sidecar tests fake.

`FakeDocker.install(tmp_path, monkeypatch)` puts a `docker` script first on PATH. The script keeps
containers and networks in a JSON file, answers `inspect`, `ps`, `network`, `run`, `create`, `start`, `rm` and
`exec` the way Docker does for them, and logs every argv, so a test runs the real sidecar classes
and reads back the exact commands they issued. `exec` runs its command only when
`FAKE_DOCKER_SERVER_PORT` names the port where a stand-in for the container's server (8000) listens.
"""

import errno
import json
import os
import pathlib
import stat
import subprocess
import sys
import time

# tests/conftest.py guards `subprocess.run` against a real docker command; the guard is bypassed
# by the originals taken here at import, which is safe because PATH then holds only this stand-in.
_REAL = {
    name: getattr(subprocess, name)
    for name in ("run", "call", "check_call", "check_output", "Popen")
}

_SCRIPT = """#!{python}
import hashlib, json, os, sys
root = os.environ["FAKE_DOCKER_DIR"]
state_path = os.path.join(root, "state.json")
state = json.load(open(state_path)) if os.path.exists(state_path) else {{"containers": {{}}, "networks": []}}
argv = sys.argv[1:]
with open(os.path.join(root, "argv.log"), "a") as log:
    log.write(json.dumps(argv) + "\\n")
def save():
    json.dump(state, open(state_path, "w"))
def fail(message):
    sys.stderr.write(message + "\\n")
    sys.exit(1)
if argv[:2] == ["network", "inspect"]:
    sys.exit(0 if argv[2] in state["networks"] else 1)
if argv[:2] == ["network", "create"]:
    state["networks"].append(argv[2]); save(); sys.exit(0)
if argv[0] == "pull":
    state.setdefault("pulled", []).append(argv[-1]); save(); sys.exit(0)
if argv[:2] == ["image", "inspect"]:
    if argv[2] not in state.get("pulled", []):
        fail("Error: No such image: " + argv[2])
    print(json.dumps({{"Entrypoint": None, "Cmd": ["image-server"]}})); sys.exit(0)
if argv[0] == "inspect" and "Config.Env" in argv[-1] and argv[1] in state["containers"]:
    print("\\n".join(state.get("env", {{}}).get(argv[1], [])))
    sys.exit(0)
if argv[0] == "inspect" and argv[-1] == "{{{{.Image}}}}":
    print(state.get("images", {{}}).get(argv[1], "")); sys.exit(0)
if argv[0] == "inspect" and "Config.Cmd" in argv[-1] and argv[1] in state["containers"]:
    print(json.dumps(state.get("cmd", {{}}).get(argv[1])))
    sys.exit(0)
if argv[0] == "inspect" and "Config.Labels" in argv[-1] and argv[1] in state["containers"]:
    print(json.dumps(state.get("labels", {{}}).get(argv[1], {{}})))
    sys.exit(0)
if argv[0] == "inspect":
    box = state["containers"].get(argv[1])
    if box is None:
        fail("Error: No such object: " + argv[1])
    print(box["status"] if "State.Status" in argv[-1] else box["network"])
    sys.exit(0)
if argv[0] == "ps":  # as with `--format {{{{.Names}}}}`; a filter may write the name as `/name`
    import re
    asked = [value[len("name="):] for value in argv if value.startswith("name=")]
    for name, box in state["containers"].items():
        if (box["status"] == "running" or "-a" in argv) and any(
            re.search(one, form) for one in asked for form in (name, "/" + name)
        ):
            print(name)
    sys.exit(0)
if argv[0] in ("run", "create"):
    name = argv[argv.index("--name") + 1]
    network = argv[argv.index("--network") + 1] if "--network" in argv else "bridge"
    if network != "bridge" and network not in state["networks"]:
        fail("docker: network " + network + " not found")
    if name in state["containers"]:
        fail("docker: Conflict. The container name " + name + " is already in use")
    if os.environ.get("FAKE_DOCKER_RUN_FAILS"):
        fail("docker: " + os.environ["FAKE_DOCKER_RUN_FAILS"])
    state["containers"][name] = {{
        "status": "running" if argv[0] == "run" else "created", "network": network
    }}
    # Beside the containers, whose entries tests compare whole.
    pairs = list(zip(argv, argv[1:]))
    labels = [value.split("=", 1) for flag, value in pairs if flag == "--label"]
    state.setdefault("labels", {{}})[name] = dict(pair for pair in labels if len(pair) == 2)
    state.setdefault("env", {{}})[name] = [value for flag, value in pairs if flag == "-e"]
    if "--entrypoint" in argv and "-c" in argv:  # what follows the image
        state.setdefault("cmd", {{}})[name] = argv[argv.index("-c", argv.index("--entrypoint")) :]
    state["made"] = state.get("made", 0) + 1  # an id is never used again
    made = hashlib.sha256(str(state["made"]).encode()).hexdigest()
    state.setdefault("ids", {{}})[made] = name
    save(); print(made); sys.exit(0)
if argv[0] == "start":
    if argv[1] not in state["containers"]:
        fail("Error: No such container: " + argv[1])
    state["containers"][argv[1]]["status"] = "running"; save(); sys.exit(0)
if argv[0] == "stop":
    if argv[1] not in state["containers"]:
        fail("Error: No such container: " + argv[1])
    if os.environ.get("FAKE_DOCKER_STOP_FAILS") == argv[1]:
        fail("Error: cannot stop container: " + argv[1])
    state["containers"][argv[1]]["status"] = "exited"; save(); sys.exit(0)
if argv[:2] == ["rm", "-f"]:
    if os.environ.get("FAKE_DOCKER_RM_FAILS"):
        fail("docker: " + os.environ["FAKE_DOCKER_RM_FAILS"])
    gone = state.get("ids", {{}}).pop(argv[2], argv[2])
    if gone in state["containers"]:  # an id names one container only, also once its name is another's
        state["containers"].pop(gone)
        state["ids"] = {{made: name for made, name in state.get("ids", {{}}).items() if name != gone}}
    save(); sys.exit(0)
if argv[0] == "exec":
    port = os.environ.get("FAKE_DOCKER_SERVER_PORT")
    if port is None:
        sys.exit(0)
    import subprocess
    detached = argv[1] == "-d"
    command = [word.replace(":8000", ":" + port) for word in argv[3 if detached else 2:]]
    if command[0] == "python":
        command[0] = sys.executable
    if detached:
        # As in Docker, the caller does not wait; the exit code is kept for `detached_exit`.
        quiet = subprocess.DEVNULL
        keep = (
            "import os, subprocess, sys; code = subprocess.run(sys.argv[2:]).returncode; "
            "open(sys.argv[1] + '.part', 'w').write(str(code)); "
            "os.replace(sys.argv[1] + '.part', sys.argv[1])"
        )
        done = os.path.join(root, "detached.exit")
        subprocess.Popen(
            [sys.executable, "-c", keep, done, *command], stdin=quiet, stdout=quiet, stderr=quiet
        )
        sys.exit(0)
    sys.exit(subprocess.run(command).returncode)
fail("fake docker: unhandled " + repr(argv))
"""


def _through_python(real, script: pathlib.Path):
    """`real` (a subprocess function), starting the stand-in where the argv says `docker`."""

    def call(argv, *args, **kwargs):
        if isinstance(argv, (list, tuple)) and argv and argv[0] == "docker":
            environment = kwargs.get("env")
            if environment is None:
                environment = os.environ
            search_path = environment.get("PATH", "").split(os.pathsep)
            script_dir = os.path.normcase(os.path.abspath(script.parent))  # noqa: PTH100 (a PATH entry is compared as written)
            if not any(
                os.path.normcase(os.path.abspath(entry)) == script_dir  # noqa: PTH100 (a PATH entry is compared as written)
                for entry in search_path
                if entry
            ):
                # A fixture that removes FakeDocker must never reach an installed Docker.
                raise FileNotFoundError(errno.ENOENT, os.strerror(errno.ENOENT), argv[0])
            argv = [sys.executable, str(script), *argv[1:]]
        return real(argv, *args, **kwargs)

    return call


class FakeDocker:
    """The state directory of one installed fake `docker`."""

    def __init__(self, root: pathlib.Path) -> None:
        self.root = root

    @classmethod
    def install(cls, root: pathlib.Path, monkeypatch) -> "FakeDocker":
        """Creates the script and puts it first on PATH.

        Args:
            root (pathlib.Path): An empty directory of the test's.
            monkeypatch: The pytest fixture.

        Returns:
            FakeDocker: The handle.
        """
        bin_dir = root / "bin"
        bin_dir.mkdir(parents=True)
        script = bin_dir / "docker"
        script.write_text(_SCRIPT.format(python=sys.executable), encoding="utf-8")
        script.chmod(script.stat().st_mode | stat.S_IEXEC)
        monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}" + os.environ["PATH"])
        monkeypatch.setenv("FAKE_DOCKER_DIR", str(root))
        originals = dict(_REAL)
        # `os.name`, not `sys.platform`: a test may claim to be on Linux. Windows cannot start a
        # `#!` script, so its interpreter is named in place of `docker`; the `.cmd` beside it is
        # what `shutil.which("docker")` finds.
        if os.name == "nt":
            (bin_dir / "docker.cmd").write_text(
                f'@"{sys.executable}" "{script}" %*\n', encoding="utf-8"
            )
            originals = {name: _through_python(real, script) for name, real in _REAL.items()}
        for name, original in originals.items():
            monkeypatch.setattr(subprocess, name, original)
        return cls(root)

    def argv(self) -> list[list[str]]:
        """Every docker command run so far.

        Returns:
            list[list[str]]: The argvs, in order.
        """
        path = self.root / "argv.log"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def detached_exit(self, limit: float = 30.0) -> int:
        """Waits until the `exec -d` command ended.

        Args:
            limit (float): Seconds to wait before the test fails.

        Returns:
            int: The command's exit code.
        """
        path = self.root / "detached.exit"
        end = time.monotonic() + limit
        while not path.exists():
            assert time.monotonic() < end, f"the detached command still runs after {limit} s"
            time.sleep(0.02)
        return int(path.read_text())

    def containers(self) -> dict:
        """The containers that exist now.

        Returns:
            dict: Name to `{status, network}`.
        """
        path = self.root / "state.json"
        return json.loads(path.read_text())["containers"] if path.exists() else {}
