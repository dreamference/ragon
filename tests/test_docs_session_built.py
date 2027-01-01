"""The person's files in a chat: the built launcher, its app-server and `ragon-docs` (tracker #7166).

Nothing between the turn and the index is a stand-in: `ragon docs add` and `ragon docs index` make
the collection, `ragon app-server` starts `ragon-docs mcp`, and the tool's answer goes back to the
model. Only the model is the scripted one of `remote_conform`.

Run with `RAGON_CONFORM_RAGON` and `RAGON_DOCS_BIN` naming the built programs, and `RAGON_DOCS_LIB_DIR`
and `RAGON_DOCS_MODEL_DIR` the run-time libraries and the embedding model of an installed index.
`RAGON_REQUIRE_CONFORM=1` turns a missing one into a failure. An index run needs a user systemd.
"""

import asyncio
import contextlib
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

import pytest

from dreamference.audit.docs_egress_audit import DocsEgressAudit
from tests.built_ragon import scratch_folder
from tests.remote_conform import MockModel, Rpc, app_server, binary, environment, write_config
from tests.test_code_index_scope import _install_kit

MARKER = "larkspurmark"
PASSAGE = f"The review moved to Thursday, says {MARKER}."
COLLECTION = "project-alpha"
# Folders with the files of a release, `install.sh` among them: the one to test, and an older one.
KIT = os.environ.get("RAGON_TEST_KIT", "")
PREVIOUS_KIT = os.environ.get("RAGON_TEST_PREVIOUS_KIT", "")
ASSETS = ("RAGON_DOCS_LIB_DIR", "RAGON_DOCS_MODEL_DIR")
# What the desktop writes to a turn of a project whose collection is indexed (desktop/ui/src/projects.ts).
CONTEXT = (
    f'They are indexed for search too: docs_search with collection "{COLLECTION}" finds the '
    "passages that bear on a question, which is the way into long ones; cite what you use."
)

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="the local file index is for Linux"),
]


def _asset(name: str) -> str:
    value = os.environ.get(name, "")
    if not (value and Path(value).exists()):
        if os.environ.get("RAGON_REQUIRE_CONFORM") == "1":
            pytest.fail(f"{name} names no file of an installed index")
        pytest.skip(f"{name} names no file of an installed index")
    return value


class Index:
    """A scratch home with the launcher and the index of a person who has both."""

    def __init__(self, home: Path):
        self.home = home
        self.ragon = binary("ragon")
        self.docs = _asset("RAGON_DOCS_BIN")
        self.installed = {name: _asset(name) for name in ASSETS}
        self.settings = {"RAGON_DOCS_BIN": self.docs, **self.installed}
        for name in ("XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"):
            if name in os.environ:
                self.settings[name] = os.environ[name]

    def run(self, *args: str, port: int | None = None) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [self.ragon, *args],
            env={**environment(self.home, port), **self.settings},
            cwd=self.home,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=120,
            check=False,
        )

    def add(self, files: dict[str, str] | None = None) -> None:
        """Save the files where the desktop does, and wait until they are indexed."""
        folder = self.home / "codex/projects/alpha/knowledge"
        folder.mkdir(parents=True)
        files = files or {"review.md": PASSAGE}
        for name, text in files.items():
            (folder / name).write_text(f"# {Path(name).stem.title()}\n\n{text}\n", encoding="utf-8")
        added = self.run("docs", "add", str(folder), "--name", COLLECTION)
        assert added.returncode == 0, added.stdout + added.stderr
        self.wait(len(files))

    def wait(self, files: int) -> None:
        """Index until the collection has this many files."""
        deadline = time.monotonic() + 90
        while True:
            ran = self.run("docs", "index", "--collection", COLLECTION)
            status = json.loads(self.run("docs", "status", "--json").stdout)
            [found] = [one for one in status["collections"] if one["name"] == COLLECTION]
            if found["counts"]["indexed"] == files and found["last_status"] == "ok":
                return
            if (
                time.monotonic() > deadline
            ):  # no AssertionError: an expected failure is none of these
                raise TimeoutError(f"{ran.stdout}{ran.stderr}{found}")
            time.sleep(1)

    def server(self, port: int):
        socket = self.home / "s.sock"
        socket.unlink(missing_ok=True)
        return app_server(
            self.ragon,
            self.home,
            "--listen",
            f"unix://{socket}",
            wait_for=socket.exists,
            timeout=60,
            prefix=("env", *(f"{name}={value}" for name, value in self.settings.items())),
            model_port=port,
        )

    async def turn(self) -> list[dict]:
        """One project turn in a new chat; the items it completed."""
        rpc = await Rpc.attach_unix(self.home / "s.sock")
        try:
            await rpc.initialize()
            started = await rpc.call("thread/start", {"cwd": str(self.home)})
            await rpc.call(
                "turn/start",
                {
                    "threadId": started["result"]["thread"]["id"],
                    "input": [
                        {"type": "text", "text": "When is the review?", "text_elements": []},
                        {"type": "text", "text": CONTEXT, "text_elements": []},
                    ],
                },
            )
            done = await rpc.until("turn/completed", timeout=60)
            assert done["params"]["turn"]["status"] == "completed", done
            asked = [
                m["method"] for way, m in rpc.log if way == "in" and "id" in m and "method" in m
            ]
            assert asked == [], "the turn waited for a person"
            return [
                m["params"]["item"]
                for way, m in rpc.log
                if way == "in" and m.get("method") == "item/completed"
            ]
        finally:
            await rpc.close()


