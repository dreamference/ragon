"""The launcher's tests that need a real machine (scripts/qa/box_proofs.py).

The pinned names exist, the Windows sequence touches only a clean machine and always cleans up, and
the Mac script's exit code follows the pinned test. The machine and cargo are stand-ins; nothing is
installed.
"""

from __future__ import annotations

import contextlib
import importlib.util
import os
import re
import shutil
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / "ragon-rs" / "src"


def _load():
    spec = importlib.util.spec_from_file_location(
        "box_proofs", ROOT / "scripts" / "qa" / "box_proofs.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


proofs = _load()


def _ignored_tests(path: Path) -> list[str]:
    source = path.read_text(encoding="utf-8")
    return re.findall(r"#\[ignore[^\]]*\]\s*(?:#\[[^\]]*\]\s*)*(?:async )?fn (\w+)", source)


def test_every_pinned_name_is_an_ignored_test_of_the_launcher():
    # All of the join's proofs, in the file's order: a new one there must be pinned here.
    assert [
        "remote_join::box_proof::" + n for n in _ignored_tests(SRC / "remote_join_box.rs")
    ] == proofs.REMOTE_JOIN
    assert "mod box_proof;" in (SRC / "remote_join.rs").read_text(encoding="utf-8")
    for pinned, source in (
        (proofs.LAN_DISCOVERY, "node.rs"),
        (proofs.HOST_READINGS, "host_safety_macos.rs"),
    ):
        module, tests, name = pinned.split("::")
        assert (f"{module}.rs", tests) == (source, "tests")
        assert name in _ignored_tests(SRC / source)


def test_the_downloads_are_the_joins_own_pins():
    (client, client_url, client_sha), (wintun, wintun_url, wintun_sha) = proofs.pinned_downloads(
        proofs.REMOTE_JOIN_RS.read_text(encoding="utf-8")
    )
    assert client_url.endswith("/" + client) and wintun_url.endswith("/" + wintun)
    assert len(client_sha) == len(wintun_sha) == 64
    # The proofs read the archives by these names.
    box = (SRC / "remote_join_box.rs").read_text(encoding="utf-8")
    version = re.fullmatch(r"netbird_(.+)_windows_amd64\.tar\.gz", client).group(1)
    assert "netbird_{NETBIRD_VERSION}_windows_amd64.tar.gz" in box
    assert f'NETBIRD_VERSION: &str = "{version}"' in proofs.REMOTE_JOIN_RS.read_text(
        encoding="utf-8"
    )
    assert f'staged("{wintun}")' in box


SD = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)"
DOWNLOADS = [("client.tar.gz", "https://example.org/client.tar.gz", "sha")]


class FakeBox(proofs.WindowsBox):
    """A machine of strings: its files, its Netbird service and everything done to it, in order."""

    def __init__(self, files=(), service=None, admin=True, sha="sha"):
        self.files, self.service, self.admin, self.sha = set(files), service, admin, sha
        self.descriptor, self.did = SD, []

    def elevated(self):
        return self.admin

    def run(self, *argv, check=True):
        program, *words = argv
        if program == "sc.exe":
            if words[0] == "query":
                return f"STATE : {self.service}" if self.service else "FAILED 1060"
            self.did.append(" ".join(words))
            if words[0] == "sdshow":
                return f"\r\n{self.descriptor}\r\n"
            if words[0] == "sdset":
                self.descriptor = words[2]
            if words[0] == "delete":
                self.service = None
            return ""
        assert program in self.files, program
        self.did.append(" ".join(words))
        self.service = {
            "install": "STOPPED",
            "start": "RUNNING",
            "stop": "STOPPED",
            "uninstall": None,
        }[words[1]]
        return ""

    def exists(self, path):
        return any(name == path or name.startswith(path + "\\") for name in self.files)

    def download(self, url, path):
        self.files.add(path)
        return self.sha

    def write(self, path, body):
        assert body == b"MZ"
        self.files.add(path)
        self.did.append("break " + path.rsplit("\\", 2)[1])

    def copy(self, source, target):
        assert source in self.files
        self.files.add(target)

    def rename(self, source, target):
        self.files.remove(source)
        self.files.add(target)
        self.did.append("rename")

    def remove(self, path):
        self.files = {name for name in self.files if not name.startswith(path + "\\")}

    def remove_if_empty(self, path):
        pass

    def set_image_path(self, value):
        self.did.append("image path " + value)

    def prepend_path(self, folder):
        self.did.append("PATH " + folder.rsplit("\\", 1)[1])

    def pause(self):
        raise AssertionError("the fake service never needs waiting for")


def _prover(box, fail=None):
    def proof(name):
        short = name.split("::")[-1].split("_")[1]
        box.did.append("proof " + short)
        if short == "1":
            box.files |= {box.ours + r"\netbird.exe", box.ours + r"\wintun.dll"}
        if short == "3b":
            assert box.descriptor == "D:(D;;LC;;;WD)" + SD[2:]
        if short == fail:
            raise proofs.ProofFailed(short)

    return proof


def test_the_join_proofs_run_in_order_between_their_machine_steps_and_leave_nothing():
    box = FakeBox()
    proofs.remote_join_proofs(box, _prover(box), DOWNLOADS)
    assert box.did == [
        "proof 0",
        "proof 1", "service install", "service start", "break NetBird",
        "proof 2", "service stop",
        "proof 3", "sdshow Netbird", "sdset Netbird D:(D;;LC;;;WD)" + SD[2:],
        "proof 3b", "sdset Netbird " + SD, "service uninstall", "break other", "break pathnb",
        "service install", "PATH pathnb",
        "proof 4", r'image path "%SystemRoot%\..\rfp\w7b\other\netbird.exe" service run',
        "proof 5", "rename", "break NetBird",
        "proof 6", "stop Netbird", "delete Netbird",
    ]  # fmt: skip
    assert (box.files, box.service) == (set(), None)


