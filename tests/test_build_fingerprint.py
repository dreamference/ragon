"""The fingerprint of the stored programs: `scripts/build_fingerprint.py` and its list.

Two checkouts with the same sources give one name, every change that could change a program gives
another, and an input that is forgotten or cannot be read is refused (exit 2, nothing on stdout).
Each test runs the command on a made-up repository; the last three read the real list.
"""

import ast
import json
import os
import re
import shutil
import subprocess
import sys
import tomllib
from collections.abc import Callable, Iterator
from pathlib import Path

import pytest

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the stand-in tools are sh scripts")

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "build_fingerprint.py"
LIST = ".github/build-inputs.toml"
REFUSED = 2
HASH = re.compile(r"[0-9a-f]{64}")
PARTS = ("source", "settings", "machine")
# The value of an environment name and a word of a failing tool: in no output, whatever happens.
HIDDEN = "value-nobody-may-see"
FIELDS = ("rustc", "linker", "library", "node", "python")
MACHINE = "\n".join(f'{field} = ["stand-in-{field}", "--version"]' for field in FIELDS)
DECLARED = f"""form = 1
shown_id = true
paths = ["vendor", "patches", "crate/Cargo.lock", "builder.py", ".github/workflows/build.yml"]
environment = ["BUILD_FLAGS", "BUILD_MODE"]

[targets.alpha]
paths = ["alpha.pins"]
environment = ["ALPHA_SDK"]
[targets.alpha.machine]
{MACHINE}

[targets.beta]
paths = ["beta.pins"]
environment = ["BETA_SDK"]
[targets.beta.machine]
{MACHINE}

[targets.twin]
paths = ["alpha.pins"]
environment = ["ALPHA_SDK"]
[targets.twin.machine]
{MACHINE}
"""
ODD_NAME = 'patches/Gr\u00fc\u00dfe "1"\tb.patch'
INPUTS = ("patches/B.patch", "patches/a/c.patch", ODD_NAME, "crate/Cargo.lock", "builder.py")
INPUTS += (".github/workflows/build.yml", "alpha.pins", LIST)
OTHERS = ("tests/test_builder.py", "docs/page.md", ".github/workflows/docs.yml", "beta.pins")
OTHERS += ("crate/README.md", "patches.md")
SETTINGS = {
    "target": "alpha",
    "version": "1.2.3",
    "features": "web",
    "profile": "release",
    "shown-id": "1.2.3+g0123456789ab",
}


def git(folder: Path, *args: str) -> str:
    """Git's answer in `folder`, with a made-up author and no settings of the machine."""
    made_up = {
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_CONFIG_NOSYSTEM": "1",
        "PATH": os.environ["PATH"],
    }
    for role in ("AUTHOR", "COMMITTER"):
        made_up |= {f"GIT_{role}_NAME": "made up", f"GIT_{role}_EMAIL": "made-up@example.com"}
    done = subprocess.run(["git", *args], cwd=folder, env=made_up, capture_output=True, check=True)
    return done.stdout.decode()


