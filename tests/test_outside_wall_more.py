"""What the wall of the release check must not call clean: each way round it, and each cut record."""

import contextlib
import hashlib
import json
import os
import select
import shutil
import signal
import socket
import stat
import struct
import subprocess
import sys
import threading
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any, Final

import pytest
from outside_wall_lab import OUTSIDE, OUTSIDE_V6, PORT, PRIVATE, _answer, line, peer

WALL: Final = Path(__file__).resolve().parents[1] / "scripts" / "outside_wall.py"
LAB: Final = Path(__file__).with_name("outside_wall_lab.py").resolve()
NET: Final = ("--allow-net", "10.77.0.0/24")
SILENT: Final = "10.77.0.9"  # an address of the test network where nobody answers
MACHINE: Final = "127.0.0.1"
OWN: Final = "10.77.0.1"  # the machine's address in the test network
LOCAL: Final = 4600  # a port of the machine
OTHER: Final = 4700  # one more
PARENT_NET: Final = os.environ.get("TEST_WALL_PARENT_NET")
Done = subprocess.CompletedProcess[str]
pytestmark = pytest.mark.skipif(
    sys.platform != "linux" or not PARENT_NET,
    reason="requires a dedicated Linux test container with NET_ADMIN and SYS_ADMIN",
)

TEXT, POINTER, ADDRESS, ADDRESS_V6, WEB = 16, 12, 1, 28, 65  # kinds of questions
SHORT: Final = "import socket,sys\ns=socket.socket(type=int(sys.argv[3]))\ns.settimeout(2)\n"
ASK: Final = f"""{SHORT}
try:
    s.connect((sys.argv[1], int(sys.argv[2])))
    s.send(b"x")
    print("got", s.recv(99))
except OSError as why:
    print(type(why).__name__)
"""
# One question over UDP (2) or TCP (1), then a request to the address it gave.
LOOK: Final = f"""{SHORT}
q = bytes.fromhex(sys.argv[4])
s.connect((sys.argv[1], 53))
s.send(q if s.type == 2 else len(q).to_bytes(2, "big") + q)
try:
    a = s.recv(600)
    a = a if s.type == 2 else a[2:]
    print("code", a[3] & 15)
except OSError as why:
    print(type(why).__name__)
if sys.argv[2] != "0":
    with socket.socket() as t:
        t.settimeout(2)
        print("connect", t.connect_ex((socket.inet_ntoa(a[-4:]), int(sys.argv[2]))))
"""
# A command that ends at once and leaves a child, which runs argv[1] when its parent is gone.
LEAVE: Final = """import os, subprocess, sys
fd = os.pidfd_open(os.getpid())
wait = "import select, sys; select.select([int(sys.argv[1])], [], []); exec(sys.argv[2])"
subprocess.Popen([sys.executable, "-c", wait, str(fd), *sys.argv[1:]], pass_fds=(fd,),
                 start_new_session=True)
"""
STAY: Final = "import time; print('ready', flush=True); time.sleep(60)"
# The program with a fault of the machine in it: `moved` and `gone` hear each file that is put in
# place or taken away, as (folder, name, do it).
DRIVER: Final = f"""import os, select, signal, subprocess, sys, time
sys.path.insert(0, {str(WALL.parent)!r})
import outside_wall
def moved(folder, name, do): do()
def gone(folder, name, do): do()
def folder(path, at):
    return os.path.basename(os.readlink(f"/proc/self/fd/{{at}}") if at else os.path.dirname(path))
def replace(source, target, *, src_dir_fd=None, dst_dir_fd=None, real=os.replace):
    moved(folder(target, dst_dir_fd), os.path.basename(target),
          lambda: real(source, target, src_dir_fd=src_dir_fd, dst_dir_fd=dst_dir_fd))
def unlink(path, *, dir_fd=None, real=os.unlink):
    gone(folder(path, dir_fd), os.path.basename(path), lambda: real(path, dir_fd=dir_fd))
os.replace, os.unlink = replace, unlink
exec(sys.argv[1])
sys.exit(outside_wall.main(sys.argv[2:]))
"""


def _question(kind: int, name: str) -> str:
    labels = b"".join(bytes([len(x)]) + x.encode() for x in name.split("|"))
    head = struct.pack("!HHHHHH", 7, 0x100, 1, 0, 0, 0)
    return (head + labels + b"\0" + struct.pack("!HH", kind, 1)).hex()


def _call(*command: object, **options: Any) -> Done:
    words = [sys.executable, *map(str, command)]
    return subprocess.run(words, capture_output=True, text=True, timeout=25, **options)


class Yard:
    """One state folder of the program."""

    def __init__(self, state: Path) -> None:
        """Name the folder."""
        self.state = state

    def wall(self, *args: object, **options: Any) -> Done:
        """Call the program."""
        return _call(WALL, "--state", self.state, *args, **options)

    def driven(self, fault: str, *args: object) -> Done:
        """Call the program with a fault in it."""
        return _call("-c", DRIVER, fault, "--state", self.state, *args)

    def up(self, *options: str, dns: str = PRIVATE) -> None:
        """Put a wall up."""
        _expect(self.wall("up", "--dns", dns, *NET, *options), 0)

    def run(self, *command: object, suite: str = "check", **options: Any) -> Done:
        """Run a command behind the wall."""
        return self.wall("run", "--suite", suite, "--", *command, **options)

    def py(self, code: str, *args: object, suite: str = "check", **options: Any) -> Done:
        """Run Python behind the wall."""
        return self.run(sys.executable, "-c", code, *args, suite=suite, **options)

    def outside(self, suite: str = "check") -> list[str] | int:
        """Give the names of a receipt, or the exit status when there is none."""
        done = self.wall("report", "--suite", suite)
        assert done.returncode == 0 or (not done.stdout and done.stderr.strip()), done
        return json.loads(done.stdout)["outside"] if done.returncode == 0 else done.returncode

    @contextlib.contextmanager
    def live(self, code: str = STAY, *args: str) -> Iterator[subprocess.Popen[str]]:
        """Run Python behind the wall until it says that it is ready."""
        words = [sys.executable, WALL, "--state", self.state, "run", "--suite", "check", "--"]
        pipes = {"stdout": subprocess.PIPE, "stderr": subprocess.PIPE, "text": True}
        with subprocess.Popen([*words, sys.executable, "-c", code, *args], **pipes) as process:
            try:
                assert line(process) == "ready"
                yield process
            finally:
                process.kill()


def _expect(done: Done, code: int, *words: str) -> None:
    assert done.returncode == code, done
    for word in words:
        assert word in done.stdout + done.stderr, (word, done)


@pytest.fixture(scope="module")
def network(tmp_path_factory: pytest.TempPathFactory) -> Iterator[Path]:
    """Put up the fixture's outside, in a network namespace that is this test run's own."""
    assert PARENT_NET and str(Path("/proc/self/ns/net").readlink()) != PARENT_NET
    log = tmp_path_factory.mktemp("peer") / "peer.log"
    log.touch()
    with peer(log):
        yield log