def _still_running(home: Path) -> list[str]:
    """The processes that name `home`: the index of a session goes on a moment after its launcher."""
    found = []
    for folder in Path("/proc").glob("[0-9]*"):
        try:
            said = (folder / "environ").read_bytes() + (folder / "cmdline").read_bytes()
        except OSError:
            continue
        if os.fsencode(home) in said:
            found.append(folder.name)
    return found


@contextlib.contextmanager
def _scratch_home():
    home = scratch_folder("rd-")
    try:
        yield home
    finally:
        try:
            deadline = time.monotonic() + 30
            while (left := _still_running(home)) and time.monotonic() < deadline:
                time.sleep(0.2)
            assert left == [], "a process of the index outlived its session"
        finally:
            shutil.rmtree(home, ignore_errors=True)


@pytest.fixture(name="index")
def _index():
    with _scratch_home() as home:
        yield Index(home)


SEARCH = {
    "type": "function_call",
    "id": "fc-1",
    "call_id": "call-1",
    "name": "docs_search",
    "arguments": json.dumps({"query": MARKER, "collection": COLLECTION}),
}


def _offered(request: bytes) -> set[str]:
    """The names of the tools the model was offered, those inside a namespace too."""
    tools = json.loads(request)["tools"]
    inner = [one for tool in tools for one in tool.get("tools", [])]
    return {tool.get("name", "") for tool in [*tools, *inner]}


def test_a_project_turn_reads_an_indexed_passage(index):
    """D01: the passage and its collection are in what the model reads next."""

    async def drive():
        model = await MockModel("Thursday.", [[SEARCH]]).start()
        try:
            write_config(index.home, model.port)
            with index.server(model.port):
                return await index.turn(), model.requests
        finally:
            await model.stop()

    index.add()
    items, requests = asyncio.run(drive())
    assert "docs_search" in _offered(requests[0])
    [answer] = [
        i
        for i in json.loads(requests[1])["input"]
        if i.get("call_id") == "call-1" and "output" in i
    ]
    assert PASSAGE in json.dumps(answer["output"])
    assert COLLECTION in json.dumps(answer["output"])
    [call] = [item for item in items if item["type"] == "mcpToolCall"]
    assert (call["tool"], call["status"], call["error"]) == ("docs_search", "completed", None)


def _tools_after_the_first_file(index, *, restart: bool) -> set[str]:
    """Start with no collection and no PDF search, index the first file, open a chat."""

    async def drive():
        model = await MockModel("Thursday.").start()
        try:
            write_config(index.home, model.port)
            index.settings["RAGON_DOCS_LIB_DIR"] = str(index.home / "lib")
            with index.server(model.port):
                shutil.copytree(index.installed["RAGON_DOCS_LIB_DIR"], index.home / "lib")
                index.add()
                if not restart:
                    await index.turn()
            if restart:
                with index.server(model.port):
                    await index.turn()
            return _offered(model.requests[0])
        finally:
            await model.stop()

    return asyncio.run(drive())


def test_the_first_file_can_be_searched_after_a_restart(index):
    """D02, what holds today: the tools of an app-server are those of its start."""
    assert "docs_search" in _tools_after_the_first_file(index, restart=True)


class MissingDocsRegistrationError(AssertionError):
    """The first file is indexed, but search is absent."""


@pytest.mark.xfail(
    strict=True,
    raises=MissingDocsRegistrationError,
    reason="bug #7166: the launcher offers docs_search only when a collection was there at its start",
)
def test_the_first_file_can_be_searched_without_a_restart(index):
    """D02: the turn's context names docs_search, so the model must have it.

    A fix that leaves the tool out takes the sentence out of the context instead; then this test
    belongs to where the context is made (desktop/ui/src/projects.ts).
    """
    if "docs_search" not in _tools_after_the_first_file(index, restart=False):
        raise MissingDocsRegistrationError("The first file is indexed, but search is absent.")


