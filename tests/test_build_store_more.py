"""More of the F10 command: settings, several entries of a name, hostile archives, stops, token."""

import importlib
import io
import json
import os
import signal
import socket
import stat
import struct
import subprocess
import sys
import threading
import zipfile

import pytest
from test_build_store import (
    API,
    DOWNLOAD,
    JOB,
    LIFE,
    NOW,
    PROGRAMS,
    ROOT,
    RUN,
    SCRIPT,
    VERSION,
    ArtifactHost,
    ArtifactRequest,
    sha,
    store,  # noqa: F401 - a fixture
)

TOKEN = "made-up-token"
OWN_JOB = "/runs/20/attempts/1/jobs/22"


class Watched(ArtifactRequest):
    """The same host; it keeps the tokens it sees, can send a reader away and can call back."""

    def do_GET(self):  # noqa: N802 - named by the library
        route = self.path.removeprefix(API)
        self.server.tokens.append(self.headers.get("Authorization"))
        if route in self.server.hooks:
            self.server.hooks[route]()
        if route in self.server.away:
            self.send_response(302)
            self.send_header("Location", self.server.away[route])
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        super().do_GET()

    def do_POST(self):  # noqa: N802 - named by the library
        self.server.tokens.append(self.headers.get("Authorization"))
        super().do_POST()


def watch(host):
    host.RequestHandlerClass = Watched
    host.tokens, host.away, host.hooks = [], {}, {}
    return host


@pytest.fixture
def other():
    with watch(ArtifactHost()) as host:
        server = threading.Thread(target=host.serve_forever, kwargs={"poll_interval": 0.01})
        server.start()
        yield host
        host.shutdown()
        server.join(timeout=3)


def run(world, command, **options):
    return subprocess.run(
        world.args(command, **options), env=world.env, capture_output=True, text=True, timeout=12
    )


def archive(world, extra=(), *, files=PROGRAMS, sums=None, patch=None):
    """Publish an archive whose sums are right for every member, also the strange ones."""
    stream = io.BytesIO()
    wanted = [(f"programs/{name}", data, None) for name, data in files.items()] + list(extra)
    sums = sums or {name: sha(data) for name, data, _ in wanted if not name.endswith("/")}
    with zipfile.ZipFile(stream, "w", zipfile.ZIP_DEFLATED) as made:
        for name, data, mode in wanted:
            info = zipfile.ZipInfo(name)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = 3
            info.external_attr = (mode or 0) << 16
            made.writestr(info, data)
        made.writestr("SHA256SUMS", "".join(f"{value}  {name}\n" for name, value in sums.items()))
        made.writestr("build-list.json", json.dumps(world.list))
    data = bytearray(stream.getvalue())
    if patch:
        patch(data)
    world.record["digest"] = f"sha256:{sha(data)}"
    world.answer(DOWNLOAD, bytes(data))


def more(world, number, files=PROGRAMS, **changes):
    """Give another upload of the same name, made by its own run."""
    kept, upload = world.record.copy(), world.host.answers[DOWNLOAD]
    archive(world, files=files)
    made = world.host.answers[DOWNLOAD]
    world.host.answers[DOWNLOAD] = upload
    record = world.record | {"id": number, "run": number} | changes
    world.record.clear()
    world.record.update(kept)
    world.answer(f"/artifacts/{number}/zip", made[1])
    world.answer(f"/runs/{number}", world.producer.copy())
    world.answer(f"/runs/{number}/attempts/2/jobs/11", world.job.copy())
    return record


def test_the_newest_good_entry_of_a_name_is_used_wherever_it_stands(store):  # noqa: F811
    store.archive()
    newer = more(store, 50, {"ragon": b"the newer build\n"})
    store.page([store.record], next_page=2)
    store.page([newer, newer], page=2)
    assert store.call("lookup") == {"decision": "use"}
    assert (store.output / "ragon").read_bytes() == b"the newer build\n"
    assert DOWNLOAD not in store.host.reads