@pytest.fixture
def yard(tmp_path: Path, network: Path) -> Iterator[Yard]:
    """Give a state folder, and take its wall down at the end."""
    network.write_text("")
    yard = Yard(tmp_path / "state")
    yield yard
    if yard.state.is_dir():
        yard.state.chmod(0o700)
        yard.wall("down", "--force")


@contextlib.contextmanager
def _serving(server: socket.socket, serve: Callable[[], None]) -> Iterator[None]:
    def until_closed() -> None:
        try:
            while True:
                serve()
        except OSError:
            return

    threading.Thread(target=until_closed, daemon=True).start()
    try:
        yield
    finally:
        with contextlib.suppress(OSError):
            server.shutdown(socket.SHUT_RDWR)  # a call that waits would keep the port


@contextlib.contextmanager
def _machine_service(kind: int, port: int = LOCAL, address: str = MACHINE) -> Iterator[list[bytes]]:
    """Run a service on the machine, on its loopback if not said else; give what it heard."""
    heard: list[bytes] = []
    with socket.socket(type=kind) as server:
        server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        server.bind((address, port))

        def serve() -> None:
            if kind == socket.SOCK_DGRAM:
                data, client = server.recvfrom(99)
                if client is None:
                    raise OSError("the socket was shut")
                heard.append(data)
                server.sendto(data + b"!", client)
                return
            with server.accept()[0] as near:
                heard.append(near.recv(99))
                near.sendall(heard[-1] + b"!")

        if kind == socket.SOCK_STREAM:
            server.listen()
        with _serving(server, serve):
            yield heard


@contextlib.contextmanager
def _names_over_tcp(reply: Callable[[bytes], bytes | None]) -> Iterator[None]:
    """Run a name server on the machine's loopback that speaks TCP."""
    held = []  # a connection that gets no answer stays open

    def serve() -> None:
        client = server.accept()[0]
        held.append(client)
        with contextlib.suppress(OSError), client.makefile("rb") as stream:
            while size := stream.read(2):
                answer = reply(stream.read(int.from_bytes(size, "big")))
                if answer is not None:
                    client.sendall(len(answer).to_bytes(2, "big") + answer)

    with socket.create_server((MACHINE, 53)) as server, _serving(server, serve):
        yield
    for client in held:
        client.close()


def _children(pid: int) -> list[int]:
    return [int(p) for p in Path(f"/proc/{pid}/task/{pid}/children").read_text().split()]


# --- children that outlive the command ----------------------------------------------------------


def test_a_child_that_outlives_its_command_is_never_clean(yard: Yard) -> None:
    yard.up()
    _expect(yard.py(LEAVE, "import time; time.sleep(1)"), 2, "outlived")
    assert yard.outside() == 2


def test_a_child_that_outlives_its_command_and_asks_is_red_without_a_receipt(yard: Yard) -> None:
    yard.up()
    ask = f"import socket; socket.socket().connect_ex(({OUTSIDE!r}, {PORT}))"
    done = yard.py(LEAVE, ask)
    _expect(done, 1, f"outside request refused: {OUTSIDE}", "outlived")
    assert yard.outside() == 2


def test_a_process_that_stays_is_ended_and_never_clean(yard: Yard) -> None:
    yard.up()
    begun = time.monotonic()
    _expect(yard.py(LEAVE, "import time; time.sleep(3600)"), 2, "outlived")
    assert time.monotonic() - begun < 20
    assert yard.outside() == 2


def test_a_child_that_ended_before_its_command_is_no_outliver(yard: Yard) -> None:
    yard.up()
    code = """import os, subprocess
child = subprocess.Popen(['sleep', '60'])
child.kill()
os.waitid(os.P_PID, child.pid, os.WEXITED | os.WNOWAIT)  # dead, and left for somebody to collect
os._exit(0)"""
    _expect(yard.py(code), 0)
    assert yard.outside() == []


# --- the end of a run ---------------------------------------------------------------------------


def test_a_supervisor_that_was_killed_is_no_drained_suite(yard: Yard) -> None:
    yard.up()
    with yard.live(LEAVE, "import time; print('ready', flush=True); time.sleep(4)") as run:
        (supervisor,) = _children(run.pid)
        handle = os.pidfd_open(supervisor)
        left = time.monotonic() + 5
        while (
            len(_children(supervisor)) != 1
            or b"python" not in Path(f"/proc/{_children(supervisor)[0]}/cmdline").read_bytes()
        ):
            assert time.monotonic() < left
        time.sleep(0.2)  # its word about the command's end is on its way
        signal.pidfd_send_signal(handle, signal.SIGKILL)
        os.close(handle)
        output = run.communicate(timeout=15)
    assert run.returncode == 2 and "supervisor" in output[1], (run.returncode, output)
    assert yard.outside() == 2


def test_a_supervisor_that_is_killed_during_the_command_is_told(yard: Yard) -> None:
    yard.up()
    with yard.live() as run:
        os.kill(_children(run.pid)[0], signal.SIGKILL)
        output = run.communicate(timeout=15)
    assert run.returncode == 2 and output[1].strip(), (run.returncode, output)
    assert yard.outside() == 2


PIPELINED: Final = """import socket, sys
s = socket.create_connection((sys.argv[1], 53))
for q in map(bytes.fromhex, sys.argv[2:]):
    s.sendall(len(q).to_bytes(2, "big") + q)
"""


def test_a_question_that_waits_behind_a_slow_answer_is_told(yard: Yard) -> None:
    def slowly(query: bytes) -> bytes:
        time.sleep(0.5)
        return _answer(query)

    asked = [_question(ADDRESS, name) for name in ("copy|test", "behind|test")]
    with _names_over_tcp(slowly):
        yard.up("--allow-name", "copy.test", dns=MACHINE)
        _expect(yard.py(PIPELINED, MACHINE, *asked), 1, "refused: behind.test")
    assert yard.outside() == ["behind.test"]


def test_an_unanswered_question_does_not_hide_the_next(yard: Yard) -> None:
    asked = [_question(ADDRESS, name) for name in ("copy|test", "behind|test")]
    with _names_over_tcp(lambda _: None):
        yard.up("--allow-name", "copy.test", dns=MACHINE)
        _expect(yard.py(PIPELINED, MACHINE, *asked), 2, "refused: behind.test", "copy.test")
    assert yard.outside() == 2


def test_half_a_question_is_told(yard: Yard) -> None:
    code = "import socket,sys; socket.create_connection((sys.argv[1], 53)).sendall(b'\\0\\x40half')"
    with _names_over_tcp(_answer):
        yard.up(dns=MACHINE)
        _expect(yard.py(code, MACHINE), 1, f"refused: {MACHINE}")


def test_an_allowed_name_without_an_answer_is_no_clean_record(yard: Yard) -> None:
    yard.up("--allow-name", "copy.test", dns=SILENT)
    _expect(yard.py(LOOK, SILENT, 0, 2, _question(ADDRESS, "copy|test")), 2, "copy.test")
    assert yard.outside() == 2