def _with_a_broken_block(index) -> subprocess.CompletedProcess[str]:
    """`ragon exec` with an installed helper that fails only when it is asked for its block."""
    helper = index.home / "ragon-docs"
    helper.write_text(
        '#!/bin/sh\nif [ "$1" = prompt-block ]; then\n'
        f'  echo "cannot open the index at: {PASSAGE}" >&2; exit 3\nfi\n'
        f'exec "{index.docs}" "$@"\n',
        encoding="utf-8",
    )
    helper.chmod(0o755)
    index.settings["RAGON_DOCS_BIN"] = str(helper)

    async def drive():
        model = await MockModel("Hello there.").start()
        try:
            write_config(index.home, model.port)
            ran = await asyncio.to_thread(
                index.run, "exec", "--skip-git-repo-check", "Say hello.", port=model.port
            )
            assert len(model.requests) == 1
            return ran
        finally:
            await model.stop()

    return asyncio.run(drive())


def test_a_chat_works_when_the_index_fails_to_describe_itself(index):
    """D07: the chat goes on, and no text of a document is shown."""
    ran = _with_a_broken_block(index)
    assert ran.returncode == 0, ran.stderr
    assert "Hello there." in ran.stdout
    assert MARKER not in ran.stdout + ran.stderr


class MissingDocsDiagnosticError(AssertionError):
    """The chat succeeded, but the helper error was lost."""


@pytest.mark.xfail(
    strict=True,
    raises=MissingDocsDiagnosticError,
    reason="bug #7166: the launcher drops the failure of `ragon-docs prompt-block` without a word",
)
def test_an_index_that_fails_to_describe_itself_is_named(index):
    """D07: a line of the launcher, or of a log in its home, names the helper and what it was doing."""
    ran = _with_a_broken_block(index)
    assert ran.returncode == 0, ran.stderr
    assert "Hello there." in ran.stdout
    logs = [path.read_text("utf-8", "replace") for path in index.home.rglob("*.log")]
    lines = [line for text in (ran.stderr, *logs) for line in text.splitlines()]
    if not any("ragon-docs" in line and "prompt-block" in line for line in lines):
        raise MissingDocsDiagnosticError("The chat succeeded, but the helper error was lost.")


# Short passages of a shop: one answers the question, another has more of its words.
SHOP = {
    "refunds.md": "Customers unhappy with a purchase are reimbursed; the sum is back on the card in a week.",
    "van.md": "The money van parks at the back gate every morning; get the keys from the porter.",
    "opening.md": "The shop opens at nine and closes at six, on Saturdays at four.",
    "delivery.md": "Parcels leave the warehouse on weekdays and arrive two days later.",
    "staff.md": "New colleagues receive a badge and a locker on their first day.",
    "garden.md": "Water the tomatoes in the evening and the roses at dawn.",
}
QUESTION = "How do I get my money back?"
# What a person adds after an update, one as a note and one as a PDF.
BICYCLES = "Cyclists chain their two-wheelers to the rack beside the loading ramp."
HOLIDAYS = "The office is closed for the first two weeks of August."
KEYWORD_ONLY = "Note: search by meaning is unavailable"


def _searched(index, query: str) -> str:
    """What a fresh `ragon-docs mcp` answers the model to one `docs_search`."""
    asked = [
        ("initialize", {}),
        ("tools/call", {"name": "docs_search", "arguments": {"query": query}}),
    ]
    lines = [
        json.dumps({"jsonrpc": "2.0", "id": number, "method": method, "params": params})
        for number, (method, params) in enumerate(asked)
    ]
    ran = subprocess.run(
        [index.docs, "mcp"],
        env={**environment(index.home), **index.settings},
        cwd=index.home,
        input="\n".join(lines) + "\n",
        capture_output=True,
        text=True,
        timeout=120,
        check=True,
    )
    [answer] = [one for one in map(json.loads, ran.stdout.splitlines()) if one.get("id") == 1]
    return answer["result"]["content"][0]["text"]


def _found(answer: str, files: dict[str, str]) -> list[str]:
    """The files whose passage is in the answer, best first."""
    return sorted((f for f in files if files[f] in answer), key=lambda f: answer.index(files[f]))


def test_a_question_finds_the_passage_that_answers_it_in_other_words(index):
    """D06: the pinned model ranks the answer first; the words alone name another passage."""
    index.add(SHOP)
    answer = _searched(index, QUESTION)
    assert "Note:" not in answer
    assert _found(answer, SHOP)[0] == "refunds.md"

    index.settings["RAGON_DOCS_MODEL_DIR"] = str(index.home / "no-model")
    assert _found(_searched(index, QUESTION), SHOP)[0] == "van.md"


