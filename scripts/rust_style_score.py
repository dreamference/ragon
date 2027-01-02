"""Count the Rust style measures of docs/dev/rust-style.md in our own crates, without any model.

Per crate: explicit lifetime parameters, `Rc<RefCell` types, hand-written `impl From<..>` for an
error type, and the error crates its manifest names. Standard library only: no cargo, no network.
The same tree gives the same bytes. JSON goes to standard output, one line for people to standard
error.

    python3 scripts/rust_style_score.py [--root DIR] [--write-baseline FILE]

The counting is lexical, not a compiler: comments and strings are skipped, macros are read as
written, and a type is an error type by its name (`..Error`, `..Err`), because its crate derives or
implements `Error` for it, or because its crate declares it and returns it as a `Result`'s error.
A lifetime or `Rc<RefCell` under a `// hot-path: <measurement>`
comment (on the same line, or in the comment block right above) is reported apart, not counted.
"""

import argparse
import json
import os
import re
import sys
import tomllib
from pathlib import Path
from typing import Final, NamedTuple

MEASURES: Final[tuple[str, ...]] = ("lifetime_params", "rc_refcell", "error_from_impls")
ERROR_CRATES: Final[tuple[str, ...]] = (
    "anyhow",
    "color-eyre",
    "eyre",
    "miette",
    "snafu",
    "thiserror",
)
# Not our code: the upstream submodule, fixtures, job run folders, build and vendor output.
SKIPPED_TOP: Final[tuple[str, ...]] = ("codex", "runs", "tests/fixtures")
SKIPPED_NAMES: Final[frozenset[str]] = frozenset({"target", "node_modules", "vendor"})

# One alternative per token kind; comments, strings and character literals are matched first so
# that nothing inside them is read as code.
TOKEN: Final[re.Pattern[str]] = re.compile(
    r"""
      (?P<line_comment>//[^\n]*)
    | (?P<block_comment>/\*)
    | (?P<raw_string>(?:br|cr|r)(?P<hashes>\#*)"(?:.|\n)*?"(?P=hashes))
    | (?P<string>[bc]?"(?:\\(?:.|\n)|[^"\\])*")
    | (?P<char>b?'(?:\\(?:u\{[0-9a-fA-F_]*\}|x[0-9a-fA-F]{2}|.)|[^'\\\n])')
    | (?P<lifetime>'[^\W\d]\w*)
    | (?P<ident>(?:r\#)?[^\W\d]\w*)
    | (?P<punct>::|->|=>|[^\s\w])
    """,
    re.VERBOSE,
)
BLOCK_EDGE: Final[re.Pattern[str]] = re.compile(r"/\*|\*/")
HOT_PATH: Final[re.Pattern[str]] = re.compile(r"//.*\bhot-path:\s*\S")


class Token(NamedTuple):
    """One code token and the line it starts on."""

    text: str
    kind: str
    line: int


def tokenize(source: str) -> list[Token]:
    """Return the code tokens of `source`, without comments.

    Args:
        source: A Rust file's text.

    Returns:
        The tokens in order, each with its 1-based line.
    """
    tokens: list[Token] = []
    position, line = 0, 1
    while match := TOKEN.search(source, position):
        line += source.count("\n", position, match.start())
        kind = match.lastgroup or "punct"
        if kind == "hashes":
            kind = "raw_string"
        end = match.end()
        if kind == "block_comment":
            depth = 1
            while depth and (edge := BLOCK_EDGE.search(source, end)):
                depth += 1 if edge.group() == "/*" else -1
                end = edge.end()
            end = len(source) if depth else end
        elif kind != "line_comment":
            tokens.append(Token(match.group(), kind, line))
        line += source.count("\n", match.start(), end)
        position = end
    return tokens


def text_at(tokens: list[Token], index: int) -> str:
    """Return the token's text, or an empty string past either end."""
    return tokens[index].text if 0 <= index < len(tokens) else ""


def generic_list(tokens: list[Token], opening: int) -> tuple[list[int], int]:
    """Read the `<...>` that starts at `opening`.

    Args:
        tokens: The file's tokens.
        opening: The index of the `<`.

    Returns:
        The indexes of the lifetimes declared as its parameters, and the index after the `>`.
    """
    found: list[int] = []
    angles, brackets, at_start = 0, 0, False
    for index in range(opening, len(tokens)):
        text = tokens[index].text
        if text in ("(", "[", "{"):
            brackets += 1
        elif text in (")", "]", "}"):
            brackets -= 1
        elif brackets:
            continue
        elif text == "<":
            angles += 1
            at_start = angles == 1
            continue
        elif text == ">":
            angles -= 1
            if not angles:
                return found, index + 1
        elif at_start and tokens[index].kind == "lifetime" and text not in ("'_", "'static"):
            found.append(index)
        at_start = text == "," and angles == 1 and not brackets
    return found, len(tokens)


