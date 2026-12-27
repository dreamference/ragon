"""What a machine gives back before an advisor stage starts (tracker #2897, #535).

The kernel is a stand-in: zoneinfo and meminfo files in the kernel's form, and two of its rules. `os.preadv`
ends a raised low watermark once free memory is down to it, and opening the ratio file puts the raise of that
moment into the fixed reserve. The stage is a real process that refuses as the engine does while the raise is
there or too little memory is available; the load, the front and the reads are the shipped ones.
"""

import builtins
import ctypes
import io
import json
import mmap
import os
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from collections.abc import Callable
from pathlib import Path

import pytest

from dreamference.advisor import ProcessAdvisorEngine, start_memory
from dreamference.advisor.stage_generator import StageGenerator
from dreamference.hardware import ModelDownloader, ModelMatrixRegistry
from dreamference.hardware.model_matrix_registry import DEFAULT_MODEL_ALIAS

pytestmark = pytest.mark.skipif(
    not Path("/proc/self/stat").exists(), reason="the DGX Spark's half runs on Linux"
)
MIB = 1 << 20
PAGE = os.sysconf("SC_PAGE_SIZE") if hasattr(os, "sysconf") else 4096
REFUSAL = "ragon-glm53-pair: refused: the stage plans 99891 MiB and must leave 10240 MiB available"
RATIO = "256\t256\t32\t0\t0\n"
STAGE = """#!{python}
import re, socket, sys, time
a = sys.argv
value = lambda flag: a[a.index(flag) + 1]
if any(int(n) for n in re.findall(r"boost +(\\d+)", open({zones!r}).read())):
    sys.exit({refusal!r})
if int(re.search(r"MemAvailable: +(\\d+)", open({meminfo!r}).read())[1]) < 98_000 * 1024:
    sys.exit({refusal!r})
if value("--stage") == "1":
    s = socket.create_server(("127.0.0.1", int(value("--listen"))))
    time.sleep(60)
elif "--out" in a:
    open(value("--out"), "a").write('{{"ids": [1, 2]}}\\n')
else:
    print('{{"ids": []}}', flush=True)
"""


