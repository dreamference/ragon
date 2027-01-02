"""Audit the dependency evidence of one finished Cargo build before storing its products."""

import argparse
import hashlib
import os
import re
import stat
import sys
import tarfile
import tomllib
from collections import defaultdict
from collections.abc import Iterator
from functools import cache
from pathlib import Path

MANIFEST = ".github/build-inputs.toml"
NAME = re.compile(r"[A-Za-z_][A-Za-z_0-9]*")
MACHINE = {"rustc", "linker", "library", "node", "python"}
SECRET = set("TOKEN SECRET PASSWORD PASSWD CREDENTIAL CREDENTIALS KEY".split())
PACKAGE_ENV = {
    "CARGO_PKG_" + key
    for key in "NAME VERSION VERSION_MAJOR VERSION_MINOR VERSION_PATCH VERSION_PRE AUTHORS DESCRIPTION HOMEPAGE REPOSITORY LICENSE LICENSE_FILE RUST_VERSION README".split()
}
PACKAGE_ENV.update({"CARGO_MANIFEST_DIR", "CARGO_MANIFEST_PATH", "CARGO_CRATE_NAME"})
SCRIPT_ENV = {"TARGET", "HOST", "PROFILE", "OPT_LEVEL", "DEBUG", "NUM_JOBS", "OUT_DIR"}


class Incomplete(Exception):
    """Only pass diagnostic labels, never evidence text or environment values."""


def need(condition, label):
    """Refuse incomplete evidence using only its public diagnostic label."""
    if not condition:
        raise Incomplete(label)


def table(file):
    """Read TOML without disclosing malformed input lines."""
    with file.open("rb") as stream:
        try:
            return tomllib.load(stream)
        except (ValueError, UnicodeError):
            raise Incomplete(file) from None


def keys(obj, required, optional=()):
    """Require the exact table shape defined by the manifest."""
    need(isinstance(obj, dict), MANIFEST)
    wrong = (required - obj.keys()) | (obj.keys() - required - set(optional))
    if wrong:
        raise Incomplete(min(wrong))


def strings(items, key):
    """Check that a manifest field contains only nonempty strings."""
    need(isinstance(items, list) and all(isinstance(s, str) and s for s in items), key)
    return items


def declarations(repo, target):
    """Validate the manifest and select common and target-specific inputs."""
    data = table(repo / MANIFEST)
    keys(data, {"form", "shown_id", "paths", "environment", "targets"})
    need(type(data["form"]) is int and data["form"] == 1, "form")
    need(type(data["shown_id"]) is bool, "shown_id")
    need(data["paths"], "paths")
    need(isinstance(data["targets"], dict) and target in data["targets"], target)
    for name, spec in data["targets"].items():
        keys(spec, {"machine"}, {"paths", "environment"})
        keys(spec["machine"], MACHINE)
        for key, command in spec["machine"].items():
            need(strings(command, key), key)
        combined = {}
        for key in ("paths", "environment"):
            items = strings(data[key], key) + strings(spec.get(key, []), key)
            need(len(set(items)) == len(items), key)
            for item in items:
                if key == "paths":
                    need(
                        not set(item.split("/")) & {"", ".", ".."}
                        and not re.search(r"[\\*?\[\]\x00]|^[A-Za-z]:", item),
                        key,
                    )
                else:
                    need(
                        NAME.fullmatch(item) and not SECRET.intersection(item.upper().split("_")),
                        key,
                    )
            combined[key] = items
        if name == target:
            roots = {repo / path for path in [MANIFEST, *combined["paths"]]}
            names = set(combined["environment"])
    return roots, names


def text_file(path):
    """Read UTF-8 evidence, naming the file on a decoding error."""
    try:
        return path.read_text(encoding="utf-8")
    except UnicodeError:
        raise Incomplete(path) from None


def words(line):
    """Split make-rule words while preserving escaped separators."""
    # Rust escapes whitespace. Keep ordinary backslashes in Windows paths.
    return [
        re.sub(r"\\([\s\\#:])", r"\1", token) for token in re.findall(r"(?:\\.|[^\s\\])+", line)
    ]


def logical_lines(data: str, path: Path) -> Iterator[str]:
    """Continue make rules only. Compiler environment values have their own escaping."""
    prefix = ""
    for line in data.removesuffix("\n").split("\n"):
        need(not re.search(r"[\x00-\x08\x0a-\x1f]", line), path)
        if not prefix and line.startswith("# env-dep:"):
            yield line
        elif line.endswith("\\"):
            prefix += line[:-1] + " "
        else:
            yield prefix + line
            prefix = ""
    need(not prefix, path)