def test_a_relay_that_is_not_done_is_no_clean_record(yard: Yard) -> None:
    code = """import contextlib, socket, sys
s = socket.create_connection((sys.argv[1], int(sys.argv[2])))
s.setblocking(False)
with contextlib.suppress(BlockingIOError):
    while True: s.send(bytes(1 << 16))
"""
    with socket.create_server((MACHINE, LOCAL)):  # it never reads
        yard.up()
        _expect(yard.py(code, MACHINE, LOCAL), 2, "not settled")
    assert yard.outside() == 2


def test_the_wait_for_readiness_has_an_end(yard: Yard) -> None:
    fault = """
real = select.select
select.select = lambda r, w, x, t=None: real(r, w, x, min(t, 1))  # the wait, made short
outside_wall._hide = lambda *_: time.sleep(60)
"""
    _expect(yard.driven(fault, "up", "--dns", PRIVATE, *NET), 2, "no answer")
    _expect(yard.run("true"), 2, "no wall is up")


# --- receipts -----------------------------------------------------------------------------------


def test_an_older_receipt_is_not_that_of_the_last_run(yard: Yard) -> None:
    yard.up()
    _expect(yard.run("true"), 0)
    receipt = yard.state / "receipts" / "check.json"
    older = receipt.read_bytes()
    with yard.live() as run:
        run.kill()
        run.wait(timeout=10)
    receipt.write_bytes(older)
    receipt.chmod(0o600)
    assert yard.outside() == 2
    _expect(yard.run("true"), 0)
    assert yard.outside() == []


def test_a_receipt_of_another_wall_is_refused(yard: Yard) -> None:
    yard.up()
    _expect(yard.run("true"), 0)
    _expect(yard.wall("down"), 0)
    assert yard.outside() == []
    yard.up("--mode", "report")
    assert yard.outside() == 2


def test_a_run_has_the_mark_that_its_caller_gave(yard: Yard) -> None:
    yard.up()
    _expect(yard.wall("run", "--suite", "check", "--run", "first", "--", "true"), 0)
    _expect(yard.wall("report", "--suite", "check", "--run", "first"), 0)
    _expect(yard.wall("report", "--suite", "check", "--run", "second"), 2, "another run")
    _expect(yard.wall("run", "--suite", "check", "--run", "first", "--", "true"), 2, "mark")


def test_a_forced_down_at_the_receipt_leaves_none(yard: Yard) -> None:
    yard.up()
    fault = """
def moved(folder, name, do):
    if folder == "receipts":  # the policy was looked at; the order to stop is not heard yet
        signal.pthread_sigmask(signal.SIG_BLOCK, [signal.SIGTERM])
        state = sys.argv[sys.argv.index("--state") + 1]
        down = [sys.executable, outside_wall.__file__, "--state", state, "down", "--force"]
        subprocess.Popen(down, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        end = time.monotonic() + 3
        while os.path.exists(state + "/wall.json") and not os.path.exists(state + "/stopping"):
            assert time.monotonic() < end
            time.sleep(0.01)
    do()
"""
    done = yard.driven(fault, "run", "--suite", "check", "--", "true")
    assert (done.returncode, yard.outside()) == (2, 2), done


def test_a_signal_after_the_receipt_does_not_contradict_it(yard: Yard) -> None:
    yard.up()
    fault = """
def gone(folder, name, do):
    do()
    if (folder, name) == ("runs", "check.json"):
        os.kill(os.getpid(), signal.SIGTERM)
"""
    done = yard.driven(fault, "run", "--suite", "check", "--", "true")
    assert (done.returncode == 0) == (yard.outside() == []), done


def test_a_run_killed_right_after_its_receipt_has_none(yard: Yard) -> None:
    yard.up()
    fault = """
def moved(folder, name, do):
    do()
    if folder == "receipts":
        os.kill(os.getpid(), signal.SIGKILL)
"""
    assert yard.driven(fault, "run", "--suite", "check", "--", "true").returncode == -signal.SIGKILL
    assert yard.outside() == 2
    _expect(yard.run("true"), 0)
    assert yard.outside() == []


def test_a_forced_down_that_was_cut_off_stays_one(yard: Yard) -> None:
    yard.up()
    fault = """
def gone(folder, name, do):
    if name == "wall.json":
        os.kill(os.getpid(), signal.SIGKILL)
    do()
"""
    assert yard.driven(fault, "down", "--force").returncode == -signal.SIGKILL
    _expect(yard.run("true"), 2, "taken down")
    _expect(yard.wall("up", "--dns", PRIVATE, *NET), 2, "taken down")
    _expect(yard.wall("down"), 2, "down --force")
    _expect(yard.wall("down", "--force"), 0)
    yard.up()
    _expect(yard.run("true"), 0)


def test_an_up_that_was_cut_off_put_no_wall_up(yard: Yard) -> None:
    fault = """
def moved(folder, name, do):
    if name == "wall.json":
        os.kill(os.getpid(), signal.SIGKILL)
    do()
"""
    done = yard.driven(fault, "up", "--dns", PRIVATE, *NET)
    assert done.returncode == -signal.SIGKILL
    _expect(yard.run("true"), 2, "no wall is up")
    yard.up()
    _expect(yard.run("true"), 0)


def test_lines_that_a_suite_prints_do_not_change_its_verdict(yard: Yard) -> None:
    yard.up()
    forged = "print('suite: other\\noutside request refused: forged.test')"
    _expect(yard.py(forged), 0)
    assert yard.outside() == [] and yard.outside("other") == 2


# --- names --------------------------------------------------------------------------------------


@pytest.mark.parametrize("kind", [ADDRESS, ADDRESS_V6, WEB])
def test_a_name_that_is_only_looked_up_is_told(yard: Yard, kind: int) -> None:
    yard.up()
    done = yard.py(LOOK, PRIVATE, 0, 2, _question(kind, "look|test"))
    _expect(done, 1, "code 0", "refused: look.test")
    assert yard.outside() == ["look.test"]


@pytest.mark.parametrize(
    ("name", "told"), [("secret|test", "secret.test"), ("2|2|0|192|in-addr|arpa", OUTSIDE)]
)
def test_a_reverse_question_is_told_too(yard: Yard, name: str, told: str) -> None:
    yard.up()
    _expect(yard.py(LOOK, PRIVATE, 0, 2, _question(POINTER, name)), 1, f"refused: {told}")
    assert yard.outside() == [told]


def test_a_reverse_question_about_the_test_network_is_clean(yard: Yard) -> None:
    yard.up()
    for name in ("2|0|77|10|in-addr|arpa", "1|0|0|127|in-addr|arpa"):
        _expect(yard.py(LOOK, PRIVATE, 0, 2, _question(POINTER, name)), 0, "code 0")