@pytest.mark.parametrize("step", ["0", "1", "2", "3", "3b", "4", "5", "6"])
def test_a_red_proof_stops_the_sequence_and_the_machine_is_still_cleaned(step):
    box = FakeBox()
    with pytest.raises(proofs.ProofFailed, match=f"^{step}$"):
        proofs.remote_join_proofs(box, _prover(box, fail=step), DOWNLOADS)
    assert [did for did in box.did if did.startswith("proof")][-1] == f"proof {step}"
    assert (box.files, box.service, box.descriptor) == (set(), None, SD)


@pytest.mark.parametrize(
    "box",
    [
        FakeBox(service="RUNNING"),
        FakeBox(files=[proofs.WindowsBox.ours + r"\netbird.exe"]),
        FakeBox(files=[proofs.WindowsBox.data + r"\config.json"]),
        FakeBox(admin=False),
    ],
    ids=["a service", "a client", "its data", "no administrator"],
)
def test_a_machine_with_a_netbird_of_its_own_is_not_touched(box):
    files, service = set(box.files), box.service
    with pytest.raises(proofs.ProofFailed):
        proofs.remote_join_proofs(box, _prover(box), DOWNLOADS)
    assert (box.did, box.files, box.service) == ([], files, service)


def test_an_archive_that_is_not_the_pinned_one_proves_nothing():
    box = FakeBox(sha="another")
    with pytest.raises(proofs.ProofFailed, match="pinned sha"):
        proofs.remote_join_proofs(box, _prover(box), DOWNLOADS)
    assert not [did for did in box.did if did.startswith("proof")]


def test_lan_discovery_looks_for_the_node_it_advertises(monkeypatch):
    monkeypatch.delenv("RAGON_TEST_NODE_ID", raising=False)
    seen = []

    @contextlib.contextmanager
    def advert():
        seen.append("advertised")
        yield "node-1"
        seen.append("withdrawn")

    proofs.lan_proof(lambda name: seen.append((name, os.environ["RAGON_TEST_NODE_ID"])), advert)
    assert seen == ["advertised", (proofs.LAN_DISCOVERY, "node-1"), "withdrawn"]
    assert "RAGON_TEST_NODE_ID" not in os.environ
    # The launcher's harness clears the environment of every test but these variables.
    assert '"RAGON_TEST_NODE_ID"' in (ROOT / "ragon-rs" / "test_home.rs").read_text(
        encoding="utf-8"
    )


def test_a_red_part_does_not_hide_the_other_one(monkeypatch, capsys):
    ran = []

    def join(*_):
        ran.append("join")
        raise proofs.ProofFailed("the join")

    monkeypatch.setattr(proofs, "remote_join_proofs", join)
    monkeypatch.setattr(proofs, "lan_proof", lambda proof: ran.append("lan"))
    assert proofs.main(["windows"]) == 1
    assert ran == ["join", "lan"]
    assert "error: ProofFailed: the join" in capsys.readouterr().out


CARGO = """#!/bin/sh
echo "$PWD $*" > "$CALLED"
[ -n "$LINE" ] && echo "test host_safety_macos::tests::real_host_readings ... $LINE"
echo "test result: $SUMMARY; 0 measured; 900 filtered out"
exit "$CODE"
"""


@pytest.mark.skipif(sys.platform == "win32", reason="a bash script for a Mac")
@pytest.mark.parametrize(
    "line, summary, code, passes",
    [
        ("ok", "ok. 1 passed; 0 failed; 0 ignored", 0, True),
        ("ignored", "ok. 0 passed; 0 failed; 1 ignored", 0, False),
        ("", "ok. 0 passed; 0 failed; 0 ignored", 0, False),
        ("FAILED", "FAILED. 0 passed; 1 failed; 0 ignored", 101, False),
    ],
    ids=["ok", "skipped", "missing", "red"],
)
def test_the_mac_script_fails_unless_the_host_readings_ran_and_passed(
    tmp_path, line, summary, code, passes
):
    bin_dir, tree = tmp_path / "bin", tmp_path / "tree"
    bin_dir.mkdir()
    tree.mkdir()
    (bin_dir / "cargo").write_text(CARGO)
    (bin_dir / "cargo").chmod(0o755)
    env = {
        "PATH": f"{bin_dir}:{os.environ['PATH']}",
        "HOME": str(tmp_path / "home"),
        "CALLED": str(tmp_path / "called"),
        "LINE": line,
        "SUMMARY": summary,
        "CODE": str(code),
    }
    script = ROOT / "scripts" / "qa" / "macos_qa.sh"
    done = subprocess.run(
        ["bash", str(script), "--box-proofs", str(tree)],
        env=env,
        capture_output=True,
        text=True,
        timeout=60,
    )
    assert done.returncode == (0 if passes else 1), done.stdout + done.stderr
    where, command = (tmp_path / "called").read_text().strip().split(" ", 1)
    assert Path(where).resolve() == tree.resolve()
    assert (
        command
        == f"test --release -p ragon-launcher --lib -- --ignored --exact {proofs.HOST_READINGS}"
    )
    # None of the daily run's checks, and nothing in HOME.
    assert "QA-RESULT" not in done.stdout
    assert not (tmp_path / "home").exists()


