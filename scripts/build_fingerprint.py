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
TOOLS = {"rustc", "linker", "library", "node", "python"}
SECRET = {"TOKEN", "SECRET", "PASSWORD", "PASSWD", "CREDENTIAL", "CREDENTIALS", "KEY"}


class Refused(ValueError):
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
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    env.update(GIT_NO_REPLACE_OBJECTS="1", GIT_NO_LAZY_FETCH="1", GIT_ALLOW_PROTOCOL="")
    proc = subprocess.run(
        ["git", "-C", repo, "--literal-pathspecs", *args],
        env=env,
        input=data,
        capture_output=True,
    )
    if proc.returncode:
        # A missing subtree may be the only identification git supplies.
        ids = re.findall(rb"\b[0-9a-f]{40,64}\b", proc.stderr)
        raise Refused(" ".join([label, *(i.decode() for i in ids)]))
    return proc.stdout


def keys(table, required, optional=()):
    if not isinstance(table, dict):
        raise Refused(MANIFEST)
    wrong = required.difference(table) | (table.keys() - required - set(optional))
    if wrong:
        raise Refused(f"{MANIFEST}: {min(wrong)}")


def strings(value, name):
    if not isinstance(value, list) or not all(isinstance(s, str) and s for s in value):
        raise Refused(name)
    return value


def entries(common, target, key):
    names = strings(common[key], key) + strings(target.get(key, []), key)
    seen = set()
    for name in names:
        if key == "paths":
            bad = any(part in {"", ".", ".."} for part in name.split("/"))
            bad |= bool(re.search(r"[\\*?\[\]\x00]|^[A-Za-z]:", name))
        else:
            bad = not re.fullmatch(r"[a-zA-Z_][a-zA-Z_0-9]*", name)
            bad |= bool(SECRET.intersection(name.upper().split("_")))
        if bad or name in seen:
            raise Refused(f"{key}: {name}")
        seen.add(name)
    return seen


def read_list(blob):
    try:
        table = tomllib.loads(blob.decode())
    except (UnicodeError, tomllib.TOMLDecodeError):
        raise Refused(MANIFEST) from None
    keys(table, {"form", "shown_id", "paths", "environment", "targets"})
    if type(table["form"]) is not int or table["form"] != 1:
        raise Refused("form")
    if type(table["shown_id"]) is not bool:
        raise Refused("shown_id")
    if not table["paths"]:
        raise Refused("paths")
    if not isinstance(table["targets"], dict) or not table["targets"]:
        raise Refused("targets")
    targets = {}
    for name, spec in table["targets"].items():
        keys(spec, {"machine"}, {"paths", "environment"})
        machine = spec["machine"]
        keys(machine, TOOLS)
        for field, command in machine.items():
            if not strings(command, field):
                raise Refused(field)
        paths = entries(table, spec, "paths")
        targets[name] = paths | {MANIFEST}, entries(table, spec, "environment"), machine
    return table["shown_id"], targets


def tree_rows(data):
    for record in data.split(b"\0")[:-1]:
        info, path = record.split(b"\t", 1)
        mode, _, oid = info.decode("ascii").split()
        yield path.decode("utf-8", "surrogateescape"), mode, oid


def sources(args):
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
                *paths,
                label=MANIFEST,
            )
        )

    manifest = list(tree(paths=[MANIFEST]))
    if not manifest or manifest[0][1] not in {"100644", "100755"}:
        raise Refused(MANIFEST)
    shown, targets = read_list(git(args.repo, "cat-file", "blob", manifest[0][2], label=MANIFEST))
    if args.target not in targets:
        raise Refused(f"target: {args.target}")
    paths, names, machine = targets[args.target]
    rows = sorted(tree("-r", "-t", paths=sorted(paths)))
    matched = set()
    files = []
    objects = {}
    for path, mode, oid in rows:
        # ls-tree -t also emits the ancestor trees of exact file selections.
        if path in paths:
            matched.add(path)
        if mode == "040000":
            continue
        files.append(dict(path=path, mode=mode, hash=oid))
        if mode != "160000":
            objects[oid] = path
    if paths - matched:
        raise Refused(min(paths - matched))
    # ls-tree only reads trees. Require every selected blob locally, including packed blobs.
    answers = git(
        args.repo,
        "cat-file",
        "--batch-check=%(objecttype)",
        data="".join(f"{oid}\n" for oid in objects).encode(),
        label=MANIFEST,
    )
    for path, answer in zip(objects.values(), answers.splitlines(), strict=True):
        if answer != b"blob":
            raise Refused(path)
    source = digest(*(value for row in files for value in (row["path"], row["mode"], row["hash"])))
    return source, files, shown, names, machine


def settings(args, shown, names):
    fields = []
    for key in ["target", "version", "features", "profile"] + (["shown_id"] if shown else []):
        value = getattr(args, key)
        if value is None:
            raise Refused("--" + key.replace("_", "-"))
        fields.extend((key, value))
    for name in sorted(names):
        fields.extend((name, "set", os.environ[name]) if name in os.environ else (name, "unset"))
    return digest(*fields)


def machine_id(commands):
    fields = []
    for name in ("ImageOS", "ImageVersion"):
        if not os.environ.get(name):
            raise Refused(name)
        fields.extend((name, os.environ[name]))
    for name, command in sorted(commands.items()):
        try:
            proc = subprocess.run(
                command, capture_output=True, timeout=30, stdin=subprocess.DEVNULL
            )
        except (OSError, ValueError, subprocess.TimeoutExpired):
            raise Refused(name) from None
        if proc.returncode or not (proc.stdout + proc.stderr).strip():
            raise Refused(name)
        fields.extend((name, proc.stdout, proc.stderr))
    return digest(*fields)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--repo", default=".")
    for name in ("commit", "target", "version", "features", "profile", "shown-id"):
        parser.add_argument("--" + name, required=name in {"commit", "target"})
    for name in ("source-only", "explain"):
        parser.add_argument("--" + name, action="store_true")
    options = [word.partition("=")[0] for word in sys.argv[1:] if word.startswith("--")]
    if len(set(options)) != len(options):
        raise Refused("repeated argument")
    args, unknown = parser.parse_known_args()
    if unknown:
        raise Refused("unknown argument")
    source, files, shown, names, commands = sources(args)
    output = dict(form=1, target=args.target, source=source)
    if not args.source_only:
        setting = settings(args, shown, names)
        machine = machine_id(commands)
        output.update(settings=setting, machine=machine, name=digest(source, setting, machine))
    if args.explain:
        output["files"] = files
    print(json.dumps(output, sort_keys=True))


if __name__ == "__main__":
    try:
        main()
    except Refused as exc:
        print(str(exc), file=sys.stderr)
        sys.exit(2)