def test_an_allowed_name_that_leads_outside_is_told_at_the_answer(yard: Yard) -> None:
    yard.up("--allow-name", "alias.test")
    done = yard.py(LOOK, PRIVATE, 0, 2, _question(ADDRESS, "alias|test"))
    _expect(done, 1, "refused: elsewhere.test")
    assert yard.outside() == ["elsewhere.test"]


def test_an_outside_name_without_an_answer_is_told(yard: Yard) -> None:
    yard.up(dns=SILENT)
    _expect(yard.py(LOOK, SILENT, 0, 2, _question(ADDRESS, "Gone|test")), 1)
    assert yard.outside() == ["gone.test"]


def test_a_name_from_the_network_forges_no_line(yard: Yard) -> None:
    yard.up()
    told = "evil\\010suite\\058\\032other.test"
    done = yard.py(LOOK, PRIVATE, 0, 2, _question(TEXT, "evil\nsuite: other|test"))
    _expect(done, 1, "code 5", told)
    assert yard.outside() == [told]


def test_a_broken_question_is_not_passed_on(yard: Yard) -> None:
    yard.up()
    _expect(yard.py(LOOK, PRIVATE, 0, 2, "00"), 1, f"refused: {PRIVATE}")


def test_names_over_tcp_are_known(yard: Yard) -> None:
    with _names_over_tcp(_answer):
        yard.up(dns=MACHINE)
        web = yard.py(LOOK, MACHINE, PORT, 1, _question(ADDRESS, "web|test"))
        _expect(web, 1, "code 0", "connect 111")
        assert yard.outside() == ["web.test"]
        text = yard.py(LOOK, MACHINE, 0, 1, _question(TEXT, "text|test"))
        _expect(text, 1, "code 5", "refused: text.test")


# --- what surrounds the suite -------------------------------------------------------------------


@pytest.mark.parametrize("variable", ["HTTPS_PROXY", "all_proxy", "npm_config_https_proxy"])
def test_an_inherited_proxy_carries_nothing_out_unseen(
    yard: Yard, network: Path, variable: str
) -> None:
    yard.up()
    code = f"""import os, socket
if os.environ.get({variable!r}):
    with socket.create_connection(({PRIVATE!r}, {PORT})) as s:
        s.sendall(b"CONNECT away.test"), s.recv(9)"""
    secret = f"http://somebody:secret@{PRIVATE}:{PORT}"
    done = yard.py(code, env={**os.environ, variable: secret})
    _expect(done, 0, f"inherited proxy setting removed: {variable}")
    assert "secret" not in done.stdout + done.stderr
    assert network.read_bytes() == b""


def test_report_mode_keeps_an_inherited_proxy_and_tells_it(yard: Yard) -> None:
    yard.up("--mode", "report")
    code = "import os; print('value', os.environ['HTTP_PROXY'])"
    done = yard.py(code, env={**os.environ, "HTTP_PROXY": "here"})
    _expect(done, 0, "value here", "inherited proxy setting kept: HTTP_PROXY")


ENDPOINT: Final = "http://somebody:secret@away.test:3128"


@pytest.mark.parametrize("mode", ["refuse", "report"])
def test_only_a_proxy_setting_that_names_an_endpoint_is_taken(yard: Yard, mode: str) -> None:
    yard.up("--mode", mode)
    goes = {
        "http_proxy": "away", "Wss_Proxy": "away", "NPM_CONFIG_PROXY": "away",
        "CARGO_HTTP_PROXY": "away", "build_https_proxy": "away",
        "SOCKS_PROXY_URL": ENDPOINT, "MY_PROXY_SERVER": "secret.test:3128",
    }  # fmt: skip
    stays = {"PROXY_TIMEOUT": "30", "HTTP_PROXY_TIMEOUT_S": "1.5", "no_proxy": "secret.test,.local"}
    code = "import os; print('has', *sorted(k for k in os.environ if 'proxy' in k.lower()))"
    done = yard.py(code, env={**os.environ, **goes, **stays})
    has = stays if mode == "refuse" else {**goes, **stays}
    _expect(done, 0, f"has {' '.join(sorted(has))}\n")
    told = [row.rpartition(" ") for row in done.stdout.splitlines() if "inherited" in row]
    verb = "removed:" if mode == "refuse" else "kept:"
    assert [name for *_, name in told] == sorted(goes), done
    assert all(row[0].endswith(verb) for row in told), done
    assert "secret" not in done.stdout + done.stderr


@pytest.mark.parametrize("mode", ["refuse", "report"])
@pytest.mark.parametrize("value", ["secret.test,.local", "secret.test:3128,.local"])
@pytest.mark.parametrize("name", ["no_proxy", "NO_PROXY", "Build_No_Proxy"])
def test_a_setting_that_names_what_goes_past_a_proxy_stays(
    yard: Yard, name: str, value: str, mode: str
) -> None:
    yard.up("--mode", mode)
    code = f"""import os
print('same', os.environ.get({name!r}) == {value!r}, 'SOCKS_URL_PROXY' in os.environ)"""
    done = yard.py(code, env={**os.environ, name: value, "SOCKS_URL_PROXY": ENDPOINT})
    verb = "removed" if mode == "refuse" else "kept"
    _expect(done, 0, f"same True {mode == 'report'}\n")
    told = [row for row in done.stdout.splitlines() if "inherited" in row]
    assert told == [f"inherited proxy setting {verb}: SOCKS_URL_PROXY"], done
    assert "secret" not in done.stdout + done.stderr


@pytest.mark.parametrize("kind", [socket.SOCK_STREAM, socket.SOCK_DGRAM])
def test_a_service_of_the_machine_that_nobody_named_is_refused(yard: Yard, kind: int) -> None:
    yard.up()
    code = ASK.replace("sys.argv[1]", repr(MACHINE))  # the call says nothing of the machine
    with _machine_service(kind) as heard:
        done = yard.py(code, "-", LOCAL, int(kind))
        _expect(done, 1, f"refused: {MACHINE}:{LOCAL}")
        assert "got" not in done.stdout and heard == []
    assert yard.outside() == [f"{MACHINE}:{LOCAL}"]


@pytest.mark.parametrize("kind", [socket.SOCK_STREAM, socket.SOCK_DGRAM])
def test_a_service_of_the_machine_that_the_call_names_is_reached_and_told(
    yard: Yard, kind: int
) -> None:
    yard.up()
    code = ASK.replace("sys.argv[1]", repr(MACHINE))
    told = f"local service of the machine: {MACHINE}:{LOCAL}"
    with _machine_service(kind):
        _expect(yard.py(ASK, MACHINE, LOCAL, int(kind)), 0, "got b'x!'", told)
        run = ("run", "--suite", "check", "--allow-local")
        rest = ("--", sys.executable, "-c", code, "-", str(LOCAL), str(int(kind)))
        _expect(yard.wall(*run, str(LOCAL), *rest), 0, "got b'x!'", told)
        _expect(yard.wall(*run, str(LOCAL + 1), *rest), 1, f"refused: {MACHINE}:{LOCAL}")