NIGHTLY_CARGO = """#!/bin/sh
[ "$PROOF" = broken ] && echo "error: could not compile the launcher" && exit 101
echo "${RAGON_TEST_PYTHON:-unset} ${RAGON_SOURCE_CHECKOUT:-unset}" >> "$HOME/cargo-env"
case "$*" in
  *--exact*) [ "$PROOF" = ok ] && echo "test host_safety_macos::tests::real_host_readings ... ok" && n=1 ;;
  *) n=5 ;;
esac
echo "test result: ok. ${n:-0} passed; 0 failed; 0 ignored; 0 measured; 9 filtered out"
"""


# Two engine lines, the newer one listed first: the script takes the newest by version, not by order.
NIGHTLY_GIT = """#!/bin/sh
case "$*" in
  *ls-remote*) printf 'a1\\trefs/heads/next/0.9.12\\nb2\\trefs/heads/next/0.9.9\\n' ;;
  *) echo "$*" >> "$HOME/git-calls"; echo 12345678 ;;
esac
"""
# Homebrew's answer for an installed library; NO_LIBRARY is not installed.
NIGHTLY_BREW = """#!/bin/sh
for name; do :; done
[ "$name" = "$NO_LIBRARY" ] && exit 1
echo "/prefix/$name"
"""
# Ninja's list of what it can build: a program, one outside the default build, an object file.
NIGHTLY_NINJA = """#!/bin/sh
[ "$ENGINE" = ninja-broken ] && exit 1
printf 'ragon-link-tests: LINK\\nall: phony\\nlink_tests.o: CXX\\n'
case "$ENGINE" in unlisted|unconfigured) ;; *) printf 'bench-fixture: LINK\\n' ;; esac
"""
# CMake as the engine uses it: without OpenSSL it drops the link's targets, unless OpenSSL is required.
# `slow` is a compiler that runs on when its parent ends and does not answer a polite stop. Its shell
# answers one by starting another such compiler and leaving it behind. `ninja` is Ninja with a rule that
# runs such a compiler, one that leaves such a compiler behind and ends at once, and two that leave it
# behind in a session of its own.
NIGHTLY_CMAKE = """#!/bin/sh
if [ "$1" = --build ]; then
  case "$*" in *" -- -k 0") ;; *) exit 9 ;; esac
  if [ "$ENGINE" = slow ]; then
    compiler='trap "" TERM; echo $$ >> "$HOME/compilers"; while :; do sleep 0.2; done'
    trap 'sh -c "$compiler" & exit 1' TERM
    sh -c "$compiler" &
    while :; do wait; done
  fi
  [ "$ENGINE" = ninja ] && exec $REAL_NINJA "$MAC_NIGHTLY_DIR/rules"
  asked=no; case "$*" in *" bench-fixture "*) asked=yes ;; esac
  [ $asked = no ] || [ "$ENGINE" = unbuilt ] || { echo > "$2/bench-fixture"; chmod +x "$2/bench-fixture"; }
  [ "$ENGINE" = red ] && echo "$MAC_NIGHTLY_DIR/engine/tests/link_tests.cpp:1163:44: error: no SOCK_CLOEXEC" && exit 1
  [ -e "$2/no-link" ] || { echo > "$2/ragon-link-tests"; chmod +x "$2/ragon-link-tests"; }
  exit 0
fi
case "$*" in *-DRAGON_BACKEND=metal*/prefix/openssl@3*) ;; *) exit 9 ;; esac
mkdir -p "$4"
printf 'add_test(a "%s/ragon-link-tests" "%s/data")\\n' "$4" "$4" > "$4/CTestTestfile.cmake"
printf 'add_test(b "/usr/bin/python3" "%s/bench-fixture")\\n' "$4" >> "$4/CTestTestfile.cmake"
if [ "$ENGINE" = unknown-command ]; then
  printf 'add_test(c "%s/missing-tests")\\n' "$4" >> "$4/CTestTestfile.cmake"
fi
if [ -f "$4/.cmake/api/v1/query/codemodel-v2" ] && [ "$ENGINE" != no-inventory ]; then
  reply="$4/.cmake/api/v1/reply"
  mkdir -p "$reply"
  target() {
    printf '{"name":"%s","type":"%s","artifacts":[{"path":"%s"}]}\\n' "$1" "$2" "$3" > "$reply/$4"
  }
  target ragon-link-tests EXECUTABLE ragon-link-tests t-link.json
  target ragon_link STATIC_LIBRARY libragon_link.a t-lib.json
  list='{"jsonFile":"t-link.json"},{"jsonFile":"t-lib.json"}'
  if [ "$ENGINE" != unconfigured ]; then
    target bench-fixture EXECUTABLE bench-fixture t-fix.json
    list="$list,{\\"jsonFile\\":\\"t-fix.json\\"}"
  fi
  printf '{"configurations":[{"targets":[%s]}]}\\n' "$list" > "$reply/codemodel-v2-stub.json"
fi
[ "$ENGINE" = dropped ] && echo > "$4/no-link"
[ "$ENGINE" = no-openssl ] || exit 0
case "$*" in *REQUIRE_FIND_PACKAGE_OpenSSL=ON*) echo "  Could NOT find OpenSSL (missing: SSL)"; exit 1 ;; esac
echo > "$4/no-link"
"""