@pytest.mark.parametrize(
    "bad", ["run", "history", "job", "image", "expired", "digest", "gone", "list", "shape", "id"]
)
def test_a_bad_entry_beside_a_good_one_does_no_harm(store, bad):  # noqa: F811
    store.archive()
    good = store.record.copy()
    if bad == "list":
        store.list["version"] = "9.9.9"
    record = more(store, 50)
    made_by = store.host.answers["/runs/50"][1]
    place, change = {
        "run": (made_by, {"repository": "example/fork"}),
        "history": (made_by, {"commit": store.abandoned}),
        "job": (store.host.answers["/runs/50/attempts/2/jobs/11"][1], {"conclusion": "failure"}),
        "image": (store.host.answers["/runs/50/attempts/2/jobs/11"][1], {"image_version": "1"}),
        "expired": (record, {"expired": True}),
        "digest": (record, {"digest": "sha256:" + "a" * 64}),
        "id": (record, {"id": "../50"}),
        "shape": (record, {"id": [], "run": {}}),
    }.get(bad, ({}, {}))
    place.update(change)
    if bad == "gone":
        store.answer("/artifacts/50/zip", {}, 410)
    question = {"run": 1, "history": 2, "job": 3, "image": 6, "list": 5, "shape": 1}.get(bad, 4)
    store.page([record, good, None])
    store.hit()
    store.output.rename(store.path / "used")
    store.page([record])
    store.miss(question)


REGULAR, FOLDER = stat.S_IFREG | 0o755, stat.S_IFDIR | 0o755


@pytest.mark.parametrize(
    "extra",
    [
        [("programs/ragon", b"another program", REGULAR)],
        [("programs/pipe", b"", stat.S_IFIFO | 0o644)],
        [("programs/device", b"", stat.S_IFCHR | 0o644)],
        [("programs/link", b"ragon", stat.S_IFLNK | 0o777)],
        [("programs/file", b"", FOLDER)],
        [("programs/folder/", b"", REGULAR)],
        [("programs/folder/", b"hidden", FOLDER)],
        [("programs/folder/", b"", FOLDER), ("programs/folder/", b"", FOLDER)],
        [("programs/RAGON", b"another program", REGULAR)],
        [("programs/Lib/a", b"a", REGULAR), ("programs/lib/b", b"b", REGULAR)],
        [("programs/ragon/below", b"a", REGULAR)],
        [("programs/ragon/", b"", FOLDER)],
        [("programs/C:ragon", b"a", REGULAR)],
        [("C:/ragon", b"a", REGULAR)],
        [("programs/..\\ragon", b"a", REGULAR)],
        [("programs/ragon.", b"a", REGULAR)],
        [("programs/ragon ", b"a", REGULAR)],
        [("programs/nul.exe", b"a", REGULAR)],
        [("programs/ragon:stream", b"a", REGULAR)],
        [("programs//ragon", b"a", REGULAR)],
        [("programs/./ragon", b"a", REGULAR)],
        [("/programs/ragon", b"a", REGULAR)],
        [("elsewhere", b"a", REGULAR)],
        [("elsewhere/", b"", FOLDER)],
    ],
    ids=lambda extra: repr(extra[0][0]) + oct(extra[0][2]),
)
@pytest.mark.filterwarnings("ignore:Duplicate name")
def test_a_member_that_could_mean_two_things_is_refused(store, extra):  # noqa: F811
    archive(store, extra)
    store.miss(4)
    assert not list(store.path.glob(".output*"))


@pytest.mark.parametrize("stated", [5, 0xF0000000], ids=["less", "more-than-the-disk"])
def test_an_archive_is_held_to_the_sizes_it_states(store, stated):  # noqa: F811
    """A member states 5 bytes and holds 4 MB, with a sum and a check value right for the 5."""
    whole = b"x" * (4 << 20)

    def patch(data):
        at = data.index(b"PK\x01\x02")
        struct.pack_into("<I", data, at + 24, stated)
        struct.pack_into("<I", data, at + 16, zipfile.crc32(whole[:5]))

    sums = {"programs/ragon": sha(whole[:5])}
    archive(store, files={"ragon": whole}, sums=sums, patch=patch)
    store.miss(4)


def test_too_much_is_refused_before_anything_is_unpacked(store, monkeypatch):  # noqa: F811
    """The limit itself is 3 GB; here it is made small, so that no test writes that much."""
    monkeypatch.syspath_prepend(str(SCRIPT.parent))
    build_store = importlib.import_module("build_store")
    package = store.path / "upload"
    package.write_bytes(store.host.answers[DOWNLOAD][1])
    (store.path / "fits").mkdir()
    build_store.unpack(package, store.path / "fits/programs")
    for limit, value in (("MAX_UNPACKED", 100), ("MAX_MEMBERS", 3)):
        folder = store.path / limit / "programs"
        folder.parent.mkdir()
        with monkeypatch.context() as small:
            small.setattr(build_store, limit, value)
            with pytest.raises(ValueError, match=r"size|members"):
                build_store.unpack(package, folder)
        assert not folder.exists()


