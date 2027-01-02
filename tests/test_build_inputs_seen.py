"""scripts/build_inputs_seen.py: what a finished compile read that .github/build-inputs.toml does not declare.

Every test runs the command on a made-up checkout, target folder, cargo home and toolchain. `Build` is a build
with nothing wrong, in the forms cargo 1.95 writes; each test changes one thing in it.
"""

import gzip
import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tomllib
from collections.abc import Callable
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "build_inputs_seen.py"
VALUE = "hush9f"  # stands in every value: it may never be shown
COMMIT = "4253de9faabb4e5c6d81d946a5e35a90f87347ee"
TRIPLE = "aarch64-unknown-linux-gnu"
LIST = """form = 1
shown_id = true
paths = ["demo-rs"]
environment = ["PROBE_MODE", "PROBE_UNSET"]

[targets.linux-arm64]
paths = ["only-linux"]
machine = { rustc = ["rustc", "-vV"], linker = ["ld", "-v"], library = ["ldd"], node = ["node"], python = ["py"] }

[targets.macos-arm64]
paths = ["only-mac"]
environment = ["ONLY_MAC"]
machine = { rustc = ["rustc", "-vV"], linker = ["ld", "-v"], library = ["sdk"], node = ["node"], python = ["py"] }
"""


def packed(crate: str, files: dict[str, str]) -> bytes:
    """A crate's archive as the registry serves it; the same files give the same bytes."""
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode="w") as archive:
        for name, text in files.items():
            member = tarfile.TarInfo(f"{crate}/{name}")
            member.size = len(text.encode())
            archive.addfile(member, io.BytesIO(text.encode()))
    return gzip.compress(data.getvalue(), mtime=0)


def checksum(crate: str) -> str:
    return hashlib.sha256(packed(crate, {"src/lib.rs": "x\n"})).hexdigest()


INDEX = "registry+https://github.com/rust-lang/crates.io-index"
LOCK = f"""version = 4

[[package]]
name = "md-5"
version = "0.10.6"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "{checksum("md-5-0.10.6")}"

[[package]]
name = "nucleo"
version = "0.5.0"
source = "git+https://example.com/nucleo.git?rev={COMMIT}#{COMMIT}"

[[package]]
name = "probe-one"
version = "0.1.0"

[[package]]
name = "serde"
version = "1.0.1"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "{checksum("serde-1.0.1")}"
"""


def put(path: Path, text: str = "x\n") -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return path


def blanks(path: str | Path) -> str:
    """A path as the compiler writes it into a .d file."""
    return str(path).replace(" ", "\\ ")


