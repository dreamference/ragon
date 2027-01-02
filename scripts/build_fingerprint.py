"""Identify the source, settings and machine used to compile one release target."""

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tomllib

MANIFEST = ".github/build-inputs.toml"
PATHS = "paths"
GITLINK = "160000"
BLOB = b"blob"
TOOLS = {"rustc", "linker", "library", "node", "python"}
SECRET = {"TOKEN", "SECRET", "PASSWORD", "PASSWD", "CREDENTIAL", "CREDENTIALS", "KEY"}


class FingerprintError(ValueError):
    """The named input could not be established."""


def digest(*fields):
    """Hash ordered fields with an eight-byte length before each field."""
    result = hashlib.sha256()
    for field in fields:
        data = field if isinstance(field, bytes) else field.encode("utf-8", "surrogateescape")
        result.update(len(data).to_bytes(8, "big"))
        result.update(data)
    return result.hexdigest()


def git(repo, *args, label, data=None):
    """Read local objects without honoring caller overrides or fetching absent objects."""
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    env.update(GIT_NO_REPLACE_OBJECTS="1", GIT_NO_LAZY_FETCH="1", GIT_ALLOW_PROTOCOL="")
    try:
        proc = subprocess.run(
            ["git", "-C", repo, "--literal-pathspecs", *args],
            env=env,
            input=data,
            capture_output=True,
        )
    except OSError:
        raise FingerprintError("git") from None
    if proc.returncode:
        # A missing subtree may be the only identification git supplies.
        ids = re.findall(rb"\b[0-9a-f]{40,64}\b", proc.stderr)
        raise FingerprintError(" ".join([label, *(i.decode() for i in ids)]))
    return proc.stdout


def keys(table, required, optional=()):
    """Check required and optional table keys before using their values."""
    if not isinstance(table, dict):
        raise FingerprintError(MANIFEST)
    wrong = required.difference(table) | (table.keys() - required - set(optional))
    if wrong:
        raise FingerprintError(f"{MANIFEST}: {min(wrong)}")


def strings(value, name):
    """Validate a list of nonempty text entries."""
    if not isinstance(value, list) or not all(isinstance(s, str) and s for s in value):
        raise FingerprintError(name)
    return value


def entries(common, target, key):
    """Validate and combine the common and target-specific entries."""
    names = strings(common[key], key) + strings(target.get(key, []), key)
    seen = set()
    for name in names:
        if key == PATHS:
            bad = any(part in {"", ".", ".."} for part in name.split("/"))
            bad |= bool(re.search(r"[\\*?\[\]\x00]|^[A-Za-z]:", name))
        else:
            bad = not re.fullmatch(r"[a-zA-Z_][a-zA-Z_0-9]*", name)
            bad |= bool(SECRET.intersection(name.upper().split("_")))
        if bad or name in seen:
            raise FingerprintError(f"{key}: {name}")
        seen.add(name)
    return seen


def read_list(blob):
    """Decode the committed manifest and validate every target definition."""
    try:
        table = tomllib.loads(blob.decode())
    except (UnicodeError, tomllib.TOMLDecodeError):
        raise FingerprintError(MANIFEST) from None
    keys(table, {"form", "shown_id", "paths", "environment", "targets"})
    if type(table["form"]) is not int or table["form"] != 1:
        raise FingerprintError("form")
    if type(table["shown_id"]) is not bool:
        raise FingerprintError("shown_id")
    if not table["paths"]:
        raise FingerprintError("paths")
    if not isinstance(table["targets"], dict) or not table["targets"]:
        raise FingerprintError("targets")
    targets = {}
    for name, spec in table["targets"].items():
        keys(spec, {"machine"}, {"paths", "environment"})
        machine = spec["machine"]
        keys(machine, TOOLS)
        for field, command in machine.items():
            if not strings(command, field):
                raise FingerprintError(field)
        paths = entries(table, spec, "paths")
        targets[name] = paths | {MANIFEST}, entries(table, spec, "environment"), machine
    return table["shown_id"], targets


def tree_rows(data):
    """Decode NUL-delimited Git output without interpreting path punctuation."""
    for record in data.split(b"\0")[:-1]:
        info, path = record.split(b"\t", 1)
        mode, _, oid = info.decode("ascii").split()
        yield path.decode("utf-8", "surrogateescape"), mode, oid