@pytest.mark.parametrize("following", [1, 2, 0, -1, True, "3"])
def test_pages_that_do_not_go_on_mean_build_and_store_nothing(store, following):  # noqa: F811
    store.page([store.record], next_page=2)
    store.page([], page=2, next_page=following)
    store.miss(5)
    assert len([route for route in store.host.reads if "page" in route]) == 2
    store.page([], next_page=2)
    store.skip()


@pytest.mark.parametrize("now", [NOW - 1, NOW - 61, "", "soon"])
def test_a_clock_that_goes_back_or_stops_is_not_trusted(store, now):  # noqa: F811
    store.host.on_download = lambda: store.set_clock(now)
    store.miss(4)
    store.set_clock(NOW)
    watch(store.host).hooks["/artifacts?page=1"] = lambda: store.set_clock(now)
    store.page([])
    store.skip()


def test_programs_from_the_future_are_neither_used_nor_stored(store):  # noqa: F811
    store.set_clock(store.list["compiled_at"] - 1)
    store.miss(4)
    store.page([])
    store.skip()


def start_and_hold(world):
    """Start a look-up and hold it at its last check: it waits for a clock nobody fills."""
    swapped = threading.Event()

    def hold():
        world.clock.unlink()
        os.mkfifo(world.clock)
        swapped.set()

    world.host.on_download = hold
    process = subprocess.Popen(
        world.args("lookup"), env=world.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE
    )
    # This open returns at the moment the program opens the other end, which is its last check.
    ends = []
    opening = threading.Thread(
        target=lambda: ends.append(os.open(world.clock, os.O_WRONLY)), daemon=True
    )
    if swapped.wait(10):
        opening.start()
        opening.join(timeout=10)
    if not ends:
        process.kill()
        process.communicate(timeout=10)
        raise AssertionError("the look-up did not reach its last check")
    return process, ends[0]


def test_a_stop_before_the_end_leaves_no_output_and_the_next_run_clears_its_own(store):  # noqa: F811
    process, clock = start_and_hold(store)
    (left,) = store.path.glob(".output.build-store-*")
    assert (left / "programs/ragon").read_bytes() == PROGRAMS["ragon"]
    assert not store.output.exists()
    process.send_signal(signal.SIGKILL)
    process.communicate(timeout=10)
    os.close(clock)
    assert left.exists()
    assert not store.output.exists()
    copied = store.path / ".output.build-store-copied"
    copied.mkdir()
    (copied / "owner").write_bytes((left / "owner").read_bytes())
    unnamed = store.path / ".output.build-store-unnamed"
    unnamed.mkdir()
    (unnamed / "work").write_text("somebody's", encoding="utf-8")
    store.clock.unlink()
    store.set_clock(NOW)
    store.host.on_download = None
    store.hit()
    assert not left.exists()
    assert copied.exists()
    assert (unnamed / "work").exists()


def test_a_second_lookup_neither_breaks_a_running_one_nor_is_overwritten(store):  # noqa: F811
    process, clock = start_and_hold(store)
    store.host.on_download = None
    (left,) = store.path.glob(".output.build-store-*")
    second = store.path / "second-clock"
    second.write_text(str(NOW), encoding="ascii")
    assert store.call("lookup", clock=second)["decision"] == "use"
    assert left.exists()
    os.write(clock, str(NOW).encode())
    os.close(clock)
    stdout, _ = process.communicate(timeout=10)
    assert json.loads(stdout) == {"decision": "build", "question": 4}
    assert {file.name: file.read_bytes() for file in store.output.iterdir()} == PROGRAMS
    assert not left.exists()


@pytest.mark.parametrize("full", [True, False])
def test_a_folder_that_is_already_there_is_neither_used_nor_changed(store, full):  # noqa: F811
    store.output.mkdir()
    if full:
        (store.output / "ragon").write_bytes(b"somebody's")
    assert store.call("lookup") == {"decision": "build", "question": 4}
    assert [file.read_bytes() for file in store.output.iterdir()] == [b"somebody's"] * full


def test_a_folder_that_appears_during_the_download_is_not_replaced(store):  # noqa: F811
    store.host.on_download = store.output.mkdir
    assert store.call("lookup") == {"decision": "build", "question": 4}
    assert not list(store.output.iterdir())


def test_the_token_goes_to_the_named_host_only(store, other):  # noqa: F811
    store.env["BUILD_STORE_TOKEN"] = TOKEN
    store.env["http_proxy"] = other.url
    del store.env["NO_PROXY"]
    other.answers["/elsewhere"] = store.host.answers[DOWNLOAD]
    watch(store.host).away[DOWNLOAD] = other.url + "/elsewhere"
    done = run(store, "lookup")
    assert json.loads(done.stdout) == {"decision": "use"}
    assert set(store.host.tokens) == {f"Bearer {TOKEN}"}
    assert other.tokens == [None]
    store.page([])
    written = run(store, "write")
    assert json.loads(written.stdout) == {"decision": "stored"}
    assert set(store.host.tokens) == {f"Bearer {TOKEN}"}
    assert TOKEN not in done.stdout + done.stderr + written.stdout + written.stderr


