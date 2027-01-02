"""The gate's certificate writer and the web server's work on one folder at the same time.

The Python writer is `ModelGateTls.ensure` in a process of its own; the Rust one is the built example
`ragon-rs/web/examples/node_certificate.rs`, named by RAGON_NODE_CERTIFICATE. Both use a scratch home
and the computer's own clock. Each says which leaf a TLS client is shown afterwards.
"""

import json
import os
import shutil
import subprocess
import sys
import time
from datetime import UTC, datetime, timedelta
from pathlib import Path

import pytest
from cryptography import x509
from cryptography.hazmat.primitives import hashes

from dreamference.vllm_server.model_gate_tls import ModelGateTls

ROOT = Path(__file__).resolve().parents[1]
TLS_DIR = ".local/share/dreamference/tls"
# An authority issued then has most of its 30 years; its leaf of 825 days ends within the 30 days.
LEAF_IS_DUE = timedelta(days=800)
TOGETHER_ROUNDS = 15
WAITING_ROUNDS = 6

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="both writers run on Linux only")

PYTHON_WRITER = """
import hashlib, ssl, sys
from dreamference.vllm_server.model_gate_tls import ModelGateTls

def shown(folder):
    client_in, client_out, server_in, server_out = (ssl.MemoryBIO() for _ in range(4))
    trust = ssl.create_default_context(cafile=str(folder / "ca.pem"))
    client = trust.wrap_bio(client_in, client_out, server_hostname="localhost")
    server = ModelGateTls.server_context(folder).wrap_bio(server_in, server_out, server_side=True)
    for _ in range(4):
        for side, out, peer in ((client, client_out, server_in), (server, server_out, client_in)):
            try:
                side.do_handshake()
            except ssl.SSLWantReadError:
                pass
            peer.write(out.read())
    return client.getpeercert(binary_form=True)

print("ready", flush=True)
for _ in sys.stdin:
    folder = ModelGateTls.directory()
    ModelGateTls.ensure()
    print("looked", hashlib.sha256(shown(folder)).hexdigest(), flush=True)
"""


@pytest.fixture(scope="module")
def rust_writer() -> Path:
    binary = Path(os.environ.get("RAGON_NODE_CERTIFICATE", ""))
    if binary.is_absolute() and binary.is_file():
        return binary
    message = (
        "RAGON_NODE_CERTIFICATE must be the absolute path of the built node_certificate example"
    )
    if os.environ.get("RAGON_RELEASE_GATE") == "1":
        pytest.fail(message)
    pytest.skip(message)


class Writer:
    """One writer's process, started and waiting for the word."""

    def __init__(self, command: list[str], home: Path, extra: dict[str, str]) -> None:
        env = {
            "PATH": os.environ["PATH"],
            "HOME": str(home),
            "PYTHONPATH": str(ROOT),
            **extra,
        }
        self.process = subprocess.Popen(
            command, cwd=home, env=env, text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE
        )
        assert self._line() == "ready"

    def _line(self) -> str:
        line = self.process.stdout.readline().strip()
        assert line, "the writer ended without an answer"
        return line

    def go(self, word: str = "go") -> None:
        self.process.stdin.write(f"{word}\n")
        self.process.stdin.flush()

    def answer(self) -> tuple[str, str]:
        said, leaf = self._line().split()
        return said, leaf

    def waits_for(self, lock: Path) -> None:
        """Returns once the process stands in line for the lock."""
        inode = str(lock.stat().st_ino)
        for _ in range(1000):
            for line in Path("/proc/locks").read_text(encoding="ascii").splitlines():
                fields = line.split()
                if (
                    fields[1] == "->"
                    and fields[5] == str(self.process.pid)
                    and fields[6].endswith(f":{inode}")
                ):
                    return
            time.sleep(0.01)
        pytest.fail("the writer does not wait for the other writer's lock")

    def close(self) -> None:
        self.process.stdin.close()
        try:
            self.process.wait(timeout=20)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()
        self.process.stdout.close()


class Node:
    """A scratch home with both writers started."""

    def __init__(self, home: Path, rust: Path, extra: dict[str, str] | None = None) -> None:
        self.folder = home / TLS_DIR
        home.mkdir()
        self.rust = Writer([str(rust), str(home)], home, extra or {})
        try:
            self.python = Writer([sys.executable, "-c", PYTHON_WRITER], home, extra or {})
        except BaseException:
            self.rust.close()
            raise

    def __enter__(self) -> "Node":
        return self

    def __exit__(self, *_: object) -> None:
        self.rust.close()
        self.python.close()

    def start_behind_a_lock(self, order: tuple[Writer, Writer]) -> None:
        """Lets both stand in line for the folder's lock, in this order, then gives it free."""
        with ModelGateTls.generation_lock(self.folder):
            for writer in order:
                writer.go()
                writer.waits_for(self.folder / "generation.lock")

    def leaves(self) -> dict[str, int]:
        """The serial number of each generation's leaf."""
        return {
            path.parent.name: x509.load_pem_x509_certificate(path.read_bytes()).serial_number
            for path in (self.folder / "generations").glob("*/server.pem")
        }

    def current(self) -> x509.Certificate:
        return x509.load_pem_x509_certificate((self.folder / "current" / "server.pem").read_bytes())

    def one_issued(self, before: dict[str, int]) -> str:
        """Takes both answers; returns the writer that issued the one new leaf both show."""
        said, rust_leaf = self.rust.answer()
        _, python_leaf = self.python.answer()
        added = {name: serial for name, serial in self.leaves().items() if name not in before}
        assert len(added) == 1, f"{len(added)} certificates were issued"
        leaf = self.current()
        assert [leaf.serial_number] == list(added.values())
        assert rust_leaf == python_leaf == leaf.fingerprint(hashes.SHA256()).hex()
        return "rust" if said == "issued" else "python"