class Build:
    """A finished build for one target, with every kind of allowed file and name in it."""

    def __init__(self, top: Path) -> None:
        self.top = top.resolve()
        self.repo = self.top / "checkout"
        self.cargo = self.top / "cargo-home"
        self.toolchain = self.top / "toolchain"
        self.target = self.repo / "target"
        self.out = self.target / TRIPLE / "release"
        self.registry = self.cargo / "registry/src/index.crates.io-1949cf8c6b5b557f"
        self.git = self.cargo / "git/checkouts/nucleo-0a1b2c3d4e5f6071"
        self.started = put(self.top / "started", "")
        os.utime(self.started, (1_000_000, 1_000_000))
        self.list = put(self.repo / ".github/build-inputs.toml", LIST)
        self.lock = put(self.repo / "demo-rs/Cargo.lock", LOCK)
        put(self.repo / "demo-rs/Cargo.toml", '[workspace]\nmembers = ["one"]\n')
        put(
            self.repo / "demo-rs/one/Cargo.toml",
            '[package]\nname = "probe-one"\nversion = "0.1.0"\n[lib]\nname = "probe"\n',
        )
        for name in (
            "demo-rs/one/src/lib.rs",
            "demo-rs/one/build.rs",
            "demo-rs/shared/c d.txt",
            "outside/x y.txt",
        ):
            put(self.repo / name)
        for name in ("only-linux/a.txt", "only-mac/a.txt", "demo-rs-extra/a.txt"):
            put(self.repo / name)
        # The build script: compiled for the host, run for the target.
        self.dep(self.target / "release/build/probe-one-55/build_script_build-55", ["one/build.rs"])
        self.script = put(
            self.out / "build/probe-one-66/output",
            "cargo:rerun-if-changed=../shared/c d.txt\ncargo::rerun-if-changed=build.rs\n"
            "cargo:rerun-if-env-changed=PROBE_MODE\ncargo::rerun-if-env-changed=TARGET\n"
            f"cargo::rustc-env=MADE_HERE={VALUE}\nplain words {VALUE}\n",
        )
        made = put(self.script.parent / "out/gen.rs")
        put(self.script.parent / "root-output", str(made.parent))
        core = put(self.toolchain / "lib/rustlib/src/rust/library/core/src/lib.rs")
        self.probe = self.dep(
            self.out / "deps/libprobe-11.rlib",
            [
                "one/src/lib.rs",
                "one/src/../../shared/c d.txt",
                str(made),
                str(core),
                "../only-linux/a.txt",
            ],
            [
                "CARGO_PKG_VERSION=0.1.0",
                f"OUT_DIR={made.parent}",
                f"MADE_HERE={VALUE}",
                f"PROBE_MODE={VALUE}",
                "PROBE_UNSET",
            ],
        )
        for crate in ("md-5-0.10.6", "serde-1.0.1"):
            self.unpack(crate, {"src/lib.rs": "x\n"})
        self.serde = self.dep(
            self.out / "deps/libserde-22.rlib", [str(put(self.registry / "serde-1.0.1/src/lib.rs"))]
        )
        # The library of md-5 is called md5: the folder says which crate it is, not the name of the .d file.
        self.dep(
            self.out / "deps/libmd5-33.rlib", [str(put(self.registry / "md-5-0.10.6/src/lib.rs"))]
        )
        self.dep(
            self.out / "deps/libnucleo-44.rlib", [str(put(self.git / COMMIT[:7] / "src/lib.rs"))]
        )
        # Cargo's own summary: one line, whole paths, nothing after it.
        summary = put(self.out / "libprobe.rlib")
        source = self.repo / "demo-rs/shared/c d.txt"
        self.summary = put(self.out / "libprobe.d", f"{blanks(summary)}: {blanks(source)}\n")

    def dep(self, product: Path, sources: list[str], names: list[str] | None = None) -> Path:
        """Write a compiler's .d file as rustc does, and the product it speaks of."""
        put(product)
        path = product.with_name(product.name.removeprefix("lib").removesuffix(".rlib") + ".d")
        words = [blanks(source) for source in sources]
        rules = "".join(f"{blanks(target)}: {' '.join(words)}\n\n" for target in (path, product))
        phony = "".join(f"{word}:\n" for word in words)
        return put(
            path, rules + phony + "".join(f"\n# env-dep:{name}" for name in names or []) + "\n"
        )

    def archive(self, crate: str) -> Path:
        return self.cargo / "registry/cache" / self.registry.name / f"{crate}.crate"

    def unpack(self, crate: str, files: dict[str, str]) -> str:
        """Fetch a crate: its archive, its unpacked files and cargo's own mark. Gives the sum."""
        for name, text in {**files, ".cargo-ok": '{"v":1}'}.items():
            put(self.registry / crate / name, text)
        data = packed(crate, files)
        self.archive(crate).parent.mkdir(parents=True, exist_ok=True)
        self.archive(crate).write_bytes(data)
        return hashlib.sha256(data).hexdigest()

    def scripted(self, name: str, version: str, text: str = "", runs: int = 1) -> list[Path]:
        """Add a registry crate with a build script, and the records cargo keeps of it."""
        crate = f"{name}-{version}"
        files = {"src/lib.rs": "x\n", "build.rs": "x\n", "src/deep/a.txt": "x\n"}
        entry = f'\n[[package]]\nname = "{name}"\nversion = "{version}"\nsource = "{INDEX}"\n'
        known = self.lock.read_text(encoding="utf-8").split("\n[[package]]")
        kept = [part for part in known if f'name = "{name}"\nversion = "{version}"\n' not in part]
        total = self.unpack(crate, files)
        put(self.lock, "\n[[package]]".join(kept) + f'{entry}checksum = "{total}"\n')
        root = self.registry / crate
        self.dep(self.out / f"deps/lib{name}-{version}.rlib", [str(root / "src/lib.rs")])
        unit = f"{name}-{hashlib.sha256(crate.encode()).hexdigest()[:16]}"
        host = self.target / "release"
        self.dep(host / f"build/{unit}/build_script_build-{unit[-16:]}", [str(root / "build.rs")])
        number = int(unit[-16:], 16)
        put(
            host / f".fingerprint/{unit}/build-script-build-script-build",
            number.to_bytes(8, "little").hex(),
        )
        outputs = []
        for run_number in range(runs):
            ran = f"{name}-{hashlib.sha256(f'{crate} {run_number}'.encode()).hexdigest()[:16]}"
            record = {"deps": [[7, "other", False, 8], [9, "build_script_build", False, number]]}
            put(
                self.out / f".fingerprint/{ran}/run-build-script-build-script-build.json",
                json.dumps(record),
            )
            outputs.append(put(self.out / f"build/{ran}/output", text))
        return outputs

    def record(self, output: Path) -> Path:
        """What cargo keeps about the run that wrote this output."""
        folder = self.out / ".fingerprint" / output.parent.name
        return folder / "run-build-script-build-script-build.json"

    def reads(self, *sources: str | Path, names: tuple[str, ...] = ()) -> None:
        """One more compile of the crate serde, which also read these files and names."""
        first = str(self.registry / "serde-1.0.1/src/lib.rs")
        self.dep(self.out / "deps/libserde-77.rlib", [first, *map(str, sources)], list(names))

    def says(self, line: str) -> None:
        self.script.write_text(
            self.script.read_text(encoding="utf-8") + line + "\n", encoding="utf-8"
        )

    def arguments(self) -> list[str]:
        pairs = {
            "--repo": self.repo,
            "--target": "linux-arm64",
            "--target-dir": self.target,
            "--lock": self.lock,
            "--cargo-home": self.cargo,
            "--toolchain": self.toolchain,
            "--started": self.started,
        }
        return [str(word) for pair in pairs.items() for word in pair]


def run(arguments: list[str], cwd: Path, **names: str) -> tuple[int, str, str]:
    if not SCRIPT.is_file():
        pytest.fail(
            "scripts/build_inputs_seen.py is missing: nothing says what a compile really read",
            pytrace=False,
        )
    environment = {
        "PATH": os.environ["PATH"],
        "HOME": str(cwd),
        "PROBE_MODE": VALUE,
        "OTHER_MODE": VALUE,
        **names,
    }
    done = subprocess.run(
        [sys.executable, str(SCRIPT), *arguments],
        cwd=cwd,
        env=environment,
        capture_output=True,
        timeout=60,
    )
    out, err = done.stdout.decode(), done.stderr.decode()
    assert VALUE not in out + err, "a value was printed"
    assert "Traceback" not in err, err
    return done.returncode, out, err


def refused(result: tuple[int, str, str], *words: str) -> None:
    code, out, err = result
    assert (code, out) == (2, ""), (code, out, err)
    for word in words:
        assert word in err


@pytest.fixture
def build(tmp_path: Path) -> Build:
    return Build(tmp_path)


def test_a_build_that_read_only_what_is_allowed_is_green(build: Build) -> None:
    assert run(build.arguments(), build.top) == (0, "", "")


def test_an_undeclared_file_and_an_undeclared_name_are_red(build: Build) -> None:
    build.reads("../outside/x y.txt", names=(f"OTHER_MODE={VALUE}=1\\n# env-dep:INNER={VALUE}",))
    code, out, _ = run(build.arguments(), build.top)
    assert (code, out) == (1, "undeclared file: outside/x y.txt\nundeclared name: OTHER_MODE\n")