@pytest.mark.parametrize("route", ["/artifacts?page=1", RUN, JOB, OWN_JOB])
def test_an_answer_about_an_entry_is_never_taken_from_elsewhere(store, other, route):  # noqa: F811
    other.answers["/elsewhere"] = store.host.answers[route]
    watch(store.host).away[route] = other.url + "/elsewhere"
    store.miss({RUN: 1, JOB: 3, OWN_JOB: 6}.get(route, 5))
    assert not other.reads


@pytest.mark.parametrize("target", ["http://host.invalid/zip", "file", "circle"])
def test_a_download_is_not_followed_to_an_open_address_or_in_a_circle(store, target):  # noqa: F811
    here = store.host.url + API + DOWNLOAD
    good = store.path / "good.zip"
    good.write_bytes(store.host.answers[DOWNLOAD][1])
    target = {"circle": here, "file": good.as_uri()}.get(target, target)
    watch(store.host).away[DOWNLOAD] = target
    store.miss(4)
    assert len(store.host.tokens) < 10


@pytest.mark.skipif(sys.platform != "linux", reason="only Linux answers on all of 127.0.0.0/8")
def test_the_right_bytes_from_an_open_address_are_still_refused(store, other):  # noqa: F811
    with socket.create_server(("127.0.0.2", 0)) as plain:
        other.answers["/elsewhere"] = store.host.answers[DOWNLOAD]
        usual, other.socket = other.socket, plain
        serve = threading.Thread(target=other.handle_request)
        other.timeout = 2
        serve.start()
        address = f"http://127.0.0.2:{plain.getsockname()[1]}/elsewhere"
        watch(store.host).away[DOWNLOAD] = address
        store.miss(4)
        serve.join(timeout=5)
        other.socket = usual
    assert not other.reads


def test_no_text_or_address_of_the_host_is_shown(store):  # noqa: F811
    store.env["BUILD_STORE_TOKEN"] = TOKEN + "\n"
    marker = "words-of-the-host"
    for route, status, data in (
        ("/artifacts?page=1", 503, {"message": marker}),
        ("/artifacts?page=1", 200, marker.encode()),
        (RUN, 200, store.producer | {"branch": marker}),
        (DOWNLOAD, 500, marker.encode()),
    ):
        kept = store.host.answers[route]
        store.answer(route, data, status)
        for token in (TOKEN + "\n", ""):
            store.env["BUILD_STORE_TOKEN"] = token
            done = run(store, "lookup")
            assert json.loads(done.stdout)["decision"] == "build"
            shown = done.stdout + done.stderr
            assert not [word for word in (marker, TOKEN, "localhost", "Traceback") if word in shown]
        store.host.answers[route] = kept


@pytest.mark.parametrize(
    "change",
    [
        {"host-url": "http://host.invalid"},
        {"host-url": "https://secret-word@host.invalid"},
        {"commit": "secret-word"},
        {"run": "0"},
        {"secret-word": "1"},
    ],
    ids=str,
)
def test_wrong_arguments_are_refused_and_not_repeated(store, change):  # noqa: F811
    for command in ("lookup", "write"):
        done = run(store, command, **change)
        assert (done.returncode, done.stdout) == (2, "")
        assert "secret-word" not in done.stderr
        assert "host.invalid" not in done.stderr
    assert not store.host.reads


def test_repeated_arguments_are_refused_and_help_is_there(store):  # noqa: F811
    words = store.args("lookup")
    env = store.env
    assert subprocess.run([*words, "--run=21"], env=env, capture_output=True).returncode == 2
    done = subprocess.run([*words[:3], "--help"], env=env, capture_output=True, text=True)
    assert done.returncode == 0
    assert "--output" in done.stdout


@pytest.mark.parametrize("stale", ["commit", "machine", "changed"])
def test_a_fingerprint_of_another_commit_or_machine_is_not_used(store, stale):  # noqa: F811
    options = {}
    if stale == "commit":
        (store.repo / "source").write_text("another compiler input\n", encoding="utf-8")
        store.git("add", ".")
        options["commit"] = store.commit("another source")
        store.answer("/runs/20", store.producer | {"commit": options["commit"], "attempt": 1})
    elif stale == "machine":
        store.env["ImageOS"] = "another-linux"
    else:
        table = json.loads(store.inputs.read_bytes()) | {"settings": "a" * 64}
        store.inputs.write_text(json.dumps(table), encoding="utf-8")
    assert store.call("lookup", **options) == {"decision": "build", "question": 5}
    store.page([])
    store.skip(**options)