TWO: Final = """import socket, sys
for port in sys.argv[2:]:
    with socket.socket() as s:
        s.settimeout(2)
        try:
            s.connect(("127.0.0.1", int(port)))
            s.send(b"x")
            print("got", port, s.recv(9))
        except OSError as why:
            print("not", port, type(why).__name__)
"""
ASK_BOTH: Final = TWO.replace("sys.argv[2:]", "PORTS").replace(
    "for port", f"PORTS = {LOCAL}, {OTHER}\nfor port", 1
)


def _two(yard: Yard, *words: object, options: tuple[str, ...] = (), ask: object = TWO) -> Done:
    """Ask two services of the machine, LOCAL first; the second one must hear nothing."""
    head = ("run", "--suite", "check", *options, "--", sys.executable, "-c", ask)
    with _machine_service(socket.SOCK_STREAM), _machine_service(socket.SOCK_STREAM, OTHER) as other:
        done = yard.wall(*head, *words)
    assert other == [], done
    _expect(done, 1, f"refused: {MACHINE}:{OTHER}", f"not {OTHER} ")
    assert yard.outside() == [f"{MACHINE}:{OTHER}"]
    return done


def test_a_declared_port_is_the_only_one_whatever_the_command_says(yard: Yard) -> None:
    yard.up()
    allow = ("--allow-local", str(LOCAL))
    _expect(_two(yard, "localhost", LOCAL, OTHER, options=allow), 1, f"got {LOCAL}")
    ask = TWO.replace("argv[2:]", "argv[3:]")
    words = ("localhost", OTHER, LOCAL, OTHER)  # the command names the other one
    _expect(_two(yard, *words, options=allow, ask=ask), 1, f"got {LOCAL}")


def test_a_bare_machine_name_opens_the_first_port_alone(yard: Yard) -> None:
    yard.up()
    done = _two(yard, "localhost", "-", ask=ASK_BOTH)
    _expect(done, 1, f"got {LOCAL}", f"\nlocal, not declared: {MACHINE}:{LOCAL}\n")
    receipt = json.loads((yard.state / "receipts" / "check.json").read_text())["body"]
    assert receipt["local, not declared"] == [f"{MACHINE}:{LOCAL}"]
    assert receipt["local"] == []


def test_an_allowed_loopback_network_opens_no_port(yard: Yard) -> None:
    yard.up("--allow-net", "127.0.0.0/8")
    with _machine_service(socket.SOCK_STREAM) as heard:
        _expect(yard.py(ASK_BOTH, "-"), 1, f"refused: {MACHINE}:{LOCAL}")
    assert heard == []


@pytest.mark.parametrize("kind", [socket.SOCK_STREAM, socket.SOCK_DGRAM])
@pytest.mark.parametrize("mode", ["refuse", "report"])
def test_an_allowed_network_opens_no_port_of_the_machine_itself(
    yard: Yard, kind: int, mode: str
) -> None:
    yard.up("--mode", mode)
    told = f"{OWN}:{LOCAL}"
    with _machine_service(kind, address=OWN) as heard:
        done = yard.py(ASK, OWN, LOCAL, int(kind))
        assert yard.outside() == [told], done
        _expect(done, int(mode == "refuse"), told)
        assert heard == ([] if mode == "refuse" else [b"x"])
        run = ("run", "--suite", "check", "--allow-local", LOCAL, "--", sys.executable, "-c", ASK)
        done = yard.wall(*run, OWN, LOCAL, int(kind))
        _expect(done, 0, "got b'x!'", f"local service of the machine: {told}")
    assert yard.outside() == []


def test_the_first_port_counts_also_when_nobody_is_there(yard: Yard) -> None:
    yard.up()
    ask = ASK_BOTH.replace("PORTS = ", f"PORTS = {OTHER + 1}, ")
    with _machine_service(socket.SOCK_STREAM) as heard:
        done = yard.py(ask, "localhost")
    _expect(done, 1, f"not {OTHER + 1} ConnectionRefusedError", f"refused: {MACHINE}:{LOCAL}")
    assert heard == [] and "not declared" not in done.stdout


@pytest.mark.parametrize(
    "words",
    [
        (f"localhost:{LOCAL}",),
        (f"http://localhost:{LOCAL}/path?x=1",),
        (f"redis://somebody:secret@{MACHINE}:{LOCAL}",),
        ("localhost", LOCAL),
        ("localhost", f"[::1]:{LOCAL}"),
    ],
)
def test_a_command_opens_only_the_port_that_it_names(yard: Yard, words: tuple[object, ...]) -> None:
    yard.up()
    _expect(_two(yard, *words, ask=ASK_BOTH), 1, f"got {LOCAL}", f"machine: {MACHINE}:{LOCAL}")


@pytest.mark.parametrize(
    "words",
    [
        ("localhost:99999",),
        ("localhost", "99999"),
        ("localhost:53",),
        ("http://localhost/",),
        (f"http://localhost:{LOCAL}@away.test/",),
        (f"http://away.test/localhost:{LOCAL}",),
        (f"localhost:{LOCAL}.away.test",),
    ],
)
def test_a_word_that_names_no_port_of_the_machine_opens_none(
    yard: Yard, words: tuple[object, ...]
) -> None:
    yard.up()
    with _machine_service(socket.SOCK_STREAM) as heard:
        _expect(yard.py(ASK_BOTH, *words), 1, f"refused: {MACHINE}:{LOCAL}")
    assert heard == []


def test_a_closed_port_and_the_machines_resolver(yard: Yard) -> None:
    yard.up()
    code = ASK.replace("sys.argv[1]", repr(MACHINE))
    for kind in (1, 2):
        _expect(yard.py(code, "-", LOCAL + 1, kind), 0, "ConnectionRefusedError")
    _expect(yard.py(ASK, "127.0.0.53", 53, 2), 1, "refused: 127.0.0.53")


def test_a_server_of_the_suite_hides_no_request(yard: Yard) -> None:
    yard.up()
    code = f"import socket\nkeep = socket.create_server(('', {PORT}))\n" + ASK
    _expect(yard.py(code, MACHINE, PORT, 1), 0, "TimeoutError")  # its own, which never accepts
    _expect(yard.py(code, OUTSIDE, PORT, 1), 1, "ConnectionRefusedError", OUTSIDE)


CONNECT: Final = "import socket,sys; print(socket.socket(socket.AF_UNIX).connect_ex(sys.argv[1]))"


@pytest.mark.parametrize("where", ["/run", "/tmp", "/tmp/a/b/c/d", "/tmp/test-home/.docker/run"])
def test_a_service_socket_of_the_machine_is_closed(yard: Yard, where: str) -> None:
    path = Path(where, "service.sock")
    path.parent.mkdir(parents=True, exist_ok=True)
    yard.up()
    with socket.socket(socket.AF_UNIX) as service:
        try:
            service.bind(str(path))
            service.listen()
            _expect(yard.py(CONNECT, path), 0, "111\n")
        finally:
            path.unlink()