FORMS: dict[str, tuple[Callable[[Build], object], str]] = {
    "a name that was not set": (lambda b: b.reads(names=("OTHER_MODE",)), "name: OTHER_MODE"),
    "a setting of cargo's that cargo does not make": (
        lambda b: b.reads(names=(f"CARGO_HTTP_PROXY={VALUE}",)),
        "name: CARGO_HTTP_PROXY",
    ),
    "a name of another target": (lambda b: b.reads(names=("ONLY_MAC",)), "name: ONLY_MAC"),
    "script, file, old spelling": (
        lambda b: b.says("cargo:rerun-if-changed=../../outside/x y.txt"),
        "file: outside/x y.txt",
    ),
    "script, file, new spelling": (
        lambda b: b.says("cargo::rerun-if-changed=../../outside/x y.txt"),
        "file: outside/x y.txt",
    ),
    "script, a folder above the declared one": (
        lambda b: b.says("cargo:rerun-if-changed=../.."),
        "file: .",
    ),
    "script, name, old spelling": (
        lambda b: b.says("cargo:rerun-if-env-changed=OTHER_MODE"),
        "name: OTHER_MODE",
    ),
    "script, name, new spelling": (
        lambda b: b.says("cargo::rerun-if-env-changed=OTHER_MODE"),
        "name: OTHER_MODE",
    ),
    "a helper compiled for the machine that builds": (
        lambda b: b.dep(b.target / "release/deps/libserde-99.rlib", ["../outside/x y.txt"]),
        "file: outside/x y.txt",
    ),
    "a continued line": (
        lambda b: put(
            b.summary, f"{b.out}/libprobe.rlib: \\\n  {b.lock} \\\n  {b.repo}/outside/x\\ y.txt\n"
        ),
        "file: outside/x y.txt",
    ),
    "only the second of two targets": (
        lambda b: put(
            b.summary,
            f"{b.out}/libprobe.rlib: {b.lock}\n{b.out}/libprobe.rlib: {b.repo}/outside/x\\ y.txt\n",
        ),
        "file: outside/x y.txt",
    ),
}


@pytest.mark.parametrize("form", FORMS)
def test_every_form_of_a_read_is_seen(build: Build, form: str) -> None:
    change, line = FORMS[form]
    change(build)
    code, out, _ = run(build.arguments(), build.top)
    assert (code, out) == (1, f"undeclared {line}\n")


def link(path: Path, to: Path) -> Path:
    path.symlink_to(to)
    return path


# Each gives the path that is read and the place that must be named.
PLACES: dict[str, Callable[[Build], tuple[Path, Path]]] = {
    "a folder whose name only begins like a declared one": lambda b: (
        (b.repo / "demo-rs-extra/a.txt",) * 2
    ),
    "a file of another target": lambda b: (b.repo / "only-mac/a.txt",) * 2,
    "out of a declared folder by ..": lambda b: (
        b.repo / "demo-rs/../outside/x y.txt",
        b.repo / "outside/x y.txt",
    ),
    "out of a declared folder by a link": lambda b: (
        link(b.repo / "demo-rs/away", b.repo / "outside") / "x y.txt",
        b.repo / "outside/x y.txt",
    ),
    "an undeclared link to a declared file": lambda b: (
        (link(b.repo / "outside/in.txt", b.lock),) * 2
    ),
    "outside of everything": lambda b: (put(b.top / "system/a.h"),) * 2,
    "the cargo home, but no crate": lambda b: (put(b.cargo / "config.toml"),) * 2,
    "a version that the lock does not have": lambda b: (
        (put(b.registry / "serde-1.0.10/src/lib.rs"),) * 2
    ),
    "another commit of a crate from git": lambda b: (put(b.git / "0000000/src/lib.rs"),) * 2,
}


@pytest.mark.parametrize("place", PLACES)
def test_a_path_is_judged_by_where_it_ends(build: Build, place: str) -> None:
    read, named = PLACES[place](build)
    build.reads(read)
    shown = named.relative_to(build.repo) if named.is_relative_to(build.repo) else named
    code, out, _ = run(build.arguments(), build.top)
    assert (code, out) == (1, f"undeclared file: {shown.as_posix()}\n")


def test_a_registry_crate_without_a_checksum_is_red(build: Build) -> None:
    build.lock.write_text(
        LOCK.replace(f'checksum = "{checksum("serde-1.0.1")}"\n', ""), encoding="utf-8"
    )
    code, out, _ = run(build.arguments(), build.top)
    assert (code, out) == (1, f"undeclared file: {build.registry}/serde-1.0.1/src/lib.rs\n")


def cut(path: Path, mark: str, after: str = "") -> None:
    """Keep the file up to the mark, as a stopped writer leaves it."""
    head, found, _ = path.read_text(encoding="utf-8").partition(mark)
    assert found
    path.write_text(head + after, encoding="utf-8")


def older(path: Path) -> None:
    os.utime(path, (999_999, 999_999))