def test_the_host_has_the_last_word_on_the_machine_of_this_job(store):  # noqa: F811
    store.host.answers[OWN_JOB][1]["hosted"] = False
    store.miss(6)
    store.page([])
    store.skip()


@pytest.mark.parametrize(
    ("route", "field", "value"),
    [
        ("/runs/20", "commit", "made_on"),
        ("/runs/20", "attempt", 2),
        (OWN_JOB, "conclusion", "success"),
        (OWN_JOB, "conclusion", "failure"),
    ],
)
def test_only_the_running_job_of_this_commit_stores(store, route, field, value):  # noqa: F811
    store.page([])
    store.host.answers[route][1][field] = store.made_on if value == "made_on" else value
    store.skip()


def test_a_name_that_lives_is_not_stored_again(store):  # noqa: F811
    store.skip()
    store.record["expired"] = True
    assert store.call("write")["decision"] == "stored"


@pytest.mark.parametrize("fault", ["link", "folder-link", "pipe", "name", "case", "empty", "gone"])
def test_programs_a_reader_would_refuse_are_not_stored(store, fault):  # noqa: F811
    store.page([])
    place = store.programs / "extra"
    if fault == "link":
        place.symlink_to("ragon")
    elif fault == "folder-link":
        place.symlink_to(store.repo)
    elif fault == "pipe":
        os.mkfifo(place)
    elif fault == "name":
        (store.programs / "a:b").write_bytes(b"a")
    elif fault == "case":
        other = store.programs / "RAGON"
        other.write_bytes(b"a")
        if other.samefile(store.programs / "ragon"):
            pytest.skip("RAGON and ragon are one file on this volume")
    elif fault == "empty":
        for file in store.programs.iterdir():
            file.unlink()
    else:
        store.programs = place
    store.skip()


def test_what_was_written_comes_back_the_same_and_can_be_started(store):  # noqa: F811
    store.page([])
    (store.programs / "ragon").chmod(0o755)
    (store.programs / "lib").mkdir()
    (store.programs / "lib/Notes.txt").write_bytes(b"text\n")
    (store.programs / "lib/Notes.txt").chmod(0o644)
    assert store.call("write")["decision"] == "stored"
    body = store.host.uploads[store.name][4]
    store.answer(DOWNLOAD, body)
    store.page([store.record | {"digest": f"sha256:{sha(body)}"}])
    store.set_clock(store.list["compiled_at"] + LIFE - 1)
    assert store.call("lookup") == {"decision": "use"}
    back = {path.relative_to(store.output).as_posix() for path in store.output.rglob("*")}
    assert back == {"ragon", "ragon-fetch", "lib", "lib/Notes.txt"}
    assert (store.output / "lib/Notes.txt").read_bytes() == b"text\n"
    assert stat.S_IMODE((store.output / "ragon").stat().st_mode) == 0o755
    assert stat.S_IMODE((store.output / "lib/Notes.txt").stat().st_mode) == 0o644


# The settings of this build.

# The answer of a program without these arguments is judged, not its refusal to read them.
TAKES_SETTINGS = '"--shown-id"' in SCRIPT.read_text(encoding="utf-8") if SCRIPT.is_file() else False
FLAGS = ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS")


def shown_by(commit, version=VERSION):
    return f"{version}+g{commit[:12]}"


def chosen(world, **changes):
    """Give the settings of this call, as a release job does."""
    settings = {
        "target": "linux-x64",
        "features": "web",
        "profile": "release",
        "shown-id": shown_by(world.head),
    }
    return settings | changes if TAKES_SETTINGS else {}


def fingerprint(world, **changes):
    """Run F6 for the head of the world and keep its answer as the input and as the entry."""
    settings = {
        "target": "linux-x64",
        "version": VERSION,
        "features": "web",
        "profile": "release",
        "shown-id": shown_by(world.head),
        "commit": world.head,
        "repo": world.repo,
    } | changes
    words = [f"--{name}={value}" for name, value in settings.items()]
    program = str(ROOT / "scripts/build_fingerprint.py")
    made = subprocess.check_output(
        [sys.executable, program, "--explain", *words], env=world.env, timeout=10
    )
    world.inputs.write_bytes(made)
    parts = json.loads(made)
    world.list = parts | {"version": VERSION, "compiled_at": NOW - 60}
    world.name = world.record["name"] = f"built-{parts['target']}-{parts['name']}"
    world.archive()
    world.page([world.record])