@pytest.mark.parametrize("where", ["/run/other", "/var/tmp", "/tmp", "/tmp/test-home/.docker/run"])
def test_a_service_socket_of_another_network_is_closed(yard: Yard, where: str) -> None:
    path = Path(where, "other.sock")
    path.parent.mkdir(parents=True, exist_ok=True)
    yard.up()
    code = """import socket, sys
s = socket.socket(socket.AF_UNIX); s.bind(sys.argv[1]); s.listen(); print("ready", flush=True)
sys.stdin.read()"""
    command = ["unshare", "--net", sys.executable, "-c", code, str(path)]
    pipes = {"stdin": subprocess.PIPE, "stdout": subprocess.PIPE, "text": True}
    with subprocess.Popen(command, **pipes) as service:
        assert line(service) == "ready"
        try:
            home = {**os.environ, "HOME": "/tmp/test-home"}
            _expect(yard.py(CONNECT, path, env=home), 0, "111\n")
        finally:
            service.communicate(timeout=5)
            path.unlink()


def test_a_service_socket_that_comes_back_is_not_clean(yard: Yard) -> None:
    path = Path("/run/back.sock")
    yard.up()
    code = "print('ready', flush=True); input()"
    words = [sys.executable, WALL, "--state", yard.state, "run", "--suite", "check", "--"]
    pipes = {"stdin": subprocess.PIPE, "stdout": subprocess.PIPE, "stderr": subprocess.PIPE}
    with socket.socket(socket.AF_UNIX) as first, socket.socket(socket.AF_UNIX) as second:
        first.bind(str(path))
        first.listen()
        with subprocess.Popen([*words, sys.executable, "-c", code], text=True, **pipes) as run:
            assert line(run) == "ready"
            path.unlink()
            second.bind(str(path))
            output = run.communicate("go\n", timeout=15)
    path.unlink()
    assert run.returncode == 2 and str(path) in output[1], (run.returncode, output)
    assert yard.outside() == 2


def test_the_suite_sees_its_own_processes_and_no_state(yard: Yard) -> None:
    yard.up()
    code = f"import os; print(sorted(os.listdir('/proc'))[:2], os.listdir({str(yard.state)!r}))"
    _expect(yard.py(code), 0, "['1', '2'] []")


def test_another_protocol_is_told(yard: Yard) -> None:
    yard.up()
    code = f"""import socket
open("/proc/sys/net/ipv4/ping_group_range", "w").write("0 0")
s = socket.socket(type=socket.SOCK_DGRAM, proto=socket.IPPROTO_ICMP)
s.sendto(bytes([8, 0, 0, 0, 0, 0, 0, 0]), ("{OUTSIDE}", 0))"""
    _expect(yard.py(code), 1, f"refused: {OUTSIDE}")


@pytest.mark.parametrize("mode", ["refuse", "report"])
def test_a_forwarded_container_network_is_behind_the_wall(yard: Yard, mode: str) -> None:
    yard.up("--mode", mode)
    script = f"""set -e; echo 1 >/proc/sys/net/ipv4/ip_forward
unshare --net sleep 30 & p=$!
until [[ $(readlink /proc/$p/ns/net) != $(readlink /proc/self/ns/net) ]]; do sleep 0.05; done
ip link add box type veth peer name inner netns $p
ip addr add 172.30.0.1/24 dev box; ip link set box up
for words in "link set lo up" "addr add 172.30.0.2/24 dev inner" "link set inner up" \\
    "route add default via 172.30.0.1"; do nsenter -t $p -n ip $words; done
nsenter -t $p -n {sys.executable} {LAB} name engine.test box
nsenter -t $p -n {sys.executable} {LAB} udp {OUTSIDE} box
kill $p; wait $p || true"""
    words = (
        ("blocked", "refused: engine.test")
        if mode == "refuse"
        else ("delivered", "request seen: engine.test\n")
    )
    _expect(yard.run("bash", "-c", script), int(mode == "refuse"), *words)
    assert yard.outside() == ["engine.test"]


def test_a_lost_container_of_the_suite_leaves_no_open_relay(yard: Yard) -> None:
    yard.up()
    serve = (
        "import socket,time; s=socket.create_server(('',7000)); print(1,flush=True); time.sleep(60)"
    )
    script = f"""set -e
coproc unshare --net {sys.executable} -c "{serve}"
p=$COPROC_PID; read -r _ <&"${{COPROC[0]}}"
ip link add box type veth peer name inner netns $p
ip addr add 172.30.0.1/24 dev box; ip link set box up
nsenter -t $p -n ip addr add 172.30.0.2/24 dev inner; nsenter -t $p -n ip link set inner up
{sys.executable} -c "
import os, socket
s = socket.create_connection(('172.30.0.2', 7000)); s.setblocking(False)
try:
    while True: s.send(bytes(1 << 16))
except BlockingIOError: os.kill($p, 9)"
wait $p || true"""
    _expect(yard.run("bash", "-c", script), 0)
    assert yard.outside() == []


@pytest.mark.parametrize(("kind", "to"), [("udp", OUTSIDE), ("ipv6", OUTSIDE_V6), ("dns", OUTSIDE)])
def test_report_mode_tells_and_lets_go(yard: Yard, kind: str, to: str) -> None:
    yard.up("--mode", "report")
    _expect(yard.run(sys.executable, LAB, kind, to, kind), 0, "delivered")
    assert yard.outside() == [to]
    text = yard.py(LOOK, PRIVATE, 0, 2, _question(TEXT, "t|test"))
    _expect(text, 0, "seen: t.test")


def test_changed_rules_are_never_clean(yard: Yard) -> None:
    yard.up()
    code = "import subprocess; subprocess.run(['nft','flush','ruleset'],check=True)\n" + ASK
    done = yard.py(code, OUTSIDE, PORT, 1)
    _expect(done, 2)
    assert "got" not in done.stdout and yard.outside() == 2


def test_the_status_of_the_command_is_kept(yard: Yard) -> None:
    yard.up()
    _expect(yard.run("/no/such/program"), 127)
    _expect(yard.py("import os; os.kill(os.getpid(), 9)"), 137)


# --- the state folder ---------------------------------------------------------------------------


def _sum(body: dict[str, Any]) -> str:
    """Write a record with a sum that is right, as anybody can."""
    text = json.dumps(body, sort_keys=True)
    return json.dumps({"body": body, "sha256": hashlib.sha256(text.encode()).hexdigest()})


def test_a_forced_down_ends_no_process_that_a_file_names(yard: Yard) -> None:
    yard.up()
    with subprocess.Popen(["sleep", "60"]) as other, yard.live() as run:
        boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
        started = Path(f"/proc/{other.pid}/stat").read_text().rpartition(")")[2].split()[19]
        running = yard.state / "runs" / "check.json"
        running.write_text(_sum({"pid": other.pid, "started": f"{boot} {started}"}))
        down = yard.wall("down", "--force")
        alive = other.poll() is None
        other.kill()
        assert alive, "a process that is none of the wall's was ended"
        assert down.returncode == 0, down
        assert run.wait(timeout=10) == 2
    assert yard.outside() == 2