# What makes the evidence incomplete or not this build's, and the words the refusal must hold.
GAPS: dict[str, tuple[Callable[[Build], object], str]] = {
    "no .d file at all": (lambda b: [path.unlink() for path in b.target.rglob("*.d")], "target"),
    "no target folder": (lambda b: shutil.rmtree(b.target), "target"),
    "an empty .d file": (lambda b: put(b.serde, ""), "serde-22.d"),
    "cut inside a value": (
        lambda b: cut(b.probe, "\n# env-dep:PROBE_MODE", f"\n# env-dep:X={VALUE}"),
        "probe-11.d",
    ),
    "cut before the list of sources": (lambda b: cut(b.serde, "\n\n", "\n"), "serde-22.d"),
    "a line that is no rule": (lambda b: put(b.summary, f"{VALUE}\n"), "libprobe.d"),
    "not text": (lambda b: b.serde.write_bytes(b"\xff\xfe: \x80\n"), "serde-22.d"),
    "a .d file that cannot be read": (
        lambda b: link(b.out / "deps/gone-88.d", b.top / "nowhere"),
        "gone-88.d",
    ),
    "a source that is no longer there": (
        lambda b: (b.repo / "demo-rs/one/src/lib.rs").unlink(),
        "lib.rs",
    ),
    "a crate without .d file": (lambda b: b.serde.unlink(), "serde 1.0.1"),
    "only its build script has one": (lambda b: b.probe.unlink(), "probe-one 0.1.0"),
    "a second version without .d file": (
        lambda b: put(b.lock, LOCK + LOCK[LOCK.rindex("\n[[") :].replace("1.0.1", "0.9.0")),
        "serde 0.9.0",
    ),
    "a build script without output": (lambda b: b.script.unlink(), "probe-one-66"),
    "no lock": (lambda b: b.lock.unlink(), "Cargo.lock"),
    "a compile that was stopped": (
        lambda b: (b.out / "deps/libserde-22.rlib").unlink(),
        "serde-22",
    ),
    "a .d file of an older build": (lambda b: older(b.serde), "serde-22.d"),
    "an output of an older build": (lambda b: older(b.script), "probe-one-66"),
    "a made file of an older build": (lambda b: older(b.script.parent / "out/gen.rs"), "gen.rs"),
    "no start mark": (lambda b: b.started.unlink(), "started"),
    "two targets in one folder": (
        lambda b: shutil.copytree(b.out, b.target / "x86_64-unknown-linux-gnu/release"),
        "x86_64-unknown-linux-gnu",
    ),
    "two profiles in one folder": (
        lambda b: shutil.copytree(b.out, b.out.parent / "debug"),
        "debug",
    ),
    "no list": (lambda b: b.list.unlink(), "build-inputs.toml"),
    "a list of a later form": (lambda b: put(b.list, LIST.replace("form = 1", "form = 2")), "form"),
    "a key nobody knows": (lambda b: put(b.list, f'extra = "{VALUE}"\n{LIST}'), "extra"),
    "a list without this target": (
        lambda b: put(b.list, LIST.replace("linux-arm64", "linux-x64")),
        "linux-arm64",
    ),
}


@pytest.mark.parametrize("gap", GAPS)
def test_what_it_cannot_tell_is_refused_even_beside_an_undeclared_file(
    build: Build, gap: str
) -> None:
    change, word = GAPS[gap]
    build.says("cargo:rerun-if-changed=../../outside/x y.txt")
    change(build)
    refused(run(build.arguments(), build.top), word)


def test_a_crate_this_target_does_not_compile_is_left_out_only_when_the_caller_says_so(
    build: Build,
) -> None:
    put(build.lock, LOCK + LOCK[LOCK.rindex("\n[[") :].replace("serde", "windows-sys"))
    refused(run(build.arguments(), build.top), "windows-sys 1.0.1")
    crates = "md-5 0.10.6\nnucleo 0.5.0\nprobe-one 0.1.0\nserde 1.0.1\n"
    listed = [*build.arguments(), "--crates", str(put(build.top / "crates", crates))]
    assert run(listed, build.top) == (0, "", "")
    put(build.top / "crates", crates.replace("serde 1.0.1\n", ""))
    refused(
        run(listed, build.top), "serde 1.0.1"
    )  # compiled, but not on the caller's list: the list is wrong
    put(build.top / "crates", crates + "absent 2.0.0\n")
    refused(run(listed, build.top), "absent 2.0.0")


def test_the_same_build_gives_the_same_bytes_anywhere_and_nothing_is_written(
    tmp_path: Path,
) -> None:
    seen = []
    for name in ("first", "second place"):
        build = Build(tmp_path / name)
        sources = [put(build.repo / f"outside/{word}.txt") for word in ("b", "C", "ä", "a", "a b")]
        build.reads(*(sources if name == "first" else sources[::-1]), names=("ZED", "ABLE"))
        build.says("cargo:rerun-if-env-changed=ZED")
        before = sorted(build.top.rglob("*"))
        by_link = link(tmp_path / f"{name} link", build.repo)
        through = [word.replace(str(build.repo), str(by_link)) for word in build.arguments()]
        words = build.arguments()
        seen += [run(words, build.top, LC_ALL="C") for _ in range(2)]
        seen.append(run(through, tmp_path, LC_ALL="C.UTF-8"))
        seen.append(run(words[2:], build.repo, PYTHONHASHSEED="7"))  # --repo is the current folder
        assert sorted(build.top.rglob("*")) == before
    files = "".join(
        f"undeclared file: outside/{word}.txt\n" for word in ("C", "a b", "a", "b", "ä")
    )
    assert set(seen) == {(1, files + "undeclared name: ABLE\nundeclared name: ZED\n", "")}


def test_wrong_arguments_are_refused_by_name(build: Build) -> None:
    words = build.arguments()
    for more in (["--frob"], ["--target", "linux-arm64"], ["--crate", "x"], ["word"]):
        refused(run([*words, *more], build.top), more[0])
    for at in range(2, len(words), 2):  # each but --repo is needed
        refused(run(words[:at] + words[at + 2 :], build.top), words[at])


def test_a_script_sets_a_name_only_for_its_own_crate(build: Build) -> None:
    build.reads(names=(f"MADE_HERE={VALUE}",))
    assert run(build.arguments(), build.top) == (1, "undeclared name: MADE_HERE\n", "")


def test_a_script_without_rerun_directives_watches_its_package(build: Build) -> None:
    build.list.write_text(
        LIST.replace('["demo-rs"]', '["demo-rs/one/src", "demo-rs/one/build.rs", "demo-rs/shared"]')
    )
    build.script.write_text(f"cargo::rustc-env=MADE_HERE={VALUE}\n")
    assert run(build.arguments(), build.top) == (1, "undeclared file: demo-rs/one\n", "")


def test_a_runtime_script_name_is_not_supplied_when_compiling_build_rs(build: Build) -> None:
    build.dep(
        build.target / "release/build/probe-one-55/build_script_build-55",
        ["one/build.rs"],
        ["TARGET"],
    )
    assert run(build.arguments(), build.top) == (1, "undeclared name: TARGET\n", "")


def test_an_escaped_backslash_in_a_value_cannot_hide_the_next_name(build: Build) -> None:
    build.reads(names=("PROBE_MODE=" + VALUE + "\\\\", "UNDECLARED"))
    assert run(build.arguments(), build.top) == (1, "undeclared name: UNDECLARED\n", "")