class MadeUp:
    """A repository with a list, and the stand-in tools its machine part asks."""

    def __init__(self, folder: Path) -> None:
        """Writes the repository's first commit, `base`, and one tool for each machine field."""
        self.folder = folder
        self.repo = folder / "repo"
        self.repo.mkdir()
        git(self.repo, "init", "-q")
        for path in (*INPUTS, *OTHERS):
            self.write(path, f"first text of {path}\n")
        self.write(LIST, DECLARED)
        (self.repo / "vendor").mkdir()
        self.vendor("1" * 40)
        self.base = self.commit()
        self.env = {"BUILD_FLAGS": HIDDEN, "BUILD_MODE": "fast", "ALPHA_SDK": "15.2"}
        self.env |= {"ImageOS": "made24", "ImageVersion": "20270101.1", "HOME": str(folder)}
        self.env["PATH"] = self.tools()

    def write(self, path: str, text: str) -> None:
        """Writes one file of the working folder."""
        (self.repo / path).parent.mkdir(parents=True, exist_ok=True)
        (self.repo / path).write_text(text, encoding="utf-8")

    def vendor(self, commit: str) -> None:
        """Points the submodule at a commit, which this clone does not have."""
        git(self.repo, "update-index", "--add", "--cacheinfo", f"160000,{commit},vendor")

    def commit(self) -> str:
        """Commits the working folder as it is."""
        git(self.repo, "add", "-A")
        git(self.repo, "commit", "-q", "--allow-empty", "-m", "made up")
        return git(self.repo, "rev-parse", "HEAD").strip()

    def variant(self, change: Callable[[], object]) -> str:
        """The commit that is `base` with one change, which must really be one."""
        git(self.repo, "reset", "-q", "--hard", self.base)
        change()
        commit = self.commit()
        assert git(self.repo, "diff", "--raw", self.base, commit), "the test changed nothing"
        return commit

    def tools(self, **scripts: str | None) -> str:
        """A PATH with the stand-in tools; `scripts` gives some another text, None leaves one out."""
        place = self.folder / f"tools-{len(list(self.folder.glob('tools-*')))}"
        place.mkdir()
        for field in FIELDS:
            script = scripts.get(field, f"echo {field} 1.0")
            if script is not None:
                (place / f"stand-in-{field}").write_text(f"#!/bin/sh\n{script}\n")
                (place / f"stand-in-{field}").chmod(0o755)
        found = shutil.which("git")
        assert found
        return os.pathsep.join([str(place), str(Path(found).parent), "/usr/bin", "/bin"])

    def run(
        self,
        *more: str,
        commit: str = "",
        env: dict[str, str | None] | None = None,
        repo: Path | None = None,
        **settings: str | None,
    ) -> subprocess.CompletedProcess[str]:
        """Runs the command; a setting or an environment name that is None is left out."""
        if not SCRIPT.is_file():
            pytest.fail("scripts/build_fingerprint.py is missing", pytrace=False)
        given = SETTINGS | {name.replace("_", "-"): value for name, value in settings.items()}
        args = [f"--{name}={value}" for name, value in given.items() if value is not None]
        args += [f"--repo={repo or self.repo}", f"--commit={commit or self.base}", *more]
        whole = {
            name: value for name, value in (self.env | (env or {})).items() if value is not None
        }
        done = subprocess.run(
            [sys.executable, str(SCRIPT), *args],
            cwd=self.folder,
            env=whole,
            capture_output=True,
            encoding="utf-8",
        )
        assert HIDDEN not in done.stdout + done.stderr
        return done

    def read(self, *more: str, **options: object) -> dict:
        """The answer of a call that succeeds."""
        done = self.run(*more, **options)
        assert done.returncode == 0, done.stderr
        return json.loads(done.stdout)

    def refused(self, *words: str, **options: object) -> None:
        """A call is refused and names one of `words`, while the same call without the fault works."""
        self.read()
        done = self.run(**options)
        assert (done.returncode, done.stdout) == (REFUSED, ""), done.stderr
        assert any(word in done.stderr for word in words), done.stderr
        assert "Traceback" not in done.stderr


@pytest.fixture
def made(tmp_path: Path) -> MadeUp:
    """A made-up repository of the test's own."""
    return MadeUp(tmp_path)


def moved(before: dict, after: dict) -> set[str]:
    """The parts that differ; the name must differ exactly when one of them does."""
    parts = {part for part in PARTS if before[part] != after[part]}
    assert (before["name"] != after["name"]) == bool(parts)
    return parts


def test_each_declared_input_changes_it_and_a_test_file_does_not(made: MadeUp) -> None:
    """Point 6: content, mode, a new, renamed and deleted file; other files leave the name."""
    repo = made.repo
    changes = {f"text of {p}": lambda p=p: made.write(p, f"{DECLARED}# more\n") for p in INPUTS}
    changes |= {f"mode of {p}": lambda p=p: (repo / p).chmod(0o755) for p in INPUTS}
    changes["commit of vendor"] = lambda: made.vendor("2" * 40)
    changes["new"] = lambda: made.write("patches/new/d.patch", "")
    changes["renamed"] = lambda: (repo / INPUTS[0]).rename(repo / "patches/C.patch")
    changes["deleted"] = lambda: (repo / INPUTS[0]).unlink()
    changes["a link"] = lambda: (
        (repo / INPUTS[0]).unlink(),
        (repo / INPUTS[0]).symlink_to(f"first text of {INPUTS[0]}\n"),
    )
    declared = {label: made.variant(change) for label, change in changes.items()}
    other = {p: made.variant(lambda p=p: made.write(p, "changed\n")) for p in OTHERS}
    other["new test"] = made.variant(lambda: made.write("tests/new.py", ""))

    before = made.read()
    answers = {label: made.read(commit=commit) for label, commit in declared.items()}
    assert [label for label, a in answers.items() if moved(before, a) != {"source"}] == []
    assert len({a["source"] for a in answers.values()}) == len(answers)
    assert [label for label, c in other.items() if made.read(commit=c) != before] == []