# lockf for the real mac-hold, where there is only flock: `lockf -k -t SECONDS FILE COMMAND...`.
NIGHTLY_LOCKF = """#!/bin/sh
while [ "${1#-}" != "$1" ]; do [ "$1" = -t ] && { wait=$2; shift; }; shift; done
exec flock -o -w "$wait" "$@"
"""
# Two runs in one minute; the time limit of 180 minutes comes when the slow compiler runs.
NIGHTLY_DATE = """#!/bin/sh
case "$*" in
  *%s*)
    n=$(cat "$HOME/compilers" 2>/dev/null | wc -l)
    [ "$n" -ge "${COMPILERS:-1}" ] && echo "${LATER:-11800}" || echo 1000 ;;
  *%S*) echo 20270101T040000 ;;
  *) echo 20270101T0400 ;;
esac
"""


# What Ninja does with its commands: each gets a process group of its own, and a TERM goes on to them.
NINJA_LIKE = """import os, signal, subprocess, sys
os.chdir(sys.argv[1])
rules = open("build.ninja").read().split("command = ")[1:]
runs = [subprocess.Popen(["/bin/sh", "-c", r.splitlines()[0].replace("$$", "$")], process_group=0) for r in rules]
def stop(*_):
    for run in runs:
        os.killpg(run.pid, signal.SIGTERM)
    os._exit(2)
signal.signal(signal.SIGTERM, stop)
while True:
    signal.pause()
"""
# A process that opens its own session. It stays the compiler's parent (Python, because macOS hides the
# environment of its own programs), or becomes the system's shell that runs the compiler.
OWN_SESSION = """import os, signal, subprocess, sys
signal.signal(signal.SIGTERM, signal.SIG_IGN)
os.setsid()
if len(sys.argv) > 2:
    os.execv("/bin/sh", ["/bin/sh", sys.argv[1]])
subprocess.run(["/bin/sh", sys.argv[1]])
"""
NINJA_RULES = """rule compile
  command = sh $home/compiler
rule leave
  command = sh -c 'sh $home/compiler >/dev/null 2>&1 &'
rule session
  command = sh -c '$python $home/session.py $home/compiler >/dev/null 2>&1 &'
rule detach
  command = sh -c '$python $home/session.py $home/compiler detach >/dev/null 2>&1 &'
build a: compile
build b: leave
build c: session
build d: detach
"""


def _lives(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


def _nightly_command(
    tmp_path: Path, proof: str = "ok", old_script: bool = False, *args: str, **engine: str
) -> tuple[list[str], dict[str, str]]:
    """A nightly run's command and environment, with stand-ins for git, cargo, brew and cmake."""
    state, tree, bin_dir = tmp_path / "state", tmp_path / "tree", tmp_path / "bin"
    qa, home = state / "clone" / "scripts" / "qa", tmp_path / "home"
    for folder in (state / "clone" / ".git", qa, state / "venv" / "bin", tree, bin_dir, home):
        folder.mkdir(parents=True, exist_ok=True)
    (state / "engine" / ".git").mkdir(parents=True, exist_ok=True)
    for name in ("macos_qa.sh", "box_proofs.py"):
        shutil.copy(ROOT / "scripts" / "qa" / name, qa / name)
    if old_script:
        (qa / "macos_qa.sh").write_text("echo 'QA-RESULT {}'\n")
    for path, text in (
        (bin_dir / "git", NIGHTLY_GIT),
        (bin_dir / "cargo", NIGHTLY_CARGO),
        (bin_dir / "brew", NIGHTLY_BREW),
        (bin_dir / "cmake", NIGHTLY_CMAKE),
        (bin_dir / "ninja", NIGHTLY_NINJA),
        (bin_dir / "date", NIGHTLY_DATE),
        (bin_dir / "uv", '#!/bin/sh\necho "$*" >> "$HOME/uv-calls"\nexit "${UV_RC:-0}"\n'),
        (bin_dir / "pkg-config", "#!/bin/sh\n"),
        (
            state / "venv" / "bin" / "python",
            # A uv venv has no pip: a `-m` call fails.
            '#!/bin/sh\n[ "$1" != -m ] || exit 1\ncat > /dev/null\n'
            f"echo 'export RAGON_EXPORT={tree}' > \"$2\"\n",
        ),
    ):
        path.write_text(text)
        path.chmod(0o755)
    env = {"PATH": f"{bin_dir}:{os.environ['PATH']}", "HOME": str(home)}
    env |= {"MAC_NIGHTLY_DIR": str(state), "MAC_HOLD_BIN": str(tmp_path / "none"), "PROOF": proof}
    env["MAC_NIGHTLY_ENGINE_REPO"] = "https://example.invalid/engine.git"
    script = ROOT / "scripts" / "qa" / "mac_nightly_launcher.sh"
    return ["bash", str(script), *args], env | engine


def _nightly(
    tmp_path: Path, proof: str = "ok", old_script: bool = False, *args: str, **engine: str
) -> subprocess.CompletedProcess[str]:
    """Run the nightly script, with stand-ins for git, the builder's Python, cargo, brew and cmake."""
    command, env = _nightly_command(tmp_path, proof, old_script, *args, **engine)
    return subprocess.run(command, env=env, capture_output=True, text=True, timeout=60)


def _nightly_started(tmp_path: Path, *args: str, **engine: str) -> subprocess.Popen[bytes]:
    """A nightly run as `_nightly` starts it, not waited for; its output is in `nightly.out/.err`.

    It stays in the test's own process group, so that a signal sent to that group still reaches it.
    """
    command, env = _nightly_command(tmp_path, *args, **engine)
    with (tmp_path / "nightly.out").open("wb") as out, (tmp_path / "nightly.err").open("wb") as err:
        return subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL, stdout=out, stderr=err)