def test_without_its_model_the_index_finds_words_and_says_so(index):
    """D06: a literal query has its passage, and the model is told what the search could not do."""
    index.add(SHOP)
    index.settings["RAGON_DOCS_MODEL_DIR"] = str(index.home / "no-model")
    answer = _searched(index, "tomatoes")
    assert _found(answer, SHOP) == ["garden.md"]
    assert KEYWORD_ONLY in answer and "keyword search only" in answer


class Installed(Index):
    """The home of a person who installs releases, with nothing that names a program or a library."""

    def __init__(self, home: Path):  # pylint: disable=super-init-not-called
        self.home = home
        self.ragon = str(home / ".local/bin/ragon")
        self.data = home / ".local/share/dreamference/ragon"
        self.docs = str(self.data / "bin/ragon-docs")
        self.settings = {
            name: os.environ[name]
            for name in ("XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS")
            if name in os.environ
        }

    def set_up(self) -> None:
        """`ragon-admin docs setup` of the release that is installed."""
        ran = subprocess.run(
            [self.home / ".local/bin/ragon-admin", "docs", "setup"],
            env=environment(self.home),
            cwd=self.home,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=900,
            check=False,
        )
        assert ran.returncode == 0, ran.stdout + ran.stderr

    def assets(self) -> dict[str, str]:
        """The digest of each library and model file."""
        files = [f for name in ("lib", "models") for f in (self.data / name).rglob("*")]
        return {
            str(f.relative_to(self.data)): hashlib.sha256(f.read_bytes()).hexdigest()
            for f in files
            if f.is_file()
        }


@pytest.mark.skipif(
    not (KIT and PREVIOUS_KIT),
    reason="set RAGON_TEST_KIT and RAGON_TEST_PREVIOUS_KIT to the files of two releases",
)
def test_an_updated_index_reads_new_files_with_the_libraries_it_has(tmp_path, monkeypatch):
    """D13: an update replaces the programs alone; old and new files are found by meaning after it."""
    sudo = tmp_path / "sudo"
    sudo.write_text("#!/bin/sh\nexit 1\n")
    sudo.chmod(0o755)
    monkeypatch.setenv("PATH", f"{tmp_path}{os.pathsep}{os.environ['PATH']}")
    have = {name: Path(_asset(name)) for name in ASSETS}
    for name in [n for n in os.environ if n.startswith("RAGON_")]:
        monkeypatch.delenv(name)
    with _scratch_home() as home:
        monkeypatch.setenv("HOME", str(home))
        index = Installed(home)
        _install_kit(Path(PREVIOUS_KIT), home, tmp_path / "previous.log")
        # What this machine has of the libraries and models; setup fetches the rest.
        shutil.copytree(have["RAGON_DOCS_LIB_DIR"], index.data / "lib/ragon-docs")
        shutil.copytree(have["RAGON_DOCS_MODEL_DIR"].parent, index.data / "models")
        index.set_up()
        index.add(SHOP)
        old_answer = _searched(index, QUESTION)
        assert "Note:" not in old_answer, old_answer
        assert _found(old_answer, SHOP)[0] == "refunds.md", old_answer
        before = index.assets(), index.run("--version").stdout, Path(index.docs).read_bytes()

        _install_kit(Path(KIT), home, tmp_path / "candidate.log")

        assert index.assets() == before[0]
        # Two releases, or the second install proved nothing.
        assert index.run("--version").stdout != before[1]
        assert Path(index.docs).read_bytes() != before[2]
        # Check the existing collection before any candidate indexing can rebuild it.
        old_answer = _searched(index, QUESTION)
        assert "Note:" not in old_answer, old_answer
        assert _found(old_answer, SHOP)[0] == "refunds.md", old_answer
        folder = home / "codex/projects/alpha/knowledge"
        (folder / "parking.md").write_text(f"# Parking\n\n{BICYCLES}\n", encoding="utf-8")
        (folder / "holidays.pdf").write_bytes(DocsEgressAudit.fixture_pdf([HOLIDAYS]))
        everything = {**SHOP, "parking.md": BICYCLES, "holidays.pdf": HOLIDAYS}
        index.wait(len(everything))
        for refresh in (False, True):
            if refresh:
                index.set_up()
            for query, name in (
                (QUESTION, "refunds.md"),
                ("Where can I lock my bike?", "parking.md"),
                ("When is nobody at work in summer?", "holidays.pdf"),
            ):
                answer = _searched(index, query)
                assert "Note:" not in answer, answer
                assert _found(answer, everything)[0] == name, answer