def declare(world, *, shown=True, probe=None):
    """Commit a list as the product has it: the shown ID names the commit, and flags count."""
    manifest = world.repo / ".github/build-inputs.toml"
    text = manifest.read_text(encoding="utf-8")
    text = text.replace("shown_id = false", f"shown_id = {str(shown).lower()}")
    text = text.replace("environment = []", f"environment = {json.dumps(FLAGS)}")
    if probe:
        text = text.replace(json.dumps([sys.executable, "--version"]), json.dumps([str(probe)]), 1)
    manifest.write_text(text, encoding="utf-8")
    world.git("add", ".")
    advance(world)
    fingerprint(world)


def advance(world):
    """Add a commit, from which the calling runs and the entry are made."""
    world.made_on, world.head = world.head, world.commit("next")
    world.producer["commit"] = world.head
    for number in (20, 21):
        world.host.answers[f"/runs/{number}"][1]["commit"] = world.head


def skips(world, **options):
    world.page([])
    world.skip(**options)


def test_a_release_build_finds_and_stores_by_its_own_settings(store):  # noqa: F811
    declare(store)
    assert store.call("lookup", **chosen(store)) == {"decision": "use"}
    store.page([])
    assert store.call("write", **chosen(store)) == {"decision": "stored"}
    assert list(store.host.uploads) == [store.name]


def test_a_fingerprint_of_the_commit_before_is_not_used(store):  # noqa: F811
    """Equal sources, but the program shows the ID of the other commit."""
    declare(store)
    advance(store)
    store.producer["commit"] = store.made_on
    assert store.call("lookup", **chosen(store)) == {"decision": "build", "question": 5}
    skips(store, **chosen(store))


@pytest.mark.parametrize("given", [True, False], ids=["given", "left-out"])
def test_a_fingerprint_of_another_version_is_not_used(store, given):  # noqa: F811
    fingerprint(store, version="1.0.0")
    store.list["version"] = VERSION
    store.archive()
    settings = chosen(store) if given else {}
    assert store.call("lookup", **settings) == {"decision": "build", "question": 5}
    skips(store, **settings)


@pytest.mark.parametrize(
    "stale",
    [{"features": "web,more"}, {"profile": "debug"}, {"shown-id": "1.2.3+gba9876543210"}],
    ids=lambda stale: next(iter(stale)),
)
def test_a_fingerprint_with_another_setting_is_not_used(store, stale):  # noqa: F811
    declare(store)
    fingerprint(store, **stale)
    assert store.call("lookup", **chosen(store)) == {"decision": "build", "question": 5}
    skips(store, **chosen(store))


@pytest.mark.parametrize("name", FLAGS)
def test_a_declared_name_with_another_value_is_not_used(store, name):  # noqa: F811
    declare(store)
    store.env[name] = "-Cdebug-assertions"
    assert store.call("lookup", **chosen(store)) == {"decision": "build", "question": 5}
    skips(store, **chosen(store))


@pytest.mark.parametrize("gone", ["target", "features", "profile", "shown-id", "all"])
def test_settings_left_out_mean_build_while_the_id_names_the_commit(store, gone):  # noqa: F811
    declare(store)
    settings = chosen(store)
    settings = {} if gone == "all" else settings | {gone: None}
    assert store.call("lookup", **settings) == {"decision": "build", "question": 5}
    skips(store, **settings)


def test_a_shown_id_of_another_commit_is_not_taken_from_the_caller(store):  # noqa: F811
    declare(store)
    other = shown_by(store.made_on)
    fingerprint(store, **{"shown-id": other})
    settings = chosen(store, **{"shown-id": other})
    assert store.call("lookup", **settings) == {"decision": "build", "question": 5}
    skips(store, **settings)


@pytest.mark.parametrize("form", [0, 2, True, 1.0, "1"])
def test_a_form_that_is_not_written_is_not_read(store, form):  # noqa: F811
    store.list["form"] = form
    store.archive()
    store.inputs.write_text(
        json.dumps(json.loads(store.inputs.read_bytes()) | {"form": form}), encoding="utf-8"
    )
    store.miss(5)
    skips(store)