def evidence(path, compiler):
    """Collect products, source paths and environment names from one dep-info file."""
    data = text_file(path)
    need(data.endswith("\n"), path)
    products, inputs, closing, names = set(), {}, set(), set()
    for line in logical_lines(data, path):
        if not line.strip():
            continue
        if line.startswith("# env-dep:"):
            name = line.removeprefix("# env-dep:").partition("=")[0]
            need(NAME.fullmatch(name), path)
            names.add(name)
            continue
        rule = re.search(r"(?<!\\):(?=\s|$)", line)
        need(rule, path)
        left = words(line[: rule.start()])
        right = words(line[rule.end() :])
        need(left, path)
        if right:
            products.update(left)
            inputs.update(dict.fromkeys(right))
        else:
            closing.update(left)
    need(products and inputs, path)
    if compiler:
        need(closing == inputs.keys(), path)
    return products, inputs, names


@cache
def archive_files(archive, checksum):
    """Index the regular members only after checking Cargo's cached download."""
    members = {}
    with archive.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != checksum:
            return members
        stream.seek(0)
        try:
            with tarfile.open(fileobj=stream, mode="r|gz") as crate:
                for member in crate:
                    if member.isfile():
                        need(member.name not in members, archive)
                        with crate.extractfile(member) as content:
                            digest = hashlib.sha256()
                            for block in iter(lambda: content.read(65536), b""):
                                digest.update(block)
                            members[member.name] = digest.hexdigest()
        except (tarfile.TarError, EOFError):
            raise Incomplete(archive) from None
    return members