BAD_LISTS = {
    "no such file": ('"patches"', '"patchez"', "patchez"),
    "twice": ('"patches"', '"patches", "patches"', "patches"),
    "twice, once for the target": ('["alpha.pins"]', '["alpha.pins", "builder.py"]', "builder.py"),
    "name twice": ('["ALPHA_SDK"]', '["ALPHA_SDK", "BUILD_MODE"]', "BUILD_MODE"),
    "key twice": ("form = 1", "form = 1\nform = 1", "build-inputs.toml"),
    "unknown key": ("form = 1", "form = 1\npathes = []", "pathes"),
    "unknown target key": ("[targets.alpha]", '[targets.alpha]\nneeds = "x"', "needs"),
    "unknown machine key": ("rustc =", 'swift = ["swift"]\nrustc =', "swift"),
    "no node": ('node = ["stand-in-node", "--version"]\n', "", "node"),
    "empty command": ('["stand-in-node", "--version"]', "[]", "node"),
    "absolute": ('"builder.py"', '"/etc/hosts"', "/etc/hosts"),
    "upwards": ('"builder.py"', '"patches/../builder.py"', "patches/../builder.py"),
    "slash at the end": ('"patches"', '"patches/"', "patches/"),
    "another form": ("form = 1", "form = 2", "form"),
    "no switch": ("shown_id = true\n", "", "shown_id"),
    "no names": ('environment = ["BUILD_FLAGS", "BUILD_MODE"]\n', "", "environment"),
    "no paths": (DECLARED.splitlines()[2], "paths = []", "paths"),
    "text for a list": ('paths = ["alpha.pins"]', 'paths = "alpha.pins"', "paths"),
    "half written": (DECLARED[DECLARED.index('"ALPHA_SDK"') :], "", "build-inputs.toml"),
    "token": ('"ALPHA_SDK"', '"SIGN_TOKEN"', "SIGN_TOKEN"),
    "password": ('"ALPHA_SDK"', '"signing_password"', "signing_password"),
    "key": ('"ALPHA_SDK"', '"APPLE_KEY_FILE"', "APPLE_KEY_FILE"),
}


@pytest.mark.parametrize("fault", BAD_LISTS)
def test_a_wrong_list_is_refused(made: MadeUp, fault: str) -> None:
    """Point 1, and the secret of point 3: a wrong entry is named, never passed over."""
    old, new, word = BAD_LISTS[fault]
    assert old in DECLARED
    commit = made.variant(lambda: made.write(LIST, DECLARED.replace(old, new, 1)))
    made.refused(word, commit=commit, env=dict.fromkeys(("SIGN_TOKEN", "signing_password"), HIDDEN))


@pytest.mark.parametrize("fault", ["missing", "empty", "a link", "not text"])
def test_a_list_that_cannot_be_read_is_refused(made: MadeUp, fault: str) -> None:
    """Point 1: the commit's list counts, also while the working folder holds a good one."""
    path = made.repo / LIST

    def change() -> None:
        path.unlink()
        if fault == "a link":
            made.write(".github/real.toml", DECLARED)
            path.symlink_to("real.toml")
        elif fault != "missing":
            path.write_bytes(b"" if fault == "empty" else DECLARED.encode() + b"# \xff\n")

    commit = made.variant(change)
    git(made.repo, "reset", "-q", "--hard", made.base)
    made.refused("build-inputs.toml", commit=commit)


def test_the_working_folder_does_not_count_and_is_left_alone(made: MadeUp) -> None:
    """Point 2: changed, deleted, staged and untracked files there change nothing, twice."""
    before = made.run()
    made.write("builder.py", "changed\n")
    made.write(LIST, "broken")
    made.write("patches/untracked.patch", "x")
    (made.repo / "alpha.pins").unlink()
    git(made.repo, "add", "builder.py")
    status = git(made.repo, "status", "--porcelain", "-uall", "--ignored")
    for _ in range(2):
        assert made.run().stdout == before.stdout
    assert git(made.repo, "status", "--porcelain", "-uall", "--ignored") == status