def test_a_changed_unpacked_source_is_red_against_the_cached_archive(build: Build) -> None:
    source = build.registry / "serde-1.0.1/src/lib.rs"
    assert run(build.arguments(), build.top) == (0, "", "")
    put(source, "changed")
    assert run(build.arguments(), build.top) == (1, f"undeclared file: {source}\n", "")


def materialize_products(target: Path, dep: Path, contents: str) -> None:
    """Stand in the artifacts referenced by the captured Cargo rules."""
    for line in contents.splitlines():
        if line.startswith("TARGET/"):
            product = target / line.removeprefix("TARGET/").split(": ", 1)[0]
            if product != dep:
                put(product)


def test_relative_c_dependencies_under_script_out_have_no_known_base(build: Build) -> None:
    # Replay the captured crate in the fixture workspace before adding a C dep-info file.
    put(build.list, LIST.replace("PROBE_UNSET", "PROBE_EXTRA"))
    samples = (SCRIPT.parent.parent / "tests/fixtures/build_inputs_seen/cargo-1.95.txt").read_text()
    shutil.rmtree(build.target)
    put(build.lock, 'version = 4\n[[package]]\nname = "probe-one"\nversion = "0.1.0"\n')
    put(build.lock.parent / "Cargo.toml", '[package]\nname = "probe-one"\nversion = "0.1.0"\n')
    for source in ("build.rs", "src/lib.rs", "sample input"):
        put(build.lock.parent / source)
    for record in samples.split("=== TARGET/")[1:]:
        relative, _, contents = record.partition("\n")
        path = build.target / relative
        put(
            path,
            contents.replace("TARGET/", blanks(build.target) + "/").replace(
                "CHECKOUT/", blanks(build.lock.parent) + "/"
            ),
        )
        if path.suffix == ".d":
            materialize_products(build.target, path, contents)
    assert run(build.arguments(), build.top) == (0, "", "")
    out = next(build.target.rglob("output")).parent / "out"
    put(out / "native.d", "native.o: relative.h\n")
    refused(run(build.arguments(), build.top), "native.d")


def green(build: Build) -> None:
    assert run(build.arguments(), build.top) == (0, "", "")


def red(build: Build, *lines: str) -> None:
    assert run(build.arguments(), build.top) == (1, "".join(f"undeclared {x}\n" for x in lines), "")


def test_an_unpacked_crate_without_its_archive_is_refused(build: Build) -> None:
    put(build.registry / "serde-1.0.1/src/lib.rs", "changed\n")
    build.archive("serde-1.0.1").unlink()
    refused(run(build.arguments(), build.top), "serde 1.0.1")


def test_an_archive_with_another_sum_proves_nothing(build: Build) -> None:
    build.archive("serde-1.0.1").write_bytes(packed("serde-1.0.1", {"src/lib.rs": "x\n", "a": ""}))
    red(build, f"file: {build.registry}/serde-1.0.1/src/lib.rs")


@pytest.mark.parametrize(
    "watch", ["", "cargo:rerun-if-changed=src\n", "cargo:rerun-if-changed=.\n"]
)
def test_a_registry_crate_may_watch_its_own_folder(build: Build, watch: str) -> None:
    build.scripted("serde", "1.0.1", watch)
    green(build)


def test_a_registry_crate_may_watch_its_own_file(build: Build) -> None:
    build.scripted("serde", "1.0.1", "cargo:rerun-if-changed=build.rs\n")
    green(build)


def swap_for_a_link(path: Path) -> None:
    same = put(path.parents[2] / "build.rs")
    path.unlink()
    path.symlink_to(same)


FOLDERS: dict[str, tuple[Callable[[Path], object], str]] = {
    "a changed file": (lambda src: put(src / "deep/a.txt", "changed\n"), "deep/a.txt"),
    "a file more": (lambda src: put(src / "deep/b.txt"), "deep/b.txt"),
    "a file less": (lambda src: (src / "deep/a.txt").unlink(), "deep/a.txt"),
    "a link to equal words": (lambda src: swap_for_a_link(src / "deep/a.txt"), "deep/a.txt"),
    "a linked folder": (lambda src: link(src / "more", src / "deep"), "more"),
    "cargo's mark in the wrong place": (lambda src: put(src / ".cargo-ok"), ".cargo-ok"),
}


@pytest.mark.parametrize("watch", ["", "cargo:rerun-if-changed=src\n"])
@pytest.mark.parametrize("change", FOLDERS)
def test_a_watched_crate_folder_must_be_what_the_archive_holds(
    build: Build, change: str, watch: str
) -> None:
    build.scripted("serde", "1.0.1", watch)
    act, name = FOLDERS[change]
    source = build.registry / "serde-1.0.1/src"
    act(source)
    red(build, f"file: {source}/{name}")


def test_two_versions_of_a_crate_with_one_script_are_told_apart(build: Build) -> None:
    build.scripted("serde", "2.0.0", "cargo:rerun-if-changed=build.rs\n")
    green(build)


def test_every_crate_of_our_lock_with_several_versions_and_a_script_is_green(build: Build) -> None:
    lock = SCRIPT.parent.parent / "codex-patches/Cargo.lock"
    packages = tomllib.loads(lock.read_text(encoding="utf-8"))["package"]
    for name in ("thiserror", "nix", "getrandom", "rustix"):
        versions = [package["version"] for package in packages if package["name"] == name]
        assert len(versions) > 1, name
        for version in versions:
            # Without --target the crate runs for the host and for the target in one folder.
            build.scripted(name, version, f"cargo:rustc-env=MADE_BY={VALUE}\n", runs=2)
            build.dep(
                build.out / f"deps/lib{name}-{version}-b.rlib",
                [str(build.registry / f"{name}-{version}/src/lib.rs")],
                [f"MADE_BY={VALUE}"],
            )
    green(build)


def test_a_script_of_one_version_does_not_serve_the_other(build: Build) -> None:
    build.scripted("serde", "2.0.0", f"cargo:rustc-env=MADE_BY={VALUE}\n")
    build.reads(names=(f"MADE_BY={VALUE}",))  # serde 1.0.1
    red(build, "name: MADE_BY")