class Kernel:
    """One machine's zones: the free memory, the watermark, its raise and what the reserve keeps, in MiB."""

    def __init__(self, folder: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        self.path = folder / "zoneinfo"
        self.free, self.low, self.raised = 200, 10, 0
        self.read, self.keeps = 0, False
        self.available, self.falls = 100_000, 0  # what each read takes from the available memory
        self.held = 0  # what the fixed reserve keeps of a raise that was up when the ratio was read
        self.reads: list[int] = []  # the raise at each read of the ratio
        self.returns: list[int] = []  # raises that come back just before a read of it
        self.locked = False
        self.ratio = folder / "lowmem_reserve_ratio"
        self.ratio.write_text(RATIO)
        self.meminfo = folder / "meminfo"
        self.real = os.preadv
        self.opened = io.open
        monkeypatch.setattr(os, "preadv", self.preadv)
        monkeypatch.setattr(io, "open", self.open)
        monkeypatch.setattr(builtins, "open", self.open)
        monkeypatch.setattr(start_memory, "RESERVE_RATIO", self.ratio, raising=False)
        monkeypatch.setattr(start_memory, "ZONEINFO", self.path)
        monkeypatch.setattr(start_memory, "MEMINFO", self.meminfo)
        monkeypatch.setattr(start_memory, "SETTLE_S", 0.2)
        self.write()

    def set(self, raised: int) -> None:
        self.raised = raised
        self.write()

    def write(self) -> None:
        pages = MIB // PAGE
        low = (self.low + self.raised) * pages + 7
        reserve = 2 * self.low * pages + 8  # the small zone counts with its whole size, 8 pages
        reclaimable = 700 * pages
        # The file cache that gives this available memory by the kernel's sum of it.
        files = (self.available * pages + reserve + low - self.free * pages) - 5
        files -= reclaimable - min(reclaimable // 2, low)
        kb = PAGE // 1024
        self.meminfo.write_text(
            f"MemFree:        {(self.free * pages + 5) * kb} kB\n"
            f"MemAvailable:   {(self.available - self.held) * 1024} kB\nCached:   0 kB\n"
            f"Active(file):   {(files - 9) * kb} kB\nInactive(file): {9 * kb} kB\n"
            f"KReclaimable:   {reclaimable * kb} kB\nHugePages_Total:       0\n"
        )
        self.path.write_text(
            "Node 0, zone      DMA\n  per-node stats\n      nr_free_cma 9\n  pages free     5\n"
            "        boost    0\n        min      1\n        low      7\n        high     9\n"
            "        managed  8\n        protection: (0, 0, 100, 100)\n"
            f"Node 0, zone   Normal\n  pages free     {self.free * pages}\n"
            f"        boost    {self.raised * pages}\n        min      1\n"
            f"        low      {(self.low + self.raised) * pages}\n"
            f"        high     {(2 * self.low + self.raised) * pages}\n"
            f"        managed  {120_000 * pages}\n        protection: (0, 0, 0, 0)\n"
            "  pagesets\n    cpu: 0\n              count:    3\n              high:     223\n"
            "Node 0, zone  Movable\n  pages free     0\n        boost    0\n        min      0\n"
            "        low      0\n        high     32\n        managed  0\n"
            "        protection: (0, 0, 0, 0)\n"
        )

    def open(self, file, mode: str = "r", *rest, **more):
        if not isinstance(file, int) and Path(os.fsdecode(file)) == self.ratio:
            assert set(mode) <= set("rbt")  # never written
            if self.locked:
                raise PermissionError(13, "Permission denied", str(file))
            if self.ratio.exists():
                self.raised = self.returns.pop(0) if self.returns else self.raised
                self.reads.append(self.raised)
                self.held = self.raised
                self.write()
        return self.opened(file, mode, *rest, **more)

    def preadv(self, handle: int, buffers: list, offset: int) -> int:
        got = self.real(handle, buffers, offset)
        self.read += got
        self.available -= self.falls
        self.write()
        if self.read >= max(0, self.free - self.low - self.raised) * MIB and not self.keeps:
            self.set(0)
        return got


@pytest.fixture
def kernel(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Kernel:
    return Kernel(tmp_path, monkeypatch)


@pytest.fixture
def program(tmp_path: Path, kernel: Kernel) -> Path:
    path = tmp_path / "stage"
    path.write_text(
        STAGE.format(
            python=sys.executable,
            zones=str(kernel.path),
            meminfo=str(kernel.meminfo),
            refusal=REFUSAL,
        )
    )
    path.chmod(0o755)
    return path


@pytest.fixture
def engine(tmp_path: Path, program: Path):
    root = tmp_path / "advisor"
    (root / "model").mkdir(parents=True)
    (root / "link.key").write_text("k")
    (root / "link.peers").write_text("p")
    made = ProcessAdvisorEngine(root, lambda: "127.0.0.1", binary=str(program))
    made.port, made.link_port = _free_port(), _free_port()
    yield made
    made.unload()


def _free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def _normal_model(size: int = 4 * MIB) -> list[Path]:
    """The default model in the Hugging Face cache, its weights in the blob store as there."""
    repo = ModelMatrixRegistry.resolve_hf_repo(DEFAULT_MODEL_ALIAS).replace("/", "--")
    hub = ModelDownloader.get_hf_cache_dir() / f"models--{repo}"
    revision = ModelMatrixRegistry.pinned_revision(DEFAULT_MODEL_ALIAS) or "main"
    snapshot = hub / "snapshots" / revision
    snapshot.mkdir(parents=True)
    (hub / "blobs").mkdir()
    names = ["model-00001-of-00002.safetensors", "model-00002-of-00002.safetensors", "config.json"]
    for number, name in enumerate(names):
        blob = hub / "blobs" / str(number)
        with blob.open("wb") as handle:
            handle.write(b"w" * size)
            os.fsync(handle.fileno())
        (snapshot / name).symlink_to(blob)
    return [snapshot / name for name in names]


def _cached_pages(path: Path) -> int:
    """How many pages of the file are in the file cache."""
    with path.open("r+b") as handle, mmap.mmap(handle.fileno(), 0) as area:
        size = len(area)
        state = (ctypes.c_ubyte * (-(-size // PAGE)))()
        start = ctypes.c_char.from_buffer(area)
        libc = ctypes.CDLL(None, use_errno=True)
        failed = libc.mincore(
            ctypes.c_void_p(ctypes.addressof(start)), ctypes.c_size_t(size), state
        )
        del start
        assert not failed
        return sum(byte & 1 for byte in state)


def _dropped(monkeypatch: pytest.MonkeyPatch, before: Callable[[], object] = lambda: None) -> list:
    """The files the kernel is asked to drop, by their real path."""
    asked: list[Path] = []
    real = os.posix_fadvise

    def fadvise(handle: int, offset: int, length: int, advice: int) -> None:
        before()
        assert (offset, length, advice) == (0, 0, os.POSIX_FADV_DONTNEED)
        asked.append(Path(f"/proc/self/fd/{handle}").readlink())
        real(handle, offset, length, advice)

    monkeypatch.setattr(os, "posix_fadvise", fadvise)
    return asked


def _log(engine: ProcessAdvisorEngine) -> str:
    return (engine.root / "engine.log").read_text()


def test_half_1_starts_on_a_machine_with_a_leftover_raise(engine, kernel) -> None:
    kernel.set(4520 // 8)  # above the limit; the numbers are small so that the read is
    kernel.free = 900
    kernel.write()
    engine.load(engine.root / "model", 1)
    assert kernel.raised == 0
    assert "raised low watermark went from 565 to 0 MiB" in _log(engine)
    assert len(_log(engine).splitlines()) == 1


def test_the_read_ends_where_the_raise_does(engine, kernel) -> None:
    kernel.free = 900
    kernel.set(600)
    engine.load(engine.root / "model", 1)
    needed = (900 - 10 - 600) * MIB
    assert needed <= kernel.read < needed + start_memory.READ_STEP
    assert not [p for p in engine.root.iterdir() if p.name.startswith("tmp")]


def test_a_raise_that_stays_is_named_with_a_way_out_that_needs_no_root(engine, kernel) -> None:
    kernel.keeps = True
    kernel.set(4520)
    began = time.monotonic()
    with pytest.raises(RuntimeError) as refused:
        engine.load(engine.root / "model", 1)
    said = str(refused.value)
    assert (
        "The stage needs 99891 MiB and must leave 10240 MiB free" in said
    )  # the engine's own check still decides
    assert "still holds 4520 MiB of this machine's memory back" in said
    assert "A restart of the machine ends that" in said
    assert not any(word in said for word in ("sudo", "sysctl", "as root"))
    assert kernel.read <= start_memory.READ_MARGIN
    assert time.monotonic() - began < 20
    assert not (engine.root / "engine.pid").exists()


def test_the_read_is_bounded_in_time(engine, kernel, monkeypatch) -> None:
    monkeypatch.setattr(start_memory, "READ_LIMIT_S", 0.0)
    kernel.set(4520)
    with pytest.raises(RuntimeError, match="still holds 4520 MiB"):
        engine.load(engine.root / "model", 1)
    assert kernel.read == 0


@pytest.mark.parametrize("raised", [0, 136, 512])
def test_a_clean_machine_reads_nothing_logs_nothing_and_loses_no_time(
    engine, kernel, raised
) -> None:
    kernel.set(raised)
    began = time.monotonic()
    assert engine.memory.give_back(pytest.fail) == ""
    assert time.monotonic() - began < 1.0
    assert kernel.read == 0


def test_a_system_without_the_list_of_zones_starts_as_before(engine, kernel) -> None:
    kernel.path.write_text("boost\nlow x\n")
    assert engine.memory.give_back(pytest.fail) == ""
    kernel.path.unlink()
    assert engine.memory.give_back(pytest.fail) == ""


def test_the_raise_goes_before_the_files_and_both_before_the_stage(
    engine, kernel, monkeypatch
) -> None:
    files = _normal_model()
    kernel.set(600)
    advisor = engine.root / "model" / "a.safetensors"
    advisor.write_bytes(b"a" * MIB)
    seen: list[int] = []
    asked = _dropped(monkeypatch, lambda: seen.append(kernel.raised))

    def spawn(argv: list[str], log: Path) -> int:
        assert asked == [path.resolve() for path in files[:2]]  # weights only, never the advisor's
        raise RuntimeError("far enough")

    engine._spawn = spawn
    with pytest.raises(RuntimeError, match="far enough"):
        engine.load(engine.root / "model", 1)
    assert seen == [0, 0]


def test_the_normal_models_weights_are_out_of_the_cache_when_the_stage_starts(
    engine, kernel
) -> None:
    files = _normal_model()
    advisor = engine.root / "model" / "a.safetensors"
    with advisor.open("wb") as handle:
        handle.write(b"a" * MIB)
        os.fsync(handle.fileno())
    os.posix_fadvise(probe := os.open(advisor, os.O_RDONLY), 0, 0, os.POSIX_FADV_DONTNEED)
    os.close(probe)
    if _cached_pages(advisor):
        pytest.skip("this file system keeps every file in memory")
    advisor.read_bytes()
    assert _cached_pages(files[0]) and _cached_pages(files[1])
    engine.load(engine.root / "model", 1)
    assert [_cached_pages(path) for path in files[:2]] == [0, 0]
    assert _cached_pages(files[2]) and _cached_pages(advisor)


def test_the_log_says_how_much_of_the_normal_model_was_given_back(
    engine, kernel, monkeypatch
) -> None:
    _normal_model()
    sizes = iter([30_000 * MIB, 9_904 * MIB])
    monkeypatch.setattr(start_memory.StartMemory, "_cached", lambda cls=None: next(sizes))
    engine.load(engine.root / "model", 1)
    assert _log(engine) == (
        "Memory given back before the start: 20096 MiB of the normal model's files left the file cache.\n"
    )


def test_a_file_that_is_missing_locked_or_still_mapped_is_no_error(
    engine, kernel, monkeypatch
) -> None:
    files = _normal_model()
    files[0].resolve().unlink()
    real = os.open

    def opened(path, flags, *rest, **more):
        if Path(path) == files[1]:
            raise PermissionError(path)
        return real(path, flags, *rest, **more)

    monkeypatch.setattr(os, "open", opened)
    engine.load(engine.root / "model", 1)
    monkeypatch.setattr(os, "open", real)
    engine.unload()
    with files[1].open("rb") as handle, mmap.mmap(handle.fileno(), 0, prot=mmap.PROT_READ) as area:
        assert area[0] == ord("w")
        engine.load(engine.root / "model", 1)


def test_a_folder_that_takes_no_file_does_not_stop_the_start(engine, kernel) -> None:
    kernel.set(600)
    engine.memory.scratch = engine.root / "gone"
    said: list[str] = []
    assert "still holds 600 MiB" in engine.memory.give_back(said.append)
    assert "from 600 to 600 MiB" in said[0]


def _ask(port: int) -> tuple[int, dict]:
    body = json.dumps({"messages": [{"role": "user", "content": "q"}]}).encode()
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}/v1/chat/completions",
        body,
        {"Content-Type": "application/json"},
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as answer:
            return answer.status, json.load(answer)
    except urllib.error.HTTPError as error:
        return error.code, json.load(error)


def test_half_0_ends_a_raise_before_the_stage_of_each_question(
    engine, kernel, program, monkeypatch, capfd
) -> None:
    """The shipped front, run in this process so that the kernel's stand-in reaches it."""
    from dreamference.advisor import http_server
    from dreamference.advisor.advisor_http_server import AdvisorHttpServer
    from dreamference.advisor.stage_hello import StageHello

    monkeypatch.setattr(StageHello, "answered", lambda self, timeout: True)  # half 1 is there
    started: list[AdvisorHttpServer] = []
    monkeypatch.setattr(AdvisorHttpServer, "serve_forever", lambda self: started.append(self))
    monkeypatch.setattr("signal.signal", lambda *_: None)
    model = engine.root / "model"
    command = engine.command(engine.argv(model, 0), model, 0)
    monkeypatch.setattr(StageGenerator, "_decode_ids", staticmethod(lambda ckpt, ids: "advice"))
    http_server.main(command[3:])
    server = started[0]
    server.generator.scratch = None
    threading.Thread(target=server.httpd.serve_forever, daemon=True).start()
    try:
        kernel.free = 900
        for _ in range(2):  # the first answer's stage may leave the next raise
            kernel.set(600)
            assert _ask(server.port)[0] == 200
            assert kernel.raised == 0
        kernel.keeps = True
        kernel.set(600)
        status, body = _ask(server.port)
        assert status == 503 and "still holds 600 MiB" in body["error"]
    finally:
        server.httpd.shutdown()
        server.httpd.server_close()
    assert capfd.readouterr().err.count("Memory given back before the start") == 3


def test_a_streamed_answer_ends_a_raise_before_its_stage_too(
    engine, kernel, program, tmp_path, monkeypatch
) -> None:
    from test_advisor_real import _tokenizer_json

    _tokenizer_json(tmp_path / "tokenizer.json")
    kernel.set(600)
    near, far = socket.socketpair()
    with near, far:
        generator = StageGenerator(
            [str(program), "--stage", "0"], tmp_path, memory=start_memory.StartMemory(tmp_path)
        )
        assert list(generator.stream([{"role": "user", "content": "q"}], 5, near)) == []
    assert kernel.raised == 0


def test_no_read_starts_when_little_memory_is_available(engine, kernel) -> None:
    """A server that still runs here is not pushed towards the guards that end it."""
    kernel.available = 16_383
    kernel.set(600)
    said: list[str] = []
    assert "still holds 600 MiB" in engine.memory.give_back(said.append)
    assert kernel.read == 0


def test_the_read_stops_when_the_available_memory_falls_to_the_floor(engine, kernel) -> None:
    kernel.free, kernel.available, kernel.falls = 9_000, 17_000, 300
    kernel.keeps = True
    kernel.set(600)
    assert "still holds 600 MiB" in engine.memory.give_back(lambda line: None)
    assert kernel.read == 3 * start_memory.READ_STEP  # 17,000 less 3 x 300 is below 16,384


def test_the_read_shrinks_with_the_free_memory(engine, kernel) -> None:
    """What another program takes meanwhile is not read as well."""
    kernel.free = 50_000
    kernel.keeps = True
    kernel.set(600)
    real = kernel.preadv

    def taken(handle: int, buffers: list, offset: int) -> int:
        kernel.free = 100
        return real(handle, buffers, offset)

    os.preadv = taken  # the kernel fixture puts the real one back
    assert "still holds 600 MiB" in engine.memory.give_back(lambda line: None)
    assert kernel.read <= start_memory.READ_MARGIN + 2 * start_memory.READ_STEP


def test_a_reserve_that_kept_a_raise_is_worked_out_anew_before_half_1_starts(
    engine, kernel
) -> None:
    """The raise is over, and `sysctl -a` had read the ratio while it was up."""
    kernel.held = 4519
    kernel.write()
    engine.load(engine.root / "model", 1)
    assert kernel.reads == [0]
    assert kernel.read == 0  # no raise to end
    assert _log(engine) == (
        "Memory given back before the start: the kernel's fixed reserve gave back 4519 MiB "
        "that it had kept from an earlier raise.\n"
    )


def test_a_reserve_that_kept_a_raise_is_worked_out_anew_before_half_0_answers(
    engine, kernel, program, tmp_path
) -> None:
    kernel.held = 4519
    kernel.write()
    generator = StageGenerator(
        [str(program), "--stage", "0"],
        tmp_path,
        decode=lambda ckpt, ids: "advice",
        memory=start_memory.StartMemory(tmp_path),
    )
    assert generator.complete([{"role": "user", "content": "q"}], 5) == "advice"
    assert kernel.reads == [0]


def test_the_figures_of_a_real_machine_show_what_its_reserve_kept(engine, kernel) -> None:
    """Recorded on a DGX Spark, in whole MiB: 4,519 came back when the ratio was read there."""
    zones = [(7638, 158414, 123925), (0, 0, 0), (1529835, 31724892, 0), (32, 0, 0), (0, 0, 0)]
    kernel.path.write_text(
        "".join(
            f"  pages free 1\n boost 0\n low {899840 if high > 9999 else 0}\n high {high}\n"
            f" managed {managed}\n protection: (0, 0, {kept}, {kept}, {kept})\n"
            for high, managed, kept in zones
        )
    )

    def counters(available: int) -> None:
        kernel.meminfo.write_text(
            f"MemFree: {15330 * 1024} kB\nMemAvailable: {available * 1024} kB\n"
            f"Active(file): {34449 * 1024} kB\nInactive(file): 0 kB\nKReclaimable: {743 * 1024} kB\n"
        )

    counters(35_628)
    kernel.write = lambda: counters(40_147)  # what the read of the ratio changes
    said: list[str] = []
    assert engine.memory.give_back(said.append) == ""
    assert kernel.reads == [0]
    assert "gave back 4517 MiB" in said[0]  # the parts were recorded rounded down


@pytest.mark.parametrize("raised", [136, 4520])
def test_a_raise_that_is_up_ends_before_the_reserve_is_worked_out_anew(
    engine, kernel, raised
) -> None:
    kernel.held = 4519
    kernel.set(raised)
    engine.load(engine.root / "model", 1)
    assert kernel.reads == [0]  # one read, and no raise was up at it
    assert (kernel.raised, kernel.held) == (0, 0)


@pytest.mark.parametrize("raised", [136, 4520])
def test_the_ratio_is_not_read_while_a_raise_stays(engine, kernel, raised) -> None:
    kernel.held, kernel.keeps = 4519, True
    kernel.set(raised)
    with pytest.raises(RuntimeError) as refused:
        engine.load(engine.root / "model", 1)
    assert kernel.reads == []
    held = 4519 + (raised if raised > 512 else 0)
    assert f"still holds {held} MiB of this machine's memory back" in str(refused.value)
    assert "a fixed reserve that kept an earlier raise" in str(refused.value)


def test_a_raise_that_comes_back_at_the_read_is_ended_and_the_ratio_read_once_more(
    engine, kernel
) -> None:
    kernel.held, kernel.returns = 4519, [4520]
    kernel.write()
    engine.load(engine.root / "model", 1)
    assert kernel.reads == [4520, 0]
    assert (kernel.raised, kernel.held) == (0, 0)


def test_the_ratio_is_read_twice_at_most(engine, kernel) -> None:
    kernel.held, kernel.returns = 4519, [4520] * 9
    kernel.write()
    with pytest.raises(RuntimeError, match="still holds 9040 MiB"):
        engine.load(engine.root / "model", 1)
    assert kernel.reads == [4520, 4520]


@pytest.mark.parametrize("why", ["missing", "locked"])
def test_a_reserve_that_stays_is_named_with_a_way_out_that_needs_no_root(
    engine, kernel, why
) -> None:
    kernel.held, kernel.locked = 4519, why == "locked"
    kernel.write()
    if why == "missing":
        kernel.ratio.unlink()
    with pytest.raises(RuntimeError) as refused:
        engine.load(engine.root / "model", 1)
    said = str(refused.value)
    assert (
        "The stage needs 99891 MiB and must leave 10240 MiB free" in said
    )  # the start went on, and the engine's check decided
    assert "still holds 4519 MiB of this machine's memory back" in said
    assert "a fixed reserve that kept an earlier raise" in said
    assert "A restart of the machine ends that" in said
    assert not any(word in said for word in ("sudo", "sysctl", "as root", "lowmem"))
    assert kernel.reads == []


def test_the_next_start_does_not_read_the_ratio_again(engine, kernel) -> None:
    kernel.held = 4519
    kernel.write()
    assert engine.memory.give_back(lambda line: None) == ""
    assert engine.memory.give_back(pytest.fail) == ""  # nothing is held any more
    assert kernel.reads == [0]


@pytest.mark.parametrize(("raised", "held"), [(0, 0), (136, 0), (512, 0), (0, 512)])
def test_the_ratio_is_not_read_when_nothing_is_held(engine, kernel, raised, held) -> None:
    kernel.held = held
    kernel.set(raised)
    assert engine.memory.give_back(pytest.fail) == ""
    assert kernel.reads == [] and kernel.read == 0


@pytest.mark.parametrize("name", ["MemFree", "MemAvailable", "Active(file)", "KReclaimable"])
def test_the_ratio_is_not_read_when_a_counter_is_missing(engine, kernel, name) -> None:
    kernel.held = 4519
    kernel.write()
    kernel.meminfo.write_text(kernel.meminfo.read_text().replace(f"{name}:", "Other:"))
    assert engine.memory.give_back(pytest.fail) == ""
    assert kernel.reads == []


def test_a_file_without_content_fills_the_file_cache(tmp_path: Path) -> None:
    """What the read rests on, asked of the real kernel: a hole's pages are cached like any others."""
    path = tmp_path / "empty"
    with path.open("wb") as handle:
        os.ftruncate(handle.fileno(), 8 * MIB)
    if subprocess.run(["stat", "-f", "-c", "%T", path], capture_output=True).stdout == b"tmpfs\n":
        pytest.skip("this file system keeps no cache beside its files")
    assert _cached_pages(path) == 0
    with path.open("rb") as handle:
        assert os.preadv(handle.fileno(), [bytearray(8 * MIB)], 0) == 8 * MIB
    assert _cached_pages(path) == 8 * MIB // PAGE
    assert path.stat().st_blocks == 0