def test_two_clones_give_the_same_bytes_and_explain_lists_each_file(made: MadeUp) -> None:
    """Points 2 and 5: another folder, umask, language and time zone; path, mode and hash."""
    clone = made.folder / "another place" / "clone"
    args = ["git", "clone", "-q", "--depth=1", made.repo.as_uri(), str(clone)]
    subprocess.run(args, umask=0o077, check=True, capture_output=True)
    wanted = [*DECLARED.splitlines()[2].split('"')[1::2], "alpha.pins", LIST]
    tree = git(made.repo, "ls-tree", "-r", "-z", made.base, "--", *wanted).split("\0")[:-1]
    rows = [(path, *about.split()) for about, path in (row.split("\t", 1) for row in tree)]
    files = [{"path": path, "mode": mode, "hash": name} for path, mode, _, name in sorted(rows)]
    assert {row["path"] for row in files} == {*INPUTS, "vendor"}
    plain = {"LC_ALL": "C", "PYTHONUTF8": "0", "PYTHONCOERCECLOCALE": "0", "TZ": "Asia/Tokyo"}

    here = made.run("--explain", env={"LC_ALL": "C.UTF-8", "TZ": "UTC"})
    there = made.run("--explain", repo=clone, env=plain)
    assert (there.returncode, there.stdout) == (0, here.stdout), there.stderr
    answer = json.loads(here.stdout)
    assert answer.pop("files") == files
    assert answer == made.read()
    assert set(answer) == {"form", "target", "name", *PARTS}
    assert (answer["form"], answer["target"]) == (1, "alpha")
    assert all(HASH.fullmatch(answer[part]) for part in ("name", *PARTS))


@pytest.mark.parametrize("path", ["builder.py", "patches/a", "patches/a/c.patch", LIST])
def test_a_clone_that_lacks_an_object_is_refused(made: MadeUp, path: str) -> None:
    """Point 2: a declared file or folder whose object is gone is named, never skipped."""
    clone = made.folder / "partial"
    shutil.copytree(made.repo, clone)
    name = git(made.repo, "rev-parse", f"{made.base}:{path}").strip()
    (clone / ".git" / "objects" / name[:2] / name[2:]).unlink()
    made.refused(path, name, repo=clone)


def test_an_unknown_commit_or_target_is_refused(made: MadeUp) -> None:
    """Point 2: a shallow clone without the commit; and a target the list does not have."""
    later = made.variant(lambda: made.write("docs/page.md", "later\n"))
    clone = made.folder / "shallow"
    git(made.folder, "clone", "-q", "--depth=1", made.repo.as_uri(), str(clone))
    assert made.read(repo=clone, commit=later) == made.read()
    made.refused(made.base, repo=clone)
    made.refused("gamma", target="gamma")


def test_each_setting_changes_the_setting_part_alone(made: MadeUp) -> None:
    """Points 3 and 5: an unset name is not an empty one, and no byte moves between two fields."""
    calls = [
        {"version": "1.2.4"},
        {"profile": "dev"},
        {"features": ""},
        {"shown_id": "1.2.3+gba9876543210"},
        {"target": "twin"},
        {"version": "1.2", "features": ".3web"},
        {"features": "webrelease", "profile": ""},
        {"features": "web\nrelease", "profile": ""},
    ]
    for value in (None, "", "None", "null", "unset", "fast "):
        calls.append({"env": {"BUILD_MODE": value}})
    pairs = [("fas", "t15.2"), ("fast15.2", ""), ("fast\nALPHA_SDK=15.2", None), ("15.2", "fast")]
    for mode, sdk in pairs:
        calls.append({"env": {"BUILD_MODE": mode, "ALPHA_SDK": sdk}})

    before = made.read()
    answers = [made.read(**call) for call in calls]
    assert [moved(before, answer) for answer in answers] == [{"settings"}] * len(calls)
    assert len({answer["settings"] for answer in answers}) == len(calls)
    assert made.read(env={"BETA_SDK": "9", "UNDECLARED": "9"}) == before


def test_the_shown_id_counts_while_the_list_says_so(made: MadeUp) -> None:
    """Point 3: with the switch off, two ids and no id at all give one name."""
    off = made.variant(
        lambda: made.write(LIST, DECLARED.replace("shown_id = true", "shown_id = false"))
    )
    answers = [
        made.read(commit=off, shown_id=shown) for shown in ("1.2.3+gaaa", "1.2.3+gbbb", None)
    ]
    assert answers[0] == answers[1] == answers[2]


@pytest.mark.parametrize("setting", ["version", "features", "profile", "shown-id"])
def test_a_forgotten_setting_is_refused(made: MadeUp, setting: str) -> None:
    """Point 3: nothing stands in for a setting that was not given."""
    made.refused(f"--{setting}", **{setting: None})