def _started(pid: int) -> str | None:
    """When a process started, as text that differs for a later process with the same pid; none if gone."""
    with contextlib.suppress(OSError, IndexError):
        return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[19]
    listed = subprocess.run(
        ["ps", "-o", "lstart=", "-p", str(pid)], capture_output=True, text=True, check=False
    ).stdout
    return listed.strip() or None


def _build_leaders(launcher: int) -> dict[int, str | None]:
    """The children of the launcher `launcher` that lead a session (its build does), with their start."""
    listed = subprocess.run(
        ["ps", "-axo", "pid=,ppid="], capture_output=True, text=True, check=False
    ).stdout
    rows = [tuple(map(int, line.split())) for line in listed.splitlines() if line.strip()]
    leaders = {}
    for pid in (pid for pid, parent in rows if parent == launcher):
        with contextlib.suppress(OSError):
            if os.getsid(pid) == pid:
                leaders[pid] = _started(pid)
    return leaders


def _kill_group_of(leader: int, started: str | None) -> None:
    """Kill the process group `leader` leads, if that process is alive and started as `started`."""
    if started is not None and _started(leader) == started:
        with contextlib.suppress(ProcessLookupError, PermissionError):
            os.killpg(leader, signal.SIGKILL)


def _end(runs: list[subprocess.Popen[bytes]], env: dict[str, str], label: str) -> None:
    """End the launchers this test started, and what a launcher that had to be killed left behind.

    A TERM lets a launcher stop its build and give its hold back by its own trap; one that did that
    within 30 seconds is left alone. For one that did not: the launcher is killed (a pid `Popen`
    returned), then the process group of its build's leader is killed, but only while that leader is
    alive with the start time seen before (never a group whose leader ended: its number may be
    another process's now). That is the leader's group, not every process of its session; a
    compiler in a group of its own stays. Only then are the holds of `label` released, which also
    ends the shared keeper; when every launcher stopped by itself nothing is released here, so a
    check made before this call is not undone by it.
    """
    leaders = {run: _build_leaders(run.pid) for run in runs if run.poll() is None}
    for run in leaders:
        run.terminate()
    until = time.monotonic() + 30  # one patience for all of them
    killed = False
    for run, found in leaders.items():
        with contextlib.suppress(subprocess.TimeoutExpired):
            run.wait(timeout=max(0.0, until - time.monotonic()))
        if run.poll() is not None:
            continue
        killed = True
        found |= _build_leaders(run.pid)
        run.kill()
        run.wait()
        for pid, started in found.items():
            _kill_group_of(pid, started)
    if killed:
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            subprocess.run(
                [env["MAC_HOLD_BIN"], "release", label], env=env, capture_output=True, timeout=15
            )


@pytest.mark.skipif(sys.platform == "win32", reason="a bash script for a Mac")
@pytest.mark.parametrize(
    "proof, old_script, status",
    [("ok", False, "pass"), ("missing", False, "fail"), ("ok", True, "fail")],
    ids=["ran", "missing", "a macos_qa.sh without the mode"],
)
def test_the_nightly_mac_run_passes_only_when_the_box_proofs_ran(
    tmp_path, proof, old_script, status
):
    """The launcher's half of the nightly run."""
    done = _nightly(tmp_path, proof, old_script)
    assert f"MAC-NIGHTLY-RESULT status={status} " in done.stdout, done.stdout + done.stderr
    assert done.returncode == (0 if status == "pass" else 1)
    if status == "fail":
        assert "box proof" in done.stdout


@pytest.mark.skipif(sys.platform == "win32", reason="a bash script for a Mac")
def test_the_nightly_mac_run_builds_the_newest_engine_line(tmp_path):
    """A green run names the engine line and commit it built, and leaves no build tree."""
    done = _nightly(tmp_path)
    assert "status=pass" in done.stdout, done.stdout + done.stderr
    assert "6 tests passed, engine next/0.9.12 12345678, 2 programs built" in done.stdout
    # From the repository that named the branch, whatever the clone's own origin is.
    calls = (tmp_path / "home" / "git-calls").read_text()
    assert "fetch -q https://example.invalid/engine.git refs/heads/next/0.9.12\n" in calls
    assert not (tmp_path / "state" / "engine-build").exists()


@pytest.mark.skipif(sys.platform == "win32", reason="a bash script for a Mac")
@pytest.mark.parametrize(
    "engine, said",
    [
        ({"ENGINE": "red"}, "tests/link_tests.cpp:1163:44: error: no SOCK_CLOEXEC"),
        ({"NO_LIBRARY": "openssl@3"}, "the library openssl@3 is not installed"),
        ({"ENGINE": "no-openssl"}, "Could NOT find OpenSSL (missing: SSL)"),
        ({"ENGINE": "dropped"}, "the build left out ragon-link-tests"),
        ({"ENGINE": "unbuilt"}, "the build left out bench-fixture"),
    ],
    ids=["compile error", "library missing", "no OpenSSL", "target left out", "test's program"],
)
@pytest.mark.parametrize("proof", ["ok", "missing"])
def test_the_nightly_mac_run_is_red_when_an_engine_target_is_not_built(
    tmp_path, engine, said, proof
):
    """The engine's fault is in the result line, also beside a fault of the launcher."""
    done = _nightly(tmp_path, proof, **engine)
    last = done.stdout.strip().splitlines()[-1]
    assert done.returncode == 1 and "status=fail" in last, done.stdout + done.stderr
    assert "engine failed: next/0.9.12 12345678: " in last and said in last
    assert ("box proof" in last) == (proof == "missing")