def test_runs_of_one_crate_that_set_different_names_are_refused(build: Build) -> None:
    first, _ = build.scripted("serde", "1.0.1", runs=2)
    first.write_text(f"cargo:rustc-env=MADE_BY={VALUE}\n", encoding="utf-8")
    green(build)  # nobody reads it
    build.reads(names=(f"MADE_BY={VALUE}",))
    refused(run(build.arguments(), build.top), "serde 1.0.1", "MADE_BY")


def same_mark_twice(build: Build, output: Path) -> None:
    """Two crates claim the compile that this run came from."""
    build.scripted("serde", "3.0.0")
    marks = sorted((build.target / "release/.fingerprint").glob("serde-*/build-script-*"))
    assert len(marks) == 2
    for mark in marks:
        put(
            mark,
            int(json.loads(build.record(output).read_text())["deps"][1][3])
            .to_bytes(8, "little")
            .hex(),
        )


def compiled(build: Build) -> Path:
    return next((build.target / "release/.fingerprint").glob("serde-*/build-script-*"))


JOINS: dict[str, Callable[[Build, Path], object]] = {
    "no record of the run": lambda b, out: b.record(out).unlink(),
    "two records of the run": lambda b, out: put(
        b.record(out).with_name("run-build-script-build-script-main.json"), "{}"
    ),
    "a record cut short": lambda b, out: put(b.record(out), '{"deps": [['),
    "a record of another form": lambda b, out: put(b.record(out), "[]"),
    "a record with other units": lambda b, out: put(b.record(out), '{"deps": [[1, 2]]}'),
    "a mark that is no number": lambda b, out: put(
        b.record(out), '{"deps": [[1, "build_script_build", false, -1]]}'
    ),
    "a run of a script nobody compiled": lambda b, out: put(
        b.record(out), '{"deps": [[1, "build_script_build", false, 5]]}'
    ),
    "a record of an older build": lambda b, out: older(b.record(out)),
    "no record of the compile": lambda b, out: compiled(b).unlink(),
    "a compile record of another form": lambda b, out: put(compiled(b), "x"),
    "a compile record of an older build": lambda b, out: older(compiled(b)),
    "one mark for two versions": same_mark_twice,
}


@pytest.mark.parametrize("gap", JOINS)
def test_a_script_that_cannot_be_joined_to_its_version_is_refused(build: Build, gap: str) -> None:
    [output] = build.scripted("serde", "2.0.0", "cargo:rerun-if-changed=../../../../../../x\n")
    JOINS[gap](build, output)
    refused(run(build.arguments(), build.top), "serde-")


def replay(build: Build, name: str) -> None:
    """Put the records of a captured build into the made-up one."""
    records = (SCRIPT.parent.parent / "tests/fixtures/build_inputs_seen" / name).read_text()
    for record in records.split("=== TARGET/")[1:]:
        relative, _, contents = record.partition("\n")
        path = build.target / relative
        words = contents.replace("TARGET/", f"{blanks(build.target)}/")
        put(path, words.replace("CARGO/", f"{blanks(build.cargo)}/"))
        if path.suffix == ".d":
            materialize_products(build.target, path, contents)


def test_cargos_own_records_tell_two_versions_apart(tmp_path: Path) -> None:
    build = Build(tmp_path)
    shutil.rmtree(build.target)
    entries = ""
    for version in ("1.0.69", "2.0.18"):
        crate = f"thiserror-{version}"
        total = build.unpack(
            crate, {"src/lib.rs": "x\n", "build.rs": "x\n", "build/probe.rs": "x\n"}
        )
        entries += f'[[package]]\nname = "thiserror"\nversion = "{version}"\nsource = "{INDEX}"\nchecksum = "{total}"\n'
        source = str(build.registry / crate / "src/lib.rs")
        build.dep(build.target / f"release/deps/libthiserror-{version}.rlib", [source])
    put(build.lock, "version = 4\n" + entries)
    put(build.list, LIST.replace("PROBE_UNSET", "RUSTC_BOOTSTRAP"))
    replay(build, "cargo-1.95-two-versions.txt")
    green(build)
    put(build.registry / "thiserror-1.0.69/build/probe.rs", "changed\n")
    red(build, f"file: {build.registry}/thiserror-1.0.69/build/probe.rs")


def two_from_one_commit(build: Build) -> Path:
    """A second package of the nucleo checkout, as h3 and h3-quinn share one."""
    source = f"git+https://example.com/nucleo.git?rev={COMMIT}#{COMMIT}"
    entry = f'\n[[package]]\nname = "nucleo-matcher"\nversion = "0.3.1"\nsource = "{source}"\n'
    put(build.lock, LOCK + entry)
    top = build.git / COMMIT[:7]
    put(top / "Cargo.toml", '[workspace]\nmembers = ["matcher"]\n[package]\nname = "nucleo"\n')
    put(top / "matcher/Cargo.toml", '[package]\nname = "nucleo-matcher"\n')
    build.dep(build.out / "deps/libnucleo_matcher-1.rlib", [str(put(top / "matcher/src/lib.rs"))])
    return top


def test_two_packages_of_one_commit_are_told_apart(build: Build) -> None:
    top = two_from_one_commit(build)
    green(build)
    script = str(put(top / "matcher/build.rs"))
    build.dep(build.target / "release/build/nucleo-matcher-1/build_script_build-1", [script])
    put(build.out / "build/nucleo-matcher-2/output", "cargo:rerun-if-changed=data/a.txt\n")
    put(top / "matcher/data/a.txt")  # relative to the package, not to the checkout
    green(build)


def test_a_package_of_a_commit_that_the_lock_does_not_name_is_refused(build: Build) -> None:
    top = two_from_one_commit(build)
    put(top / "matcher/Cargo.toml", '[package]\nname = "stranger"\n')
    refused(run(build.arguments(), build.top), "nucleo_matcher-1.d")
    for manifest in (top / "matcher/Cargo.toml", top / "Cargo.toml"):
        manifest.unlink()
    refused(run(build.arguments(), build.top), ".d")