def make_due(node: Node) -> None:
    """Gives the node a certificate that only its date makes due: it has the names both want."""
    node.python.go()
    node.python.answer()
    names = node.current().extensions.get_extension_for_class(x509.SubjectAlternativeName)
    wanted = names.value.get_values_for_type(x509.DNSName)
    shutil.rmtree(node.folder)
    ModelGateTls.ensure(node.folder, wanted, now=datetime.now(UTC) - LEAF_IS_DUE)


@pytest.fixture(params=["first issue", "renewal"])
def prepare(request: pytest.FixtureRequest):
    """What a round finds: nothing, or a certificate that is due."""

    def seed(node: Node) -> dict[str, int]:
        if request.param == "renewal":
            make_due(node)
        return node.leaves()

    return seed


def test_python_and_rust_started_together_issue_once(tmp_path: Path, rust_writer: Path, prepare):
    for turn in range(TOGETHER_ROUNDS):
        with Node(tmp_path / str(turn), rust_writer) as node:
            before = prepare(node)
            order = (node.rust, node.python) if turn % 2 else (node.python, node.rust)
            for writer in order:
                writer.go()
            node.one_issued(before)


def test_the_writer_that_waited_finds_the_work_done(tmp_path: Path, rust_writer: Path, prepare):
    """Both wait for one lock held here, so each has decided nothing when the first gets it."""
    issuers = set()
    for turn in range(WAITING_ROUNDS):
        with Node(tmp_path / str(turn), rust_writer) as node:
            before = prepare(node)
            order = (node.rust, node.python) if turn % 2 else (node.python, node.rust)
            node.start_behind_a_lock(order)
            issuers.add(node.one_issued(before))
    assert issuers == {"python", "rust"}


@pytest.mark.parametrize("host", ["kit", "kit.office.example"])
def test_both_writers_in_turn_want_the_same_names(tmp_path: Path, rust_writer: Path, host: str):
    """With a computer's name of one label or a full one, each keeps what the other issued."""
    compiler = shutil.which("cc")
    if compiler is None:
        pytest.skip("no C compiler to give the writers a computer's name of their own")
    source = tmp_path / "name.c"
    source.write_text(
        "#include <string.h>\n"
        f'int gethostname(char *to, unsigned long size) {{ strncpy(to, "{host}", size); return 0; }}\n',
        encoding="ascii",
    )
    library = tmp_path / "name.so"
    subprocess.run([compiler, "-shared", "-fPIC", "-o", library, source], check=True)
    for first in ("python", "rust"):
        with Node(tmp_path / first, rust_writer, {"LD_PRELOAD": str(library)}) as node:
            order = [node.python, node.rust] if first == "python" else [node.rust, node.python]
            for writer in order * 3:
                writer.go()
                writer.answer()
            names = node.current().extensions.get_extension_for_class(x509.SubjectAlternativeName)
            assert host in names.value.get_values_for_type(x509.DNSName)
            assert len(set(node.leaves().values())) == 1


@pytest.mark.parametrize("first", ["python", "rust"])
@pytest.mark.parametrize("node_id", [None, "99999999-2222-4333-8444-555555555555"])
def test_both_writers_keep_the_overlay_name_of_a_restored_record(
    tmp_path: Path, rust_writer: Path, node_id: str | None, first: str
):
    """A restore brought `remote.json`, but not this node's id; a phone knows the recorded name."""
    overlay = "ragon-00000000-0000-4000-8000-000000000000.netbird.selfhosted"
    home = tmp_path / first
    with Node(home, rust_writer) as node:
        order = [node.python, node.rust] if first == "python" else [node.rust, node.python]
        settings = home / ".config" / "dreamference"
        record = settings / "remote" / "remote.json"
        record.parent.mkdir(parents=True)
        if node_id:
            (settings / "node-id").write_text(node_id, encoding="ascii")
        whole = json.dumps({"dns_name": overlay, "node_peer": True, "overlay_name": overlay})
        # A damaged record afterwards: both keep the name the certificate has.
        for content in (whole, "{"):
            record.write_text(content, encoding="ascii")
            for writer in order * 3:
                writer.go()
                writer.answer()
            names = node.current().extensions.get_extension_for_class(x509.SubjectAlternativeName)
            covered = names.value.get_values_for_type(x509.DNSName)
            issued = len(set(node.leaves().values()))
            assert (overlay in covered, issued) == (True, 1), (first, content)


def test_a_running_web_server_shows_what_the_python_writer_issued(
    tmp_path: Path, rust_writer: Path
):
    """The server read its certificate once; the gate's writer renews it while the server runs."""
    with Node(tmp_path / "home", rust_writer) as node:
        make_due(node)

        def shown() -> str:
            node.rust.go("listen")
            return node.rust.answer()[1]

        old = node.current().fingerprint(hashes.SHA256()).hex()
        assert shown() == old
        node.python.go()
        _, new = node.python.answer()
        assert new != old
        assert shown() == new