@pytest.mark.skipif(sys.platform == "win32", reason="a bash script for a Mac")
@pytest.mark.parametrize(
    "engine, said",
    [
        ({"ENGINE": "unlisted"}, "ninja has no target for bench-fixture"),
        ({"ENGINE": "unconfigured"}, "cmake has no executable target for bench-fixture"),
        ({"ENGINE": "unknown-command"}, "cmake has no executable target for missing-tests"),
        ({"ENGINE": "no-inventory"}, "cmake wrote no target inventory"),
        ({"ENGINE": "ninja-broken"}, "ninja could not list the build targets"),
    ],
    ids=[
        "omitted from ninja",
        "omitted from cmake and ninja",
        "unknown test command",
        "missing codemodel reply",
        "ninja target list failed",
    ],
)
@pytest.mark.parametrize("proof", ["ok", "missing"])
def test_the_nightly_mac_run_is_red_when_a_ctest_program_is_not_a_build_target(
    tmp_path, engine, said, proof
):
    """A CTest program missing from the discovered build targets makes the engine phase fail."""
    done = _nightly(tmp_path, proof, **engine)
    last = done.stdout.strip().splitlines()[-1]
    assert done.returncode == 1 and "status=fail" in last, done.stdout + done.stderr
    assert "engine failed: next/0.9.12 12345678: " in last and said in last, last
    assert ("box proof" in last) == (proof == "missing")


@pytest.mark.skipif(sys.platform == "win32", reason="a bash script for a Mac")
@pytest.mark.parametrize("inherited", [{}, {"MAC_NIGHTLY_STAMP": "x"}], ids=["", "same stamp"])
def test_a_nightly_mac_run_does_not_read_the_result_of_one_in_the_same_minute(tmp_path, inherited):
    """The second run's launcher does not compile; the first one's green lines are not its own."""
    first, second = _nightly(tmp_path, **inherited), _nightly(tmp_path, "broken", **inherited)
    assert "status=pass" in first.stdout, first.stdout + first.stderr
    assert second.returncode == 1 and "status=fail" in second.stdout, second.stdout
    assert "could not compile the launcher" in second.stdout


@pytest.mark.skipif(sys.platform == "win32", reason="a bash script for a Mac")
def test_the_engine_by_hand_leaves_a_running_nights_checkout_alone(tmp_path):
    """`--engine` takes the night's lock: refused while a run lives, and it works without one."""
    lock = tmp_path / "state" / "lock"
    lock.mkdir(parents=True)
    (lock / "pid").write_text(f"{os.getpid()}\n")
    done = _nightly(tmp_path, "ok", False, "--engine")
    assert done.returncode == 3 and "status=skip" in done.stdout, done.stdout + done.stderr
    assert not (tmp_path / "home" / "git-calls").exists()
    shutil.rmtree(lock)
    done = _nightly(tmp_path, "ok", False, "--engine")
    assert done.returncode == 0 and "engine ok: next/0.9.12" in done.stdout, done.stdout
    assert not lock.exists()


def _mac_hold(tmp_path: Path, bin_dir: Path) -> dict[str, str]:
    """The environment for the real mac-hold with a state folder and a legacy lock of the test's own."""
    if sys.platform == "darwin":
        if shutil.which("lockf") is None:
            pytest.skip("mac-hold needs lockf on macOS")
    elif shutil.which("flock") is None:
        pytest.skip("the mac-hold test shim needs flock")
    (tmp_path / "gpu.lock").touch()
    bin_dir.mkdir(parents=True, exist_ok=True)
    if sys.platform != "darwin":
        (bin_dir / "lockf").write_text(NIGHTLY_LOCKF)
        (bin_dir / "lockf").chmod(0o755)
    return {
        "MAC_HOLD_BIN": str(ROOT / "scripts" / "macos" / "mac-hold" / "mac-hold"),
        "MAC_HOLD_DIR": str(tmp_path / "mac-hold"),
        "MAC_HOLD_LEGACY": str(tmp_path / "gpu.lock"),
        "MAC_HOLD_PROCS": "no-such-process-on-this-machine",
        "MAC_HOLD_WAITERS": "no-such-process-on-this-machine",
    }


@pytest.mark.skipif(sys.platform == "win32", reason="a bash script for a Mac")
@pytest.mark.parametrize(
    "later", ["11800", "99999999999"], ids=["at the limit", "beyond any expiry"]
)
@pytest.mark.parametrize("build", ["slow", "ninja", "real ninja"])
def test_the_time_limit_stops_the_compilers_before_the_hold_ends(tmp_path, build, later):
    """With the real mac-hold and its keeper: while a compiler lives, so does the hold.

    Also a late compiler, one in a process group of Ninja's, one whose parent ended at once, one in a
    session of its own, and after the clock has jumped by thousands of years.
    """
    ninja = shutil.which("ninja")
    if build == "real ninja" and not ninja:
        pytest.skip("needs ninja")
    rules = tmp_path / "state" / "rules"
    rules.mkdir(parents=True)
    (tmp_path / "home").mkdir()
    (tmp_path / "home" / "compiler").write_text(
        'trap "" TERM\necho $$ >> "$HOME/compilers"\nwhile :; do sleep 0.2; done\n'
    )
    text = NINJA_RULES.replace("$home", str(tmp_path / "home")).replace("$python", sys.executable)
    (rules / "build.ninja").write_text(text)
    (tmp_path / "home" / "session.py").write_text(OWN_SESSION)
    (rules / "ninja.py").write_text(NINJA_LIKE)
    like = f"{sys.executable} {rules / 'ninja.py'}"
    holds, seen = tmp_path / "mac-hold", []
    compilers, over = tmp_path / "home" / "compilers", threading.Event()

    def alive() -> list[int]:
        pids = [int(pid) for pid in compilers.read_text().split()] if compilers.exists() else []
        return [pid for pid in pids if _lives(pid)]

    def watch() -> None:
        while not over.wait(0.05):
            running = alive()
            held = [path.name for path in holds.glob("holds/*.hold")]
            seen.append((running, held))

    watcher = threading.Thread(target=watch)
    watcher.start()
    try:
        done = _nightly(
            tmp_path,
            ENGINE=build.split()[-1],
            REAL_NINJA=f"{ninja} -C" if build == "real ninja" else like,
            COMPILERS="1" if build == "slow" else "4",
            LATER=later,
            **_mac_hold(tmp_path, tmp_path / "bin"),
        )
        left = alive()
    finally:
        over.set()
        watcher.join()
        for pid in alive():
            os.kill(pid, signal.SIGKILL)
    started = len(compilers.read_text().split())
    assert started == (2 if build == "slow" else 4), "a compiler did not start"
    assert not left, "a compiler still ran after the hold was released"
    assert any(running and held for running, held in seen), seen[-5:]
    assert not [running for running, held in seen if running and not held], (
        "no hold, but a compiler"
    )
    assert done.returncode == 1, done.stdout + done.stderr
    assert "time limit of 180 minutes reached" in done.stdout
    assert not list(holds.glob("holds/*.hold"))