# What a script tells the linker, with OUTSIDE for an undeclared place and OUT for the script's own folder.
LINK_RED = (
    "rustc-link-search=OUTSIDE",
    "rustc-link-search=native=OUTSIDE",
    ":rustc-link-search=framework=OUTSIDE",
    "rustc-link-lib=static=OUTSIDE/x y.txt",
    "rustc-flags=-L native=LIBRARY -l z",
    "rustc-flags=-lz -LLIBRARY",
    "rustc-link-arg=OUTSIDE/x y.txt",
    "rustc-link-arg=-LOUTSIDE",
    "rustc-link-arg=-Wl,-z,now,-T,OUTSIDE/x y.txt",
    "rustc-link-arg=-Wl,--version-script=OUTSIDE/x y.txt",
    "rustc-link-arg=@OUTSIDE/x y.txt",
    "rustc-link-arg=/LIBPATH:OUTSIDE",
    "rustc-link-arg-bins=-fuse-ld=OUTSIDE/x y.txt",
    "rustc-link-arg-bin=probe=-LOUTSIDE",
    "rustc-cdylib-link-arg=-LOUTSIDE",
)
LINK_GREEN = (
    "rustc-link-search=native=OUT",
    "rustc-link-search=dependency=OUT",
    "rustc-link-lib=lzma",
    "rustc-link-lib=static:+whole-archive=zstd",
    "rustc-link-lib=framework=Security",
    "rustc-flags=-L OUT -l z",
    "rustc-link-arg=/ignore:4099",
    "rustc-link-arg=/NODEFAULTLIB:libcmt.lib",
    "rustc-link-arg=/DEBUG",
    "rustc-link-arg=-Wl,--export=__instance_terminated",
    "rustc-link-arg=-Wl,-Bstatic,-z,now,-LOUT",
    "rustc-link-arg=-Wl,-rpath,$ORIGIN/../lib",
    "rustc-link-arg=-Wl,-rpath,@executable_path/../lib",
    "rustc-link-arg=-framework",
)
LINK_REFUSED = (
    "rustc-link-search=",
    "rustc-link-search",
    "rustc-link-search=native=libs",
    "rustc-link-lib=static=libs/z",
    "rustc-flags=-L",
    "rustc-flags=-O3",
    "rustc-link-arg=-Tmemory.x",
    "rustc-link-arg=-Wl,-T,memory",
    "rustc-link-arg=memory.x",
    "rustc-link-arg=-L",
    "rustc-link-arg=-oddlibs/z",
    "rustc-link-arg=/DEF:words.def",
    "rustc-link-arg-bin=probe",
)


def links(build: Build, line: str) -> None:
    for word, place in (
        ("OUTSIDE", build.repo / "outside"),
        ("LIBRARY", put(build.repo / "library/z.a").parent),
        ("OUT", build.script.parent / "out"),
    ):
        line = line.replace(word, str(place))
    build.says(f"cargo:{line}")


@pytest.mark.parametrize("line", LINK_RED)
def test_a_link_line_that_names_an_undeclared_place_is_red(build: Build, line: str) -> None:
    links(build, line)
    place = "library" if "LIBRARY" in line else "outside" + "/x y.txt" * line.endswith("x y.txt")
    red(build, f"file: {place}")


@pytest.mark.parametrize("line", LINK_GREEN)
def test_a_link_line_that_names_no_undeclared_place_is_green(build: Build, line: str) -> None:
    links(build, line)
    green(build)


@pytest.mark.parametrize("line", LINK_REFUSED)
def test_a_link_line_with_a_place_nobody_can_know_is_refused(build: Build, line: str) -> None:
    links(build, line)
    refused(run(build.arguments(), build.top), "probe-one-66")


def test_a_library_folder_of_the_system_is_declared_by_the_caller(build: Build) -> None:
    system = put(build.top / "usr/lib/liblzma.so").parent
    build.says(f"cargo:rustc-link-search=native={system}\ncargo:rustc-link-lib=lzma")
    red(build, f"file: {system}")
    given = [*build.arguments(), "--toolchain", str(system)]
    assert run(given, build.top) == (0, "", "")


def test_a_name_that_holds_the_target_can_be_watched_and_declared(build: Build) -> None:
    name = f"CC_{TRIPLE}"  # the cc crate prints it, so every crate with C sources does
    build.says(f"cargo:rerun-if-env-changed={name}")
    red(build, f"name: {name}")
    put(build.list, LIST.replace('"PROBE_UNSET"', f'"PROBE_UNSET", "{name}"'))
    green(build)
    put(build.list, LIST.replace('"PROBE_UNSET"', '"PROBE_UNSET", "API-TOKEN"'))
    refused(run(build.arguments(), build.top), "environment")


@pytest.mark.parametrize("change", ["mixed-compile-folder", "missing-script-dependency"])
def test_uncertain_version_join(tmp_path: Path, change: str) -> None:
    build = Build(tmp_path)
    [first] = build.scripted("serde", "2.0.0")
    build.scripted("serde", "3.0.0")
    green(build)

    record = build.record(first)
    data = json.loads(record.read_text())
    fingerprint = data["deps"][-1][3].to_bytes(8, "little").hex()
    marks = list((build.target / "release/.fingerprint").glob("serde-*/build-script-*"))
    compile_unit = next(mark.parent.name for mark in marks if mark.read_text() == fingerprint)
    compile_folder = build.target / "release/build" / compile_unit
    if change == "mixed-compile-folder":
        build.dep(
            compile_folder / "zz-extra",
            [str(build.registry / "serde-3.0.0/build.rs")],
        )
    elif change == "missing-script-dependency":
        data["deps"][-1][1] = "other"
        put(record, json.dumps(data))

    code, stdout, stderr = run(build.arguments(), build.top)
    assert code == 2, (change, code, stdout, stderr)
    assert not stdout
    assert "serde-" in stderr or "profiles debug release" in stderr


OTHER = "serde-3.0.0/build.rs"