def declared_lifetimes(tokens: list[Token]) -> list[int]:
    """Return the indexes of every lifetime parameter declaration (`<'a>`, `for<'a>`)."""
    found: list[int] = []
    for index, token in enumerate(tokens):
        if token.text in ("impl", "for") and text_at(tokens, index + 1) == "<":
            found += generic_list(tokens, index + 1)[0]
        elif token.text in ("fn", "struct", "enum", "union", "trait", "type"):
            if text_at(tokens, index + 2) == "<":
                found += generic_list(tokens, index + 2)[0]
    return found


def rc_refcells(tokens: list[Token]) -> list[int]:
    """Return the index of every `Rc<RefCell` (the path to `RefCell` and a turbofish allowed)."""
    found: list[int] = []
    for index, token in enumerate(tokens):
        if token.text != "Rc":
            continue
        after = index + 1
        if text_at(tokens, after) == "::":
            after += 1
        if text_at(tokens, after) != "<":
            continue
        after += 1
        while text_at(tokens, after) == "::" or text_at(tokens, after + 1) == "::":
            after += 1
        if text_at(tokens, after) == "RefCell":
            found.append(index)
    return found


def path_end(tokens: list[Token], index: int) -> tuple[str, int]:
    """Read a type path from `index`; return its last name and the index after it."""
    name = ""
    while index < len(tokens):
        text = tokens[index].text
        if text == "<":
            index = generic_list(tokens, index)[1]
        elif text == "::" or tokens[index].kind == "lifetime" or text in ("&", "mut", "dyn"):
            index += 1
        elif tokens[index].kind == "ident" and text not in ("for", "where"):
            name = text
            index += 1
        else:
            break
    return name, index


def trait_impls(tokens: list[Token]) -> list[tuple[str, str, int]]:
    """Return (trait, type, token index) of every `impl Trait for Type` written out."""
    found: list[tuple[str, str, int]] = []
    for index, token in enumerate(tokens):
        if token.text != "impl":
            continue
        after = index + 1
        if text_at(tokens, after) == "<":
            after = generic_list(tokens, after)[1]
        trait, after = path_end(tokens, after)
        if trait and text_at(tokens, after) == "for":
            found.append((trait, path_end(tokens, after + 1)[0], index))
    return found


def derived_errors(tokens: list[Token]) -> set[str]:
    """Return the names of the types that `derive` an `Error`."""
    names: set[str] = set()
    derives_error = False
    for index, token in enumerate(tokens):
        if token.text == "derive" and text_at(tokens, index + 1) == "(":
            after = index + 2
            while text_at(tokens, after) not in (")", ""):
                derives_error = derives_error or text_at(tokens, after) == "Error"
                after += 1
        elif derives_error and token.text in ("struct", "enum"):
            names.add(text_at(tokens, index + 1))
            derives_error = False
    return names


def result_errors(tokens: list[Token]) -> tuple[set[str], set[str]]:
    """Return the names used as `E` in a `Result<_, E>`, and the types this file declares."""
    declared = {
        text_at(tokens, index + 1)
        for index, token in enumerate(tokens)
        if token.text in ("struct", "enum")
    }
    used: set[str] = set()
    for index, token in enumerate(tokens):
        if token.text != "Result" or text_at(tokens, index + 1) != "<":
            continue
        angles, brackets = 0, 0
        for after in range(index + 1, len(tokens)):
            text = tokens[after].text
            angles += (text == "<") - (text == ">")
            brackets += (text in ("(", "[", "{")) - (text in (")", "]", "}"))
            if not angles or brackets < 0:
                break
            if text == "," and angles == 1 and not brackets:
                used.add(path_end(tokens, after + 1)[0])
                break
    return used, declared


def hot_path_marked(lines: list[str], line: int) -> bool:
    """Say whether a `hot-path:` comment covers the 1-based `line`."""
    if HOT_PATH.search(lines[line - 1]):
        return True
    for above in range(line - 2, -1, -1):
        stripped = lines[above].strip()
        if not stripped.startswith(("//", "#[")):
            return False
        if HOT_PATH.search(stripped):
            return True
    return False


def crate_directories(root: Path) -> tuple[dict[str, dict], list[str]]:
    """Walk the tree.

    Args:
        root: The checkout.

    Returns:
        Our packages' manifests by directory, and our Rust files, both as relative POSIX paths.
    """
    manifests: dict[str, dict] = {}
    sources: list[str] = []
    for directory, folders, files in os.walk(root):
        relative = Path(directory).relative_to(root).as_posix()
        prefix = "" if relative == "." else f"{relative}/"
        folders[:] = sorted(
            name
            for name in folders
            if name not in SKIPPED_NAMES
            and not name.startswith(".")
            and f"{prefix}{name}" not in SKIPPED_TOP
        )
        for name in sorted(files):
            if name.endswith(".rs"):
                sources.append(f"{prefix}{name}")
            elif name == "Cargo.toml":
                manifest = tomllib.loads((Path(directory) / name).read_text(encoding="utf-8"))
                if "package" in manifest:
                    manifests[relative] = manifest
    return manifests, sorted(sources)