def sources(args):
    """Resolve the committed list and fingerprint its selected objects."""
    commit = (
        git(
            args.repo,
            "rev-parse",
            "--verify",
            "--end-of-options",
            args.commit + "^{commit}",
            label=args.commit,
        )
        .strip()
        .decode()
    )

    def tree(*opts, paths):
        return tree_rows(
            git(
                args.repo,
                "ls-tree",
                "--full-tree",
                "-z",
                *opts,
                commit,
                "--",
                *(p.encode("utf-8") for p in paths),
                label=MANIFEST,
            )
        )

    manifest = list(tree(paths=[MANIFEST]))
    if not manifest or manifest[0][1] not in {"100644", "100755"}:
        raise FingerprintError(MANIFEST)
    shown, targets = read_list(git(args.repo, "cat-file", "blob", manifest[0][2], label=MANIFEST))
    if args.target not in targets:
        raise FingerprintError(f"target: {args.target}")
    paths, names, machine = targets[args.target]
    files = []
    objects = {}
    unmatched = paths.copy()
    for path, mode, oid in sorted(tree("-r", paths=sorted(paths))):
        ancestor = path
        while ancestor:
            unmatched.discard(ancestor)
            ancestor = ancestor.rpartition("/")[0]
        files.append({"path": path, "mode": mode, "hash": oid})
        if mode != GITLINK:
            objects[oid] = path
    if unmatched:
        raise FingerprintError(min(unmatched))
    require_blobs(args.repo, objects)
    source = digest(*(value for row in files for value in (row["path"], row["mode"], row["hash"])))
    return source, files, shown, names, machine


def require_blobs(repo, objects):
    """Refuse an incomplete checkout even when the tree still names a missing blob."""
    # ls-tree only reads trees. Require every selected blob locally, including packed blobs.
    answers = git(
        repo,
        "cat-file",
        "--batch-check=%(objecttype)",
        data="".join(f"{oid}\n" for oid in objects).encode(),
        label=MANIFEST,
    )
    for path, answer in zip(objects.values(), answers.splitlines(), strict=True):
        if answer != BLOB:
            raise FingerprintError(path)


def settings(args, shown, names):
    """Fingerprint build arguments and the presence and value of each declared variable."""
    fields = []
    for key in ["target", "version", "features", "profile"] + (["shown_id"] if shown else []):
        value = getattr(args, key)
        if value is None:
            raise FingerprintError("--" + key.replace("_", "-"))
        fields.extend((key, value))
    for name in sorted(names):
        fields.extend((name, "set", os.environ[name]) if name in os.environ else (name, "unset"))
    return digest(*fields)


def machine_id(commands):
    """Fingerprint the image and the separate output streams of its tool probes."""
    fields = []
    for name in ("ImageOS", "ImageVersion"):
        if not os.environ.get(name):
            raise FingerprintError(name)
        fields.extend((name, os.environ[name]))
    env = dict(os.environ, LC_ALL="C", LANG="C", LANGUAGE="C", TZ="UTC")
    for name, command in sorted(commands.items()):
        try:
            proc = subprocess.run(
                command, capture_output=True, timeout=30, stdin=subprocess.DEVNULL, env=env
            )
        except (OSError, ValueError, subprocess.TimeoutExpired):
            raise FingerprintError(f"{name}: {command[0]}") from None
        if proc.returncode or not (proc.stdout + proc.stderr).strip():
            raise FingerprintError(f"{name}: {command[0]}")
        fields.extend((name, proc.stdout, proc.stderr))
    return digest(*fields)


class ArgumentParser(argparse.ArgumentParser):
    """Report malformed arguments without echoing their values."""

    def error(self, message):
        """Argparse diagnostics can include the full value of an invalid argument."""
        raise FingerprintError("invalid arguments (see --help)")


def main():
    """Write the fingerprint as a single JSON document after every check succeeds."""
    parser = ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--repo", default=".")
    for name in ("commit", "target", "version", "features", "profile", "shown-id"):
        parser.add_argument("--" + name, required=name in {"commit", "target"})
    for name in ("source-only", "explain"):
        parser.add_argument("--" + name, action="store_true")
    options = [word.partition("=")[0] for word in sys.argv[1:] if word.startswith("--")]
    if len(set(options)) != len(options):
        raise FingerprintError("repeated argument")
    args, unknown = parser.parse_known_args()
    if unknown:
        raise FingerprintError("unknown argument")
    source, files, shown, names, commands = sources(args)
    output = {"form": 1, "target": args.target, "source": source}
    if not args.source_only:
        setting = settings(args, shown, names)
        machine = machine_id(commands)
        output.update(settings=setting, machine=machine, name=digest(source, setting, machine))
    if args.explain:
        output["files"] = files
    sys.stdout.write(json.dumps(output, sort_keys=True) + "\n")


if __name__ == "__main__":
    try:
        main()
    except FingerprintError as exc:
        sys.stderr.write(f"{exc}\n")
        sys.exit(2)