def test_each_answer_of_the_machine_changes_the_machine_part_alone(made: MadeUp) -> None:
    """Points 4 and 5: every tool, on either output, and the image; no byte moves between two."""
    environments = [{"PATH": made.tools(**{field: f"echo {field} 1.1"})} for field in FIELDS]
    environments += [
        {"PATH": made.tools(linker="echo linker 1.0; echo build 7 >&2")},
        {"PATH": made.tools(linker="echo linker 1.2 >&2")},
        {"PATH": made.tools(linker="echo linker 1.0; echo; echo library 1.0", library="echo .")},
        {"PATH": made.tools(rustc="echo rustc 1.0; echo host: made-up")},
        {"ImageOS": "made26"},
        {"ImageVersion": "20270108.1"},
        {"ImageOS": "made242", "ImageVersion": "0270101.1"},
    ]
    before = made.read()
    answers = [made.read(env=env) for env in environments]
    assert [moved(before, answer) for answer in answers] == [{"machine"}] * len(environments)
    assert len({answer["machine"] for answer in answers}) == len(environments)


SILENT_OR_BROKEN = {
    "missing": None,
    "an error": f"echo node 1.0; echo {HIDDEN} >&2; exit 3",
    "stopped half way": f"echo {HIDDEN}; kill -KILL $$",
    "no word": "exit 0",
}


@pytest.mark.parametrize("fault", SILENT_OR_BROKEN)
@pytest.mark.parametrize("field", FIELDS)
def test_a_tool_without_an_answer_is_refused(made: MadeUp, field: str, fault: str) -> None:
    """Point 4: the tool is named; what it said is not repeated."""
    made.refused(field, env={"PATH": made.tools(**{field: SILENT_OR_BROKEN[fault]})})


@pytest.mark.parametrize("value", [None, ""])
@pytest.mark.parametrize("name", ["ImageOS", "ImageVersion"])
def test_an_unknown_image_is_refused(made: MadeUp, name: str, value: str | None) -> None:
    """Point 4: a machine that cannot say what it is gives no name."""
    made.refused(name, env={name: value})


def test_the_source_part_alone_needs_no_build_machine(made: MadeUp) -> None:
    """Point 2: the first job of a run works the source part out before any build."""
    nothing = dict.fromkeys([name for name in SETTINGS if name != "target"])
    bare = {"PATH": made.tools(**dict.fromkeys(FIELDS)), "ImageOS": None, "ImageVersion": None}
    whole = made.read()
    alone = made.read("--source-only", env=bare, **nothing)
    assert alone == {key: whole[key] for key in ("form", "target", "source")}


# The real list. Linux is built by release-build.yml until release-programs.yml exists.
PINS = ".github/ci-requirements/"
MAC = (
    ".github/workflows/build-clients.yml",
    f"{PINS}build-clients.txt",
    "scripts/install_test_deps.py",
)
WINDOWS = (
    ".github/workflows/windows.yml",
    f"{PINS}windows-builder.txt",
    f"{PINS}launcher-tests.txt",
)
LINUX = (".github/workflows/release-build.yml",)
TARGETS = {"linux-arm64": LINUX, "linux-x64": LINUX, "macos-arm64": MAC, "macos-x64": MAC}
TARGETS |= {"windows-x64": WINDOWS, "windows-arm64": WINDOWS}
CHECKOUT_ATTRIBUTES = (".gitattributes", "tests/desk/.gitattributes")
EVERYWHERE = (
    "codex",
    "codex-patches",
    "ragon-rs",
    "ragon-web-rs",
    "ragon-code-rs",
    "ragon-docs-rs",
)
EVERYWHERE += ("contracts", "desktop/ui", "setup.py", LIST, "scripts/build_fingerprint.py")
EVERYWHERE += (".gitmodules", *CHECKOUT_ATTRIBUTES)


def listed(made: MadeUp, target: str) -> set[str]:
    """The files the real list names for a target, as the command explains them."""
    nothing = dict.fromkeys(SETTINGS) | {"target": target}
    answer = made.read("--source-only", "--explain", repo=ROOT, commit="HEAD", **nothing)
    return {row["path"] for row in answer["files"]}