def test_down_removes_nothing_outside_its_folder(yard: Yard, tmp_path: Path) -> None:
    yard.up()
    other = tmp_path / "other"
    other.mkdir()
    (other / "precious.json").write_text("{}")
    shutil.rmtree(yard.state / "runs")
    (yard.state / "runs").symlink_to(other)
    _expect(yard.wall("down"), 2)
    assert (other / "precious.json").exists()
    (yard.state / "runs").unlink()


@pytest.mark.parametrize(
    "harm", ["folder", "receipts", "file", "link", "names", "extra", "fifo", "foreign"]
)
def test_a_receipt_that_somebody_else_could_have_written_is_refused(yard: Yard, harm: str) -> None:
    yard.up()
    _expect(yard.run("true"), 0)
    receipt = yard.state / "receipts" / "check.json"
    body = json.loads(receipt.read_text())["body"]
    if harm == "folder":
        yard.state.chmod(0o777)
    elif harm == "receipts":
        receipt.parent.chmod(0o777)
    elif harm == "file":
        receipt.chmod(0o666)
    elif harm == "link":
        receipt.rename(yard.state / "moved.json")
        receipt.symlink_to(yard.state / "moved.json")
    elif harm == "names":
        receipt.write_text(_sum({**body, "outside": "none"}))
    elif harm == "extra":
        receipt.write_text(_sum({**body, "more": 1}))
    elif harm == "fifo":
        receipt.unlink()
        os.mkfifo(receipt, 0o600)
    else:
        receipt.write_text(_sum({**body, "suite": "other"}))
    assert yard.outside() == 2


def _tree(top: Path) -> dict[str, tuple[int, bytes]]:
    """Give each name below a folder with its kind, mode and content."""
    found = {}
    for path in sorted(top.rglob("*")):
        seen = path.lstat()
        link = os.fsencode(path.readlink()) if path.is_symlink() else b""
        held = path.read_bytes() if stat.S_ISREG(seen.st_mode) else link
        found[str(path.relative_to(top))] = (seen.st_mode, held)
    return found


@pytest.mark.parametrize("gone", ["receipts", "runs", "marks", "record.lock"])
def test_a_report_makes_nothing_that_is_missing(yard: Yard, gone: str) -> None:
    yard.up()
    _expect(yard.run("true"), 0)
    path = yard.state / gone
    shutil.rmtree(path) if path.is_dir() else path.unlink()
    before = _tree(yard.state)
    done = yard.wall("report", "--suite", "check")
    assert set(_tree(yard.state)) == set(before), "it made something"
    assert _tree(yard.state) == before
    _expect(done, 2, "no complete receipt", gone)


def test_a_report_before_the_first_run_makes_nothing(yard: Yard) -> None:
    yard.up()
    before = _tree(yard.state)
    assert yard.outside() == 2
    assert _tree(yard.state) == before


def _cut(path: Path) -> None:
    path.write_bytes(path.read_bytes()[:20])


def _linked(path: Path) -> None:
    path.rename(path.with_name("moved.json"))
    path.symlink_to("moved.json")


def _written(path: Path, text: str) -> None:
    path.write_text(text)
    path.chmod(0o600)


def _cut_run(state: Path) -> None:
    _written(state / "runs" / "check.json", _sum({"run": "first"}))
    _cut(state / "receipts" / "check.json")


def _harm(state: Path, harm: str) -> str:
    """Damage a state folder; give the name that the program must tell."""
    wall, last = state / "wall.json", state / "generation.json"
    harms: dict[str, tuple[str, Callable[[], object]]] = {
        "policy torn": ("wall.json", lambda: _cut(wall)),
        "policy deep": ("wall.json", lambda: _written(wall, "[" * 100_000)),
        "policy of another form": ("wall.json", lambda: _written(wall, _sum({"dns": PRIVATE}))),
        "policy a link": ("wall.json", lambda: _linked(wall)),
        "policy open to others": ("wall.json", lambda: wall.chmod(0o666)),
        "policy of another wall": ("wall.json", lambda: _written(last, _sum({"wall": "another"}))),
        "generation torn": ("generation.json", lambda: _cut(last)),
        "run torn": ("check.json", lambda: _written(state / "runs" / "check.json", "{")),
        "receipt of a cut run torn": ("check.json", lambda: _cut_run(state)),
        "stopping a link": ("stopping", lambda: (state / "stopping").symlink_to("nowhere")),
    }
    path = state / harm
    gone = (harm, lambda: shutil.rmtree(path) if path.is_dir() else path.unlink())
    name, do = harms.get(harm, gone)
    do()
    return name


@pytest.mark.parametrize(
    "harm",
    [
        "policy torn", "policy deep", "policy of another form", "policy a link",
        "policy open to others", "policy of another wall", "generation torn", "run torn",
        "receipt of a cut run torn", "stopping a link", "runs", "receipts", "marks",
        "record.lock", "wall.lock",
    ],
)  # fmt: skip
def test_down_removes_nothing_that_it_cannot_read(yard: Yard, harm: str) -> None:
    yard.up()
    _expect(yard.run("true"), 0)
    name = _harm(yard.state, harm)
    before = _tree(yard.state)
    _expect(yard.wall("down"), 2, name, "down --force")
    assert _tree(yard.state) == before
    _expect(yard.wall("down", "--force"), 0, name)
    after = _tree(yard.state)
    assert not {"wall.json", "stopping", "runs/check.json"} & set(after)
    assert set(after) <= set(before) | {"record.lock", "wall.lock"}
    _expect(yard.wall("down"), 0 if harm not in {"runs", "receipts", "marks"} else 2)
    yard.up()
    _expect(yard.run("true"), 0)
    assert yard.outside() == []
    _expect(yard.wall("down"), 0)


@pytest.mark.parametrize("gone", [("record.lock",), ("wall.lock",), ("record.lock", "wall.lock")])
def test_only_a_forced_down_makes_a_missing_lock_again(yard: Yard, gone: tuple[str, ...]) -> None:
    yard.up()
    _expect(yard.run("true"), 0)
    for name in gone:
        (yard.state / name).unlink()
    before = _tree(yard.state)
    assert yard.outside() == 2
    assert _tree(yard.state) == before
    _expect(yard.wall("down"), 2, *gone, "down --force")
    assert _tree(yard.state) == before
    _expect(yard.wall("down", "--force"), 0, *gone)
    after = _tree(yard.state)
    assert set(after) - set(before) == set(gone)
    assert {k: v for k, v in after.items() if k not in gone} == {
        k: v for k, v in before.items() if k != "wall.json"
    }
    yard.up()
    _expect(yard.run("true"), 0)
    assert yard.outside() == []