def compiled_folder(build: Build, output: Path) -> Path:
    """Where the script that wrote this output was compiled."""
    number = json.loads(build.record(output).read_text())["deps"][-1][3]
    return build.target / f"release/build/serde-{number:016x}"


def mark_of(folder: Path) -> Path:
    return folder.parent.parent / ".fingerprint" / folder.name / "build-script-build-script-build"


def units(build: Build, output: Path, change: Callable[[list], list]) -> None:
    """Change the list of units in the record of this run."""
    data = json.loads(build.record(output).read_text())
    put(build.record(output), json.dumps({"deps": change(data["deps"])}))


def say_twice(build: Build, output: Path, first: str) -> None:
    """A record with two lists of units: its own, and one of a script nobody compiled."""
    own = build.record(output).read_text()
    lists = [own[1:-1], '"deps": [[9, "build_script_build", false, 5]]']
    put(build.record(output), "{" + ", ".join(lists if first == "own" else lists[::-1]) + "}")


def two_roots(build: Build, folder: Path) -> None:
    """One .d file whose two rules begin with the scripts of two versions."""
    [path] = folder.glob("*.d")
    own, other = (str(build.registry / f"serde-{v}/build.rs") for v in ("2.0.0", "3.0.0"))
    product = path.with_suffix("")
    put(path, f"{path}: {own} {other}\n\n{product}: {other} {own}\n\n{own}:\n{other}:\n")


CONTRADICTIONS: dict[str, Callable[[Build, Path], object]] = {
    # One compile folder, one owner. The .d files are read in the order of their names.
    "a second owner, read first": lambda b, out: b.dep(
        compiled_folder(b, out) / "aa-extra", [str(b.registry / OTHER)]
    ),
    "a second owner that is no crate, read first": lambda b, out: b.dep(
        compiled_folder(b, out) / "aa-extra", ["../outside/x y.txt"]
    ),
    "a second owner that is no crate, read last": lambda b, out: b.dep(
        compiled_folder(b, out) / "zz-extra", ["../outside/x y.txt"]
    ),
    "no owner": lambda b, out: b.dep(
        b.target / "release/build/serde-1/build_script_build-1", ["../outside/x y.txt"]
    ),
    "the owner is another crate than the folder says": lambda b, out: b.dep(
        b.target / "release/build/serde-1/build_script_build-1", ["one/build.rs"]
    ),
    "two rules of one file name two crates": lambda b, out: two_roots(b, compiled_folder(b, out)),
    "the folder of the run was compiled in as well": lambda b, out: b.dep(
        out.parent / "build_script_build-1", [str(b.registry / OTHER)]
    ),
    # The record of the run names its own script once.
    "only another unit has the mark, read first": lambda b, out: units(
        b, out, lambda deps: [[9, "other", False, deps[-1][3]], [9, "build_script_build", False, 5]]
    ),
    "only another unit has the mark, read last": lambda b, out: units(
        b, out, lambda deps: [[9, "build_script_build", False, 5], [9, "other", False, deps[-1][3]]]
    ),
    "the script of another name": lambda b, out: units(
        b, out, lambda deps: [[9, "build_script_main", False, deps[-1][3]]]
    ),
    "two scripts, its own first": lambda b, out: units(
        b, out, lambda deps: [*deps, [9, "build_script_build", False, 5]]
    ),
    "two scripts, its own last": lambda b, out: units(
        b, out, lambda deps: [[9, "build_script_build", False, 5], *deps]
    ),
    "a unit with a field more": lambda b, out: units(
        b, out, lambda deps: [deps[0], [*deps[1], "new"]]
    ),
    "two lists of units, its own first": lambda b, out: say_twice(b, out, "own"),
    "two lists of units, its own last": lambda b, out: say_twice(b, out, "other"),
    # One mark, one owner, whoever needs it.
    "a mark without the record of its compile": lambda b, out: put(
        b.target / "release/.fingerprint/serde-1/build-script-build-script-build",
        mark_of(compiled_folder(b, out)).read_text(),
    ),
    "one mark for two other crates": lambda b, out: [
        put(mark_of(next((b.target / "release/build").glob(f"{name}-*"))), "00ff00ff00ff00ff")
        for name in (b.scripted("md-5", "0.10.6") and "md-5", "probe-one")
    ],
}


@pytest.mark.parametrize("fault", CONTRADICTIONS)
def test_a_contradiction_in_cargos_records_is_refused(build: Build, fault: str) -> None:
    [output] = build.scripted("serde", "2.0.0")
    build.scripted("serde", "3.0.0")
    green(build)
    CONTRADICTIONS[fault](build, output)
    refused(
        run(build.arguments(), build.top), "probe-one-" if "other crates" in fault else "serde-"
    )


def test_a_crate_with_one_version_has_one_owner_for_its_compile_folder_too(build: Build) -> None:
    build.scripted("serde", "1.0.1")
    [folder] = (build.target / "release/build").glob("serde-*")
    build.dep(folder / "zz-extra", ["one/build.rs"])
    refused(run(build.arguments(), build.top), folder.name)


def test_a_package_of_a_commit_has_the_version_of_the_lock(build: Build) -> None:
    top = two_from_one_commit(build)
    manifest = '[package]\nname = "nucleo-matcher"\nversion = '
    put(top / "matcher/Cargo.toml", manifest + '"0.3.1"\n')
    green(build)
    put(top / "matcher/Cargo.toml", manifest + '"0.3.2"\n')
    refused(run(build.arguments(), build.top), "nucleo_matcher-1.d")


def test_every_name_of_our_lock_with_several_versions_is_green(build: Build) -> None:
    lock = SCRIPT.parent.parent / "codex-patches/Cargo.lock"
    versions: dict[str, list[str]] = {}
    for package in tomllib.loads(lock.read_text(encoding="utf-8"))["package"]:
        versions.setdefault(package["name"], []).append(package["version"])
    several = {name: found for name, found in versions.items() if len(found) > 1}
    assert several
    for name, found in several.items():
        for version in found:  # as if each had a script: which ones do is not in the lock
            build.scripted(name, version, "cargo:rerun-if-changed=build.rs\n", runs=2)
    green(build)