def error_crates(manifest: dict) -> list[str]:
    """Return the error crates among a manifest's dependencies (dev-dependencies left out)."""
    tables = [manifest, *manifest.get("target", {}).values()]
    named: set[str] = set()
    for table in tables:
        for key in ("dependencies", "build-dependencies"):
            for name, spec in table.get(key, {}).items():
                named.add(spec.get("package", name) if isinstance(spec, dict) else name)
    return sorted(named.intersection(ERROR_CRATES))


def owning_crate(path: str, manifests: dict[str, dict]) -> str | None:
    """Return the nearest package directory above `path`."""
    for parent in Path(path).parents:
        if parent.as_posix() in manifests:
            return parent.as_posix()
    return None


def score(root: Path) -> dict:
    """Count the measures of every crate and file under `root`.

    Args:
        root: The checkout.

    Returns:
        The report: `crates` by directory, `files` with at least one count or hot-path use, and
        `totals`.
    """
    manifests, sources = crate_directories(root)
    crates = {
        directory: {
            "name": manifest["package"]["name"],
            "error_crates": error_crates(manifest),
            "files": 0,
            "hot_path": 0,
            **dict.fromkeys(MEASURES, 0),
        }
        for directory, manifest in manifests.items()
    }
    parsed: list[tuple[str, str, str, list[Token]]] = []
    used: dict[str, set[str]] = {directory: set() for directory in manifests}
    declared: dict[str, set[str]] = {directory: set() for directory in manifests}
    errors: dict[str, set[str]] = {directory: set() for directory in manifests}
    for path in sources:
        crate = owning_crate(path, manifests)
        if crate is None:
            continue
        source = (root / path).read_text(encoding="utf-8", errors="replace")
        tokens = tokenize(source)
        parsed.append((path, crate, source, tokens))
        in_result, in_file = result_errors(tokens)
        used[crate] |= in_result
        declared[crate] |= in_file
        errors[crate] |= derived_errors(tokens)
        errors[crate] |= {kind for trait, kind, _ in trait_impls(tokens) if trait == "Error"}

    for crate in manifests:
        errors[crate] |= used[crate] & declared[crate]

    files: dict[str, dict[str, int]] = {}
    for path, crate, source, tokens in parsed:
        lines = source.split("\n")
        counts = dict.fromkeys((*MEASURES, "hot_path"), 0)
        for measure, found in (
            ("lifetime_params", declared_lifetimes(tokens)),
            ("rc_refcell", rc_refcells(tokens)),
        ):
            for index in found:
                marked = hot_path_marked(lines, tokens[index].line)
                counts["hot_path" if marked else measure] += 1
        counts["error_from_impls"] = sum(
            trait == "From" and (kind.endswith(("Error", "Err")) or kind in errors[crate])
            for trait, kind, _ in trait_impls(tokens)
        )
        crates[crate]["files"] += 1
        for measure, count in counts.items():
            crates[crate][measure] += count
        if any(counts.values()):
            files[path] = counts
    totals = {
        key: sum(crate[key] for crate in crates.values())
        for key in ("files", "hot_path", *MEASURES)
    }
    totals["crates"] = len(crates)
    return {"tool": "rust_style_score", "version": 1, "totals": totals, "crates": crates,
            "files": files}  # fmt: skip


def baseline(report: dict) -> dict[str, dict[str, int]]:
    """Return what the ratchet records: each file's counts above zero."""
    kept = {
        path: {measure: counts[measure] for measure in MEASURES if counts[measure]}
        for path, counts in report["files"].items()
    }
    return {path: counts for path, counts in kept.items() if counts}


def summary(report: dict) -> str:
    """Return the report as one line."""
    totals = report["totals"]
    return (
        f"Rust style: {totals['lifetime_params']} explicit lifetime parameters, "
        f"{totals['rc_refcell']} Rc<RefCell, {totals['error_from_impls']} hand-written error "
        f"From impls, {totals['hot_path']} on named hot paths; "
        f"{totals['files']} files in {totals['crates']} crates."
    )


def main(argv: list[str]) -> int:
    """Print the report, and write the baseline when asked."""
    parser = argparse.ArgumentParser(description=(__doc__ or "").partition("\n")[0])
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--write-baseline", type=Path, metavar="FILE")
    arguments = parser.parse_args(argv)
    report = score(arguments.root)
    if arguments.write_baseline:
        text = json.dumps(baseline(report), indent=1, sort_keys=True) + "\n"
        arguments.write_baseline.write_text(text, encoding="utf-8")
    print(json.dumps(report, indent=1, sort_keys=True))
    print(summary(report), file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