@pytest.mark.parametrize("harm", ["policy torn", "generation torn", "wall.lock"])
def test_a_forced_down_can_be_cut_off_anywhere(yard: Yard, harm: str) -> None:
    yard.up()
    with yard.live() as run:
        run.kill()
        run.wait(timeout=10)
    _harm(yard.state, harm)
    fault = """
def gone(folder, name, do):
    if STEP == 0:
        os.kill(os.getpid(), signal.SIGKILL)
    globals()["STEP"] = STEP - 1
    do()
"""
    step = 0
    while (done := yard.driven(f"STEP = {step}{fault}", "down", "--force")).returncode:
        assert done.returncode == -signal.SIGKILL, done
        _expect(yard.run("true"), 2)
        assert yard.outside() == 2
        _expect(yard.wall("down"), 2, "down --force")
        step += 1
    assert step >= 2, "the fault was never met"
    yard.up()
    _expect(yard.run("true"), 0)


def test_a_plain_down_can_be_cut_off_anywhere(yard: Yard) -> None:
    for step in range(5):  # the policy, the receipt and the mark of the cut run; then it ends
        yard.up()
        with yard.live() as run:
            run.kill()
            run.wait(timeout=10)
        fault = f"""
STEP = [{step}]
def gone(folder, name, do):
    if STEP[0] == 0:
        os.kill(os.getpid(), signal.SIGKILL)
    STEP[0] -= 1
    do()
"""
        cut = yard.driven(fault, "down").returncode
        assert cut == (-signal.SIGKILL if step <= 2 else 0), step
        assert yard.outside() == 2
        _expect(yard.wall("down"), 0)
        assert not list((yard.state / "runs").glob("*.json"))


def test_a_forced_down_during_a_plain_one_ends_as_well(yard: Yard, tmp_path: Path) -> None:
    yard.up()
    told = tmp_path / "told"
    fault = f"""
def gone(folder, name, do):
    if name == "wall.json":  # judged, and not yet removed
        state = sys.argv[sys.argv.index("--state") + 1]
        words = [sys.executable, outside_wall.__file__, "--state", state, "down", "--force"]
        subprocess.Popen(["sh", "-c", '"$@"; echo $? >"$0.new"; mv "$0.new" "$0"', {str(told)!r},
                          *words], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        end = time.monotonic() + 5
        while not os.path.exists(state + "/stopping"):
            assert time.monotonic() < end
            time.sleep(0.01)
    do()
"""
    _expect(yard.driven(fault, "down"), 0)
    end = time.monotonic() + 15
    while not told.exists():
        assert time.monotonic() < end
        time.sleep(0.01)
    assert told.read_text() == "0\n"
    yard.up()
    _expect(yard.run("true"), 0)


def test_up_again_with_the_same_settings_is_no_other_wall(yard: Yard) -> None:
    yard.up()
    yard.up()
    _expect(yard.run("true"), 0)


def test_a_receipt_copied_to_another_suite_is_told_as_that(yard: Yard) -> None:
    yard.up()
    _expect(yard.run("true"), 0)
    shutil.copy(yard.state / "receipts" / "check.json", yard.state / "receipts" / "other.json")
    _expect(yard.wall("report", "--suite", "other"), 2, "another suite")


def test_a_cut_off_run_leaves_nothing(yard: Yard) -> None:
    yard.up()
    with yard.live() as first:
        _expect(yard.run("true"), 2, "running already")
        first.send_signal(signal.SIGTERM)
        assert first.wait(timeout=20) == 2 and yard.outside() == 2
    with yard.live() as second:
        handles = [os.pidfd_open(pid) for pid in _children(second.pid)]
        second.kill()
        second.wait(timeout=20)
    assert handles
    for handle in handles:
        assert select.select([handle], [], [], 10)[0], "the suite outlived the program"
        os.close(handle)
    assert yard.outside() == 2
    _expect(yard.wall("down"), 0)
    assert not list((yard.state / "runs").glob("*.json"))
    _expect(yard.run("true"), 2, "no wall is up")


def test_what_cannot_be_trusted_is_refused(yard: Yard, tmp_path: Path) -> None:
    yard.up()
    other = Yard(tmp_path / "open")
    _expect(yard.wall("up", "--dns", PRIVATE, "--allow-net", "10.0.0.0/8"), 2, "another wall")
    _expect(other.wall("up", "--dns", PRIVATE, "--allow-net", "0.0.0.0/0"), 2, "private")
    _expect(other.wall("up", "--dns", PRIVATE, *NET, "--allow-name", "a b"), 2)
    for suite in ("../c", "a;b", ""):
        _expect(yard.run("true", suite=suite), 2)
    _expect(yard.wall("run", "--suite", "c"), 2)
    (yard.state / "wall.json").write_text('{"body": {}, "sha256": "0"}')
    _expect(yard.run("true"), 2, "damaged")
    yard.state.chmod(0o777)
    _expect(yard.wall("down"), 2, "only this user")


def test_a_missing_tool_is_named(tmp_path: Path, network: Path) -> None:
    hide = 'mount --bind /dev/null "$(command -v nft)" && exec "$@"'
    command = [sys.executable, str(WALL), "--state", str(tmp_path / "state"), "up"]
    words = ["unshare", "--mount", "bash", "-c", hide, "hide", *command, "--dns", PRIVATE, *NET]
    done = subprocess.run(words, capture_output=True, text=True, timeout=20, check=False)
    _expect(done, 2, "nft is missing")


def _machine() -> list[str]:
    """List what of the machine could have changed: rules, routes, links, mounts, name service."""
    asked = (
        ["nft", "list", "ruleset"],
        ["ip", "rule"],
        ["ip", "-6", "rule"],
        ["ip", "route", "show", "table", "all"],
        ["ip", "-o", "link"],
        ["ip", "netns"],
    )
    told = [subprocess.run(a, capture_output=True, text=True, check=True).stdout for a in asked]
    files = [Path(p) for p in ("/proc/self/mountinfo", "/etc/resolv.conf", "/etc/hosts")]
    told += [file.read_text() for file in files if file.exists()]
    # The fixture's own link-local address is ready only after a while.
    return [row for text in told for row in text.splitlines() if "fe80:" not in row]


def test_every_phase_leaves_the_machine_as_it_was(yard: Yard) -> None:
    before = _machine()
    killed = "def moved(folder, name, do): os.kill(os.getpid(), signal.SIGKILL)"
    yard.driven(killed, "up", "--dns", PRIVATE, *NET)
    assert _machine() == before, "a cut off up"
    yard.up()
    assert _machine() == before, "up"
    with yard.live() as run:
        assert _machine() == before, "a running suite"
        run.kill()
        run.wait(timeout=10)
    assert _machine() == before, "a cut off run"
    with yard.live() as run:
        _expect(yard.wall("down", "--force"), 0)
        run.wait(timeout=10)
    assert _machine() == before, "a forced down"


@pytest.mark.parametrize("mode", ["refuse", "report"])
def test_an_ordinary_down_leaves_the_machine_as_it_was(yard: Yard, mode: str) -> None:
    before = _machine()
    yard.up("--mode", mode)
    _expect(yard.run("true"), 0)
    _expect(yard.wall("down"), 0)
    assert _machine() == before