class Audit:
    """Validate the evidence from one Cargo invocation and its host-side helpers."""

    def __init__(self, args):
        """Read the declarations and lock before walking the build directory."""
        self.repo = args.repo.resolve(strict=True)
        self.target = args.target_dir.resolve(strict=True)
        self.lock = args.lock.resolve(strict=True)
        self.cargo = args.cargo_home.resolve(strict=True)
        self.tools = tuple(p.resolve(strict=True) for p in args.toolchain)
        mark = args.started.stat()
        need(stat.S_ISREG(mark.st_mode) and mark.st_size == 0, args.started)
        self.start = mark.st_mtime_ns
        self.roots, self.env = declarations(self.repo, args.target)
        packages = table(self.lock).get("package")
        need(isinstance(packages, list) and packages, self.lock)
        self.locked = {}
        self.registry = {}
        self.git = []
        for pkg in packages:
            need(
                isinstance(pkg, dict)
                and all(isinstance(pkg.get(k), str) and pkg[k] for k in ("name", "version")),
                self.lock,
            )
            ident = (pkg["name"], pkg["version"])
            need(ident not in self.locked, self.lock)
            source = pkg.get("source", "")
            need(isinstance(source, str), self.lock)
            self.locked[ident] = source
            if source.startswith("registry+"):
                self.registry["-".join(ident)] = (
                    ident,
                    pkg.get("checksum", ""),
                )
            if source.startswith("git+"):
                rev = source.rpartition("#")[2]
                need(re.fullmatch("[0-9a-f]{40}", rev), self.lock)
                self.git.append(
                    (
                        rev,
                        ident,
                        source[4:]
                        .split("?")[0]
                        .split("#")[0]
                        .rstrip("/")
                        .rsplit("/", 1)[-1]
                        .removesuffix(".git"),
                    )
                )
        self.expected = set(self.locked)
        if args.crates:
            self.expected = set()
            for line in text_file(args.crates).splitlines():
                ident = tuple(line.split())
                need(len(ident) == 2, args.crates)
                need(ident in self.locked and ident not in self.expected, " ".join(ident))
                self.expected.add(ident)
        self.seen = set()
        self.problems = set()
        self.packages = defaultdict(set)
        self.generated = defaultdict(set)
        self.env_reads = []
        self.scripts = set()

    def fresh(self, path):
        """Require an artifact timestamp strictly after the build marker."""
        need(path.stat().st_mtime_ns > self.start, path)

    @cache
    def external(self, path):
        """Identify a registry or revision-pinned Git checkout by path components."""
        if path.is_relative_to(self.cargo):
            parts = path.relative_to(self.cargo).parts
            if len(parts) >= 4 and parts[:2] == ("registry", "src"):
                ident, checksum = self.registry.get(parts[3], (None, ""))
                valid = bool(re.fullmatch("[0-9a-f]{64}", checksum))
                archive = self.cargo / "registry/cache" / parts[2] / (parts[3] + ".crate")
                if valid and os.path.lexists(archive):
                    expected = archive_files(archive, checksum).get("/".join(parts[3:]))
                    valid = False
                    if expected and path.is_file():
                        with path.open("rb") as stream:
                            valid = expected == hashlib.file_digest(stream, "sha256").hexdigest()
                return ident, self.cargo.joinpath(*parts[:4]), valid
            if len(parts) >= 4 and parts[:2] == ("git", "checkouts"):
                for rev, ident, repository in self.git:
                    if (
                        parts[2].rpartition("-")[0] == repository
                        and len(parts[3]) >= 7
                        and rev.startswith(parts[3])
                    ):
                        return ident, self.cargo.joinpath(*parts[:4]), True
        return None, None, False

    @cache
    def owner(self, source):
        """Identify the package containing the compilation unit's first source."""
        external, root, _ = self.external(source)
        if external:
            return external, root
        for parent in source.parents:
            if not parent.is_relative_to(self.repo):
                break
            manifest = parent / "Cargo.toml"
            if manifest.is_file():
                pkg = table(manifest).get("package", {})
                ident = (pkg.get("name"), pkg.get("version"))
                if ident[1] == {"workspace": True}:
                    ident = (
                        ident[0],
                        table(self.lock.parent / "Cargo.toml")["workspace"]["package"]["version"],
                    )
                need(ident in self.locked and not self.locked[ident], manifest)
                return ident, parent
        return None, None

    def allowed(self, path):
        """Check the path against declared and build-owned roots."""
        return (
            any(p in self.roots for p in (path, *path.parents))
            or path.is_relative_to(self.target)
            or any(path.is_relative_to(p) for p in self.tools)
            or self.external(path)[2]
        )

    @cache
    def undeclared_link(self, path):
        """Find an undeclared link anywhere along the route to a permitted input."""
        # resolve(strict=True) already checked the complete path for cycles.
        for link in (path, *path.parents):
            if link.is_symlink():
                place = link.parent.resolve(strict=True) / link.name
                if not self.allowed(place):
                    return place
                nested = self.undeclared_link(place.parent / link.readlink())
                if nested is not None:
                    return nested
        return None

    @cache
    def read(self, path):
        """Classify an observed source by its resolved path and record any violation."""
        actual = path.resolve(strict=True)
        if actual.is_relative_to(self.target):
            self.fresh(actual)
        named = actual
        if self.allowed(actual):
            link = self.undeclared_link(path)
            if link is None:
                return actual
            named = link
        shown = named.relative_to(self.repo) if named.is_relative_to(self.repo) else named
        self.problems.add(f"undeclared file: {shown.as_posix()}")
        return actual

    def dep(self, path, profile):
        """Verify products and associate compiler observations with a package and profile."""
        self.fresh(path)
        location = path.relative_to(profile).parts
        compiler = len(location) > 1
        is_script = location[0] == "build"
        if compiler:
            need(
                (location[0] in {"deps", "examples"} and len(location) == 2)
                or (is_script and len(location) == 3),
                path,
            )
        products, sources, names = evidence(path, compiler)
        own_dep = False
        for word in sorted(products):
            product = (self.lock.parent / word).resolve(strict=True)
            need(product.is_relative_to(profile) and product.is_file(), path)
            own_dep |= product == path
            self.fresh(product)
        if compiler:
            need(own_dep and len(products) > 1, path)
        actual = [self.read(self.lock.parent / word) for word in sources]
        ident, root = self.owner(actual[0]) if compiler else (None, None)
        if compiler and not ident:
            need(any(not self.allowed(p) for p in actual), path)
        if ident:
            self.packages[ident[0]].add((ident, root))
            if is_script:
                self.scripts.add(ident)
            else:
                self.seen.add(ident)
        # Compiling build.rs is a rustc invocation. Cargo's runtime script
        # environment and the script's later rustc-env output do not apply.
        self.env_reads.append((names, (profile, None if is_script else ident), False))

    def script(self, folder, profile):
        """Interpret a build script relative to its package directory."""
        path = folder / "output"
        need(not path.is_symlink(), path)
        self.fresh(path)
        candidates = self.packages[folder.name.rpartition("-")[0]]
        need(len(candidates) == 1, folder)
        ident, root = next(iter(candidates))
        need(ident in self.scripts and (profile, ident) not in self.generated, folder)
        supplied = self.generated[profile, ident]
        observed = False
        data = text_file(path)
        need(not data or data.endswith("\n"), path)
        for line in data.split("\n"):
            directive = re.match(
                r"^cargo::?(rerun-if-changed|rerun-if-env-changed|rustc-env)=(.*)$", line
            )
            if not directive:
                need(
                    not re.match(
                        r"^cargo::?(?:rerun-if-(?:changed|env-changed)|rustc-env)(?:$|\s)", line
                    ),
                    path,
                )
                continue
            key, value = directive.groups()
            if key == "rerun-if-changed":
                need(value, path)
                self.read(root / value)
            else:
                name, sep, _ = value.partition("=")
                need(NAME.fullmatch(name) and bool(sep) == (key == "rustc-env"), path)
                if sep:
                    supplied.add(name)
                else:
                    self.env_reads.append(({name}, (profile, ident), True))
            observed |= key.startswith("rerun-")
        if not observed:
            self.read(root)

    def run(self):
        """Collect all evidence before returning any undeclared inputs."""
        profiles, triples, outputs = set(), set(), []
        count = 0

        def failed(error):
            raise error

        for base, dirs, files in os.walk(self.target, onerror=failed):
            folder = Path(base)
            need(not any((folder / d).is_symlink() for d in dirs), folder)
            dirs.sort()
            for name in sorted(files):
                if not name.endswith(".d"):
                    continue
                path = folder / name
                need(not path.is_symlink(), path)
                parts = path.relative_to(self.target).parts
                need(len(parts) >= 2, path)
                depth = 1 if len(parts) == 2 or parts[1] in {"deps", "build", "examples"} else 2
                profile = self.target.joinpath(*parts[:depth])
                profiles.add(profile.name)
                if depth == 2:
                    triples.add(parts[0])
                self.dep(path, profile)
                count += 1
            if folder.parent.name == "build" and (
                "output" in files or "out" in dirs or not any(n.endswith(".d") for n in files)
            ):
                outputs.append((folder, folder.parent.parent))
        need(count, self.target)
        need(len(profiles) == 1, "profiles " + " ".join(sorted(profiles)))
        need(len(triples) <= 1, "targets " + " ".join(sorted(triples)))
        for folder, profile in outputs:
            self.script(folder, profile)
        missing_scripts = self.scripts - {ident for _, ident in self.generated}
        if missing_scripts:
            raise Incomplete("output: " + " ".join(min(missing_scripts)))
        difference = self.seen ^ self.expected
        if difference:
            raise Incomplete(" ".join(min(difference)))
        for names, unit, script in self.env_reads:
            allowed = PACKAGE_ENV | self.env
            if script:
                allowed |= SCRIPT_ENV
            elif unit in self.generated:
                allowed.update(self.generated[unit])
                allowed.add("OUT_DIR")
            self.problems.update("undeclared name: " + name for name in names - allowed)
        return sorted(self.problems)


def main(argv):
    """Run the read-only postcompile check and return its status."""
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    for key in (
        "repo",
        "target",
        "target-dir",
        "lock",
        "cargo-home",
        "toolchain",
        "started",
        "crates",
    ):
        flag = "--" + key
        if key != "toolchain" and sum(word.split("=", 1)[0] == flag for word in argv) > 1:
            parser.error("repeated " + flag)
        parser.add_argument(
            flag,
            required=key not in {"repo", "crates"},
            default=Path.cwd() if key == "repo" else None,
            type=str if key == "target" else Path,
            action="append" if key == "toolchain" else "store",
        )
    args = parser.parse_args(argv)
    try:
        problems = Audit(args).run()
    except (OSError, Incomplete, KeyError, ValueError, TypeError, RuntimeError) as error:
        label = (
            error.filename
            if isinstance(error, OSError)
            else str(error)
            if isinstance(error, Incomplete)
            else "invalid build evidence"
        )
        print(label, file=sys.stderr)
        return 2
    for problem in problems:
        print(problem)
    return int(bool(problems))


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