@pytest.mark.skipif(sys.platform == "win32", reason="a bash script for a Mac")
@pytest.mark.parametrize("ends", [0, 1], ids=["the first ends first", "the second ends first"])
def test_a_nightly_mac_run_gives_back_no_other_runs_hold(tmp_path, ends):
    """Two runs with state folders of their own: the hold and the legacy lock last until both have ended.

    The second folder also has the lock and the hold of a run that was killed: that hold is given back.
    """
    folders, holds = [tmp_path / "one", tmp_path / "two"], tmp_path / "mac-hold" / "holds"
    label = "mac-nightly-launcher"
    runs: dict[int, subprocess.Popen[bytes]] = {}  # every launcher the test started, ended at exit
    done: dict[int, subprocess.CompletedProcess[str]] = {}
    env = _mac_hold(tmp_path, folders[0] / "bin")
    _mac_hold(tmp_path, folders[1] / "bin")
    path = {"PATH": f"{folders[0] / 'bin'}:{os.environ['PATH']}"}

    def names() -> set[str]:
        return {path.name for path in holds.glob("*.hold")}

    def start(n: int) -> str:
        """Start run `n` and return its hold's name once its compiler runs."""
        compilers, before = folders[n] / "home" / "compilers", names()
        args = {"ENGINE": "slow", "COMPILERS": "2"} | env
        runs[n] = _nightly_started(folders[n], **args)
        until = time.monotonic() + 30
        while not (compilers.exists() and compilers.read_text()) and time.monotonic() < until:
            time.sleep(0.05)
        (mine,) = names() - before
        return mine

    def finish(n: int) -> None:
        with (folders[n] / "home" / "compilers").open("a") as file:
            file.write("the time limit\n")
        code = runs[n].wait(timeout=60)
        out, err = (
            (folders[n] / "nightly.out").read_text(),
            (folders[n] / "nightly.err").read_text(),
        )
        done[n] = subprocess.CompletedProcess(runs[n].args, code, out, err)

    def legacy_lock() -> int:
        call = ["lockf", "-k", "-t", "0", env["MAC_HOLD_LEGACY"], "true"]
        return subprocess.run(["/usr/bin/env", *call], env=path, capture_output=True).returncode

    try:
        held = [start(0)]
        killed = subprocess.run(
            [env["MAC_HOLD_BIN"], "hold", "shared", label, "10"],
            env=env | path,
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert killed.returncode == 0, killed.stderr
        (folders[1] / "state" / "lock").mkdir(parents=True)
        (folders[1] / "state" / "lock" / "pid").write_text("99999999\n")
        (folders[1] / "state" / "lock" / "hold").write_text(killed.stdout)
        held.append(start(1))
        assert names() == set(held), "the killed run kept its hold"
        finish(ends)
        assert names() == {held[1 - ends]}
        assert legacy_lock() != 0, "the lock is free while the other run still builds"
        finish(1 - ends)
        assert all("time limit of 180 minutes reached" in run.stdout for run in done.values())
        assert not names() and legacy_lock() == 0
    finally:  # after the checks: it gives back no hold of a run that did not
        _end(list(runs.values()), env | path, label)


def _alive(pids: list[int]) -> list[int]:
    return [pid for pid in pids if _started(pid) is not None]


@pytest.mark.skipif(sys.platform == "win32", reason="a bash script for a Mac")
def test_the_clean_up_ends_a_launcher_still_at_work(tmp_path):
    """`_end` on a launcher whose compiler runs: launcher, build, compilers and keeper are gone."""
    env = _mac_hold(tmp_path, tmp_path / "bin")
    path = {"PATH": f"{tmp_path / 'bin'}:{os.environ['PATH']}"}
    compilers = tmp_path / "home" / "compilers"
    run = _nightly_started(tmp_path, ENGINE="slow", COMPILERS="2", **env)

    ps = ["ps", "-axww", "-o", "pid=,ppid=,command="]

    known: list[int] = []  # the compilers' pids, once they are listed

    def mine() -> list[str]:
        """Processes of this test: by its folder in the command, the launcher's children, compilers."""
        listed = subprocess.run(ps, capture_output=True, text=True).stdout.splitlines()
        return [
            line.strip()
            for line in listed
            if str(tmp_path) in line
            or int(line.split()[0]) in known
            or int(line.split()[1]) == run.pid
        ]

    try:
        until = time.monotonic() + 30
        while not (compilers.exists() and compilers.read_text()) and time.monotonic() < until:
            time.sleep(0.05)
        known.extend(map(int, compilers.read_text().split()))
        pids = [run.pid, *known]
        keepers = [int(line.split()[0]) for line in mine() if "mac-hold _keep" in line]
        before = mine()
        print("process list before the clean-up:", *before, sep="\n  ")
        assert run.poll() is None and keepers and len(_alive(pids)) == len(pids), before
    finally:
        _end([run], env | path, "mac-nightly-launcher")
    after = mine()
    print("process list after the clean-up:", *after, sep="\n  ")
    assert run.poll() is not None
    assert not _alive(pids + keepers), after
    assert not list((tmp_path / "mac-hold" / "holds").glob("*.hold"))


@pytest.mark.skipif(sys.platform == "win32", reason="a bash script for a Mac")
@pytest.mark.parametrize("compiler", [False, True], ids=["a whole run", "a run at its time limit"])
def test_a_nightly_mac_run_leaves_a_keeper_that_works_in_its_folder(tmp_path, compiler):
    """Another job took its hold from the night's checkout: its keeper is an orphan at work there."""
    env = _mac_hold(tmp_path, tmp_path / "bin")
    path = {"PATH": f"{tmp_path / 'bin'}:{os.environ['PATH']}"}
    folder, holds = tmp_path / "state" / "clone", tmp_path / "mac-hold"
    folder.mkdir(parents=True)

    def mac_hold(*args: str) -> str:
        done = subprocess.run(
            [env["MAC_HOLD_BIN"], *args],
            env=env | path,
            cwd=folder,
            start_new_session=True,  # a job of its own, not a part of the run's process group
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert done.returncode == 0, done.stdout + done.stderr
        return done.stdout.strip()

    def legacy_lock() -> int:
        call = ["lockf", "-k", "-t", "0", env["MAC_HOLD_LEGACY"], "true"]
        return subprocess.run(["/usr/bin/env", *call], env=path, capture_output=True).returncode

    held = mac_hold("hold", "shared", "another-job", "60")
    keeper = int((holds / "shared-keeper").read_text())
    try:
        done = _nightly(tmp_path, **env, **({"ENGINE": "slow"} if compiler else {}))
        assert ("time limit of 180 minutes reached" in done.stdout) == compiler, done.stdout
        assert "status=pass" in done.stdout or compiler, done.stdout + done.stderr
        assert _lives(keeper), "the run ended the other job's keeper"
        assert [hold.stem for hold in holds.glob("holds/*.hold")] == [held]
        assert legacy_lock() != 0, "the lock is free while the other job still has its hold"
    finally:
        mac_hold("release", held)
    until = time.monotonic() + 15
    while legacy_lock() and time.monotonic() < until:
        time.sleep(0.2)
    assert legacy_lock() == 0


@pytest.mark.skipif(sys.platform == "win32", reason="a bash script for a Mac")
def test_a_hold_until_its_owner_ends_has_no_expiry(tmp_path):
    """mac-hold drops it when its process has ended, not when the clock is past any other hold's end."""
    bin_dir, holds = tmp_path / "bin", tmp_path / "mac-hold" / "holds"
    env = _mac_hold(tmp_path, bin_dir) | {"PATH": f"{bin_dir}:{os.environ['PATH']}"}

    def mac_hold(*args: str) -> int:
        return subprocess.run([env["MAC_HOLD_BIN"], *args], env=env, capture_output=True).returncode

    owner = subprocess.Popen(["sleep", "60"])
    try:
        assert mac_hold("hold", "shared", "timed", "10", "--pid", str(owner.pid)) == 0
        assert mac_hold("hold", "shared", "owned", "owner", "--pid", str(owner.pid)) == 0
        assert mac_hold("hold", "shared", "nobody", "owner") == 2
        (bin_dir / "date").write_text("#!/bin/sh\necho 99999999999\n")
        (bin_dir / "date").chmod(0o755)
        mac_hold("wanted")
        assert [path.name.split("-")[0] for path in holds.glob("*.hold")] == ["owned"]
    finally:
        owner.kill()
        owner.wait()
    mac_hold("wanted")
    assert not list(holds.glob("*.hold"))


@pytest.mark.skipif(sys.platform == "win32", reason="a bash script for a Mac")
def test_mac_hold_state_is_the_accounts_not_the_job_home(tmp_path):
    """A job that exports its own HOME takes the hold where every other job sees it (tracker #2314)."""
    import pwd
    import shutil

    account_home = Path(pwd.getpwuid(os.getuid()).pw_dir)
    job_home = tmp_path / "job"
    job_home.mkdir()
    env = {
        key: value
        for key, value in os.environ.items()
        if not key.startswith("MAC_HOLD_") or key == "MAC_HOLD_BIN"
    }
    env["HOME"] = str(job_home)
    state = account_home / ".mac-hold"
    existed = state.exists()
    script = ROOT / "scripts" / "macos" / "mac-hold" / "mac-hold"
    try:
        subprocess.run(
            ["bash", str(script), "status"], env=env, capture_output=True, text=True, timeout=60
        )
        assert (state / "holds").is_dir()
        assert not (job_home / ".mac-hold").exists()
    finally:
        if not existed:
            shutil.rmtree(state, ignore_errors=True)