@pytest.mark.parametrize(
    ("declared", "shown", "used"),
    [(True, "+g", False), (False, "+g", False), (False, "+b0123456789ab", True)],
    ids=["today", "half-switched", "id-of-the-sources"],
)
def test_an_ancestor_serves_only_when_the_id_no_longer_names_a_commit(
    store,  # noqa: F811
    declared,
    shown,
    used,
):
    declare(store, shown=declared)
    shown = shown_by(store.head) if shown == "+g" else VERSION + shown
    settings = chosen(store, **{"shown-id": shown})
    store.producer["commit"] = store.made_on
    wanted = {"decision": "use"} if used else {"decision": "build", "question": 2}
    assert store.call("lookup", **settings) == wanted


# One uploader.


@pytest.mark.parametrize("good_first", [True, False])
@pytest.mark.parametrize(
    "change",
    [
        {"run": 60},
        {"job": 61},
        {"attempt": 1},
        {"digest": "sha256:" + "a" * 64},
        {"expired": True},
        {"name": "built-linux-x64-other", "run": 60},
        {"id": "12"},
        {"more": 1},
    ],
    ids="-".join,
)
def test_an_upload_with_two_stories_is_no_candidate(store, change, good_first):  # noqa: F811
    store.archive()
    older = more(store, 5, {"ragon": b"the older build\n"})
    records = [store.record, store.record | change]
    store.page(records if good_first else records[::-1], next_page=2)
    store.page([], page=2)
    store.miss(3)
    assert DOWNLOAD not in store.host.reads
    store.page([older], page=2)
    assert store.call("lookup") == {"decision": "use"}
    assert (store.output / "ragon").read_bytes() == b"the older build\n"


@pytest.mark.parametrize(
    ("field", "asked", "named"),
    [
        ("attempt", 2, 1),
        ("run_attempt", 2, 3),
        ("job", 11, 12),
        ("id", 11, 12),
        ("run", 10, 60),
        ("run_id", 10, "10"),
    ],
)
def test_an_answer_about_another_job_does_not_vouch(store, field, asked, named):  # noqa: F811
    store.job[field] = named
    store.miss(3)
    store.job[field] = asked
    store.hit()


def test_an_answer_about_another_run_does_not_vouch(store):  # noqa: F811
    store.producer["id"] = 60
    store.miss(1)
    store.producer["id"] = 10
    store.hit()
    store.host.answers["/runs/20"][1]["id"] = 60
    skips(store)


def test_an_answer_about_another_job_does_not_speak_for_the_caller(store):  # noqa: F811
    store.host.answers[OWN_JOB][1]["attempt"] = 2
    store.miss(6)
    skips(store)


# The whole answer.


class Framed(Watched):
    """The same host with every byte of its answers, but a promise about them that is not kept."""

    protocol_version = "HTTP/1.1"

    def reply(self, status, data):
        route = self.path.removeprefix(API).partition("?name=")[0]
        framing = self.server.framing.get(route)
        if not framing:
            super().reply(status, data)
            return
        body = data if isinstance(data, bytes) else json.dumps(data).encode()
        self.send_response(status)
        size = len(body)
        for value in {"short": [size + 9], "two": [size, size + 9]}.get(framing, []):
            self.send_header("Content-Length", str(value))
        if framing in {"chunks", "last-chunk-cut", "no-last-chunk"}:
            self.send_header("Transfer-Encoding", "chunked")
            body = b"".join(
                b"%x\r\n%s\r\n" % (len(part), part) for part in (body[:20], body[20:]) if part
            )
            body += {"chunks": b"0\r\n\r\n", "last-chunk-cut": b"0"}.get(framing, b"")
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True


def framed(world, route, framing):
    watch(world.host).RequestHandlerClass = Framed
    world.host.framing = {route: framing}


UNKEPT = ["short", "open-end", "two", "last-chunk-cut", "no-last-chunk"]


@pytest.mark.parametrize("framing", UNKEPT)
@pytest.mark.parametrize(
    ("route", "question"),
    [("/artifacts?page=1", 5), (RUN, 1), (JOB, 3), (OWN_JOB, 6), (DOWNLOAD, 4)],
    ids=["listing", "run", "job", "own-job", "download"],
)
def test_an_answer_that_is_not_proven_whole_is_an_error(
    store,  # noqa: F811
    route,
    question,
    framing,
):
    framed(store, route, framing)
    store.miss(question)


@pytest.mark.parametrize("framing", UNKEPT)
@pytest.mark.parametrize("route", ["/artifacts?page=1", "/runs/20", OWN_JOB, "/artifacts"])
def test_nothing_is_called_stored_after_an_answer_not_proven_whole(
    store,  # noqa: F811
    route,
    framing,
):
    store.page([])
    framed(store, route, framing)
    assert store.call("write") == {"decision": "skip"}