@pytest.mark.parametrize("target", TARGETS)
def test_our_list_names_every_input_of_the_contract(made: MadeUp, target: str) -> None:
    """Point 1: the whole folders, checkout rules and the target's own workflow and pins."""
    files = listed(made, target)
    for path in (*EVERYWHERE, *TARGETS[target]):
        inside = git(ROOT, "ls-tree", "-r", "-z", "--name-only", "HEAD", "--", path).split("\0")
        assert inside[:-1], f"{path} is not in this commit"
        assert sorted(set(inside[:-1]) - files)[:5] == []
    assert (
        sorted(
            f
            for f in files - set(CHECKOUT_ATTRIBUTES)
            if f.startswith(("tests/", "docs/", "specs/"))
        )[:5]
        == []
    )
    assert tomllib.loads((ROOT / LIST).read_text(encoding="utf-8"))["shown_id"] is True


@pytest.mark.parametrize("path", CHECKOUT_ATTRIBUTES)
def test_changing_checkout_attributes_changes_the_source_hash(made: MadeUp, path: str) -> None:
    """A committed checkout rule changes the source hash computed with the real input list."""
    repo = made.folder / "checkout-rules"
    git(made.folder, "clone", "--shared", "--no-checkout", str(ROOT), str(repo))
    git(repo, "read-tree", "HEAD")
    rules = repo / path
    rules.parent.mkdir(parents=True, exist_ok=True)
    rules.write_text("*.md text eol=crlf\n", encoding="utf-8")
    git(repo, "add", "--", path)
    git(repo, "commit", "-qm", "change checkout attributes")

    settings = dict.fromkeys(SETTINGS) | {"target": "windows-x64"}
    before = made.read("--source-only", repo=repo, commit="HEAD^", **settings)
    after = made.read("--source-only", repo=repo, commit="HEAD", **settings)
    assert before["source"] != after["source"]


def python_imports(path: Path) -> Iterator[Path]:
    """The modules of this repository a module names, in functions too, with their packages."""
    package = path.relative_to(ROOT).parent.parts
    names = [".".join(package)]
    for node in ast.walk(ast.parse(path.read_text(encoding="utf-8"))):
        if isinstance(node, ast.Import):
            names += [alias.name for alias in node.names]
        elif isinstance(node, ast.ImportFrom):
            start = package[: len(package) - node.level + 1] if node.level else ()
            module = ".".join([*start, *([node.module] if node.module else [])])
            names += [f"{module}.{alias.name}" for alias in node.names]
    for name in names:
        parts = name.split(".")
        for end in range(1, len(parts) + 1):
            place = ROOT.joinpath(*parts[:end])
            yield from (p for p in (place.with_suffix(".py"), place / "__init__.py") if p.is_file())


def ui_imports(path: Path) -> Iterator[Path]:
    """The files of this repository a file of the web interface names by a relative path."""
    if path.suffix not in {".ts", ".tsx", ".css", ".html"}:
        return
    for name in re.findall(r"""["'(](\.\.?/[^"'()?\s]+)""", path.read_text(encoding="utf-8")):
        place = Path(os.path.normpath(path.parent / name))
        tries = [place, *(Path(f"{place}{end}") for end in (".ts", ".tsx", "/index.ts"))]
        yield from [p for p in tries if p.is_file() and p.is_relative_to(ROOT)][:1]


@pytest.mark.parametrize(
    ("start", "follow"),
    [
        ("dreamference/runner/codex_branded_builder.py", python_imports),
        ("desktop/ui/index.html", ui_imports),
    ],
)
def test_what_the_builder_and_the_interface_import_is_in_our_list(
    made: MadeUp, start: str, follow: Callable[[Path], Iterator[Path]]
) -> None:
    """Point 7: an import that leads out of the list is red, for every target."""
    seen, left = set(), [ROOT / start]
    while left:
        path = left.pop()
        if path not in seen:
            seen.add(path)
            left += follow(path)
    needed = {path.relative_to(ROOT).as_posix() for path in seen}
    assert len(needed) > 1, "the imports were not followed"
    missing = {target: sorted(needed - listed(made, target))[:5] for target in TARGETS}
    assert not any(missing.values()), missing


def test_git_overrides_cannot_hide_a_changed_input(made: MadeUp) -> None:
    """Replace refs and inherited repository settings must not select old content."""
    before = made.read()
    later = made.variant(lambda: made.write("builder.py", "changed\n"))
    changed = made.read(commit=later)
    assert moved(before, changed) == {"source"}
    git(made.repo, "replace", later, made.base)
    assert made.read(commit=later, env={"GIT_DIR": str(made.folder / "absent")}) == changed