@pytest.mark.parametrize("route", ["/artifacts?page=1", RUN, JOB, OWN_JOB, DOWNLOAD])
def test_an_answer_in_whole_chunks_is_read(store, route):  # noqa: F811
    framed(store, route, "chunks")
    store.hit()


# The token and the programs started here.


@pytest.mark.parametrize("command", ["lookup", "write"])
def test_no_program_started_here_sees_the_token(store, command):  # noqa: F811
    """Two real children keep what they were given: git, and a tool that the list names."""
    tools = store.path / "tools"
    tools.mkdir()
    real = subprocess.check_output(["sh", "-c", "command -v git"], env=store.env, text=True)
    for name, last in (("git", f'exec {real.strip()} "$@"'), ("tool", "echo tool 1")):
        seen = store.path / f"{name}-saw"
        file = tools / name
        file.write_text(f"#!/bin/sh\nenv >> '{seen}'\n{last}\n", encoding="utf-8")
        file.chmod(0o755)
    declare(store, probe=tools / "tool")
    (store.path / "tool-saw").unlink()
    store.env["PATH"] = f"{tools}{os.pathsep}{store.env['PATH']}"
    store.env["BUILD_STORE_TOKEN"] = TOKEN
    watch(store.host)
    if command == "write":
        store.page([])
    wanted = {"lookup": "use", "write": "stored"}[command]
    assert store.call(command, **chosen(store)) == {"decision": wanted}
    for name in ("git", "tool"):
        text = (store.path / f"{name}-saw").read_text(encoding="utf-8")
        assert "ImageVersion=" in text
        assert TOKEN not in text
        assert "BUILD_STORE_TOKEN" not in text
    assert set(store.host.tokens) == {f"Bearer {TOKEN}"}


# The folder of the programs.


@pytest.fixture
def stale(store):  # noqa: F811
    """Programs of another build, each as long as the one of this build."""
    store.page([])
    folder = store.path / "stale"
    folder.mkdir()
    for name, data in PROGRAMS.items():
        (folder / name).write_bytes(b"x" * len(data))
    return folder


@pytest.mark.parametrize("end", ["", "/", "/."])
def test_a_link_to_programs_is_not_packed(store, stale, end):  # noqa: F811
    alias = store.path / "alias"
    alias.symlink_to(stale)
    store.skip(programs=f"{alias}{end}")


@pytest.mark.parametrize("kind", ["link", "folder", "changed", "in-place"])
def test_programs_swapped_before_they_are_packed_are_not_stored(store, stale, kind):  # noqa: F811
    def swap():
        if kind == "changed":
            (stale / "ragon").replace(store.programs / "ragon")
            return
        if kind == "in-place":
            (store.programs / "ragon").write_bytes((stale / "ragon").read_bytes())
            return
        store.programs.rename(store.path / "aside")
        if kind == "link":
            store.programs.symlink_to(stale)
        else:
            stale.rename(store.programs)

    watch(store.host).hooks["/artifacts?page=1"] = swap
    store.skip()


@pytest.mark.parametrize("back", [True, False], ids=["and-back", "for-good"])
@pytest.mark.parametrize("kind", ["link", "folder", "folder-above"])
def test_programs_swapped_while_they_are_packed_are_not_stored(
    store,  # noqa: F811
    stale,
    kind,
    back,
):
    """The swap is made in the command itself, at the moment it opens the first program."""
    place, aside = store.programs, store.path / "aside"
    if kind == "folder-above":
        # The folder of the programs itself is not touched then, only the way to it.
        for name, folder in (("job", store.programs), ("other", stale)):
            (store.path / name).mkdir()
            folder.rename(store.path / name / "programs")
        place, stale = store.path / "job", store.path / "other"
        store.programs = place / "programs"
    hook = store.path / "hook"
    hook.mkdir()
    (hook / "sitecustomize.py").write_text(
        f"""
import os, sys
programs, stale, aside = {str(place)!r}, {str(stale)!r}, {str(aside)!r}
opened = []

def watch(event, args):
    if event != "open" or not str(args[0]).startswith(programs + os.sep):
        return
    opened.append(args[0])
    if len(opened) == 1:
        os.mkdir({str(hook / "swapped")!r})
        os.rename(programs, aside)
        os.symlink(stale, programs) if {kind == "link"} else os.rename(stale, programs)
    elif len(opened) == 2 and {back}:
        os.unlink(programs) if {kind == "link"} else os.rename(programs, stale)
        os.rename(aside, programs)

sys.addaudithook(watch)
""",
        encoding="utf-8",
    )
    store.env["PYTHONPATH"] = str(hook)
    store.skip()
    assert (hook / "swapped").exists()
