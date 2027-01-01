"""Load certificate proofs and check that each tracked issuing site has a role."""

import ast
import os
import re
import tomllib
from pathlib import Path
from typing import Final

from certificates.makers import issuing_sites

SPEC: Final = Path("specs/DREAMFERENCE_CERTIFICATES.md")
ROWS: Final = Path("tests/certificates")
CODEX_PROXY: Final = Path("codex-rs/network-proxy")
OWED: Final = {
    "C-1": {"step 3", "step 5"},
    "C-2": {"step 5"},
    "C-3": {"step 5"},
    "C-4": {"step 6", "step 7"},
    "C-5": {"step 7", "step 8"},
    "C-6": {"step 9", "step 10b"},
    "C-7": {"step 9", "step 10b"},
    "C-8": {"step 9", "step 10b"},
    "C-9": {"step 11"},
    "C-10": {"step 11"},
    "C-11": {"step 13a", "step 10b"},
    "C-12": {"step 13a"},
    "C-13": {"step 13a"},
    "C-14": {"step 18"},
    "C-15": {"step 14"},
    "C-16": {"step 16"},
    "C-17": {"step 16"},
    "C-18": {"step 16"},
    "C-19": {"step 16"},
    "C-20": {"step 16"},
    "C-21": {"step 16"},
    "C-22": {"step 18"},
    "R-1": {"step 5"},
    "T-1": {"step 12b"},
}
EXCLUDED_DIRS: Final = {
    "codex",
    "tests",
    "e2e",
    "test",
    "fixtures",
    "node_modules",
    "target",
    "vendor",
    "scratch",
    "runs",
    "conformance",
    "docs",
    "codex-tests",
    "i18n",
}
SOURCE_SUFFIXES: Final = {".py", ".rs", ".sh", ".bash", ".ps1"}
SIGNALS: Final = (
    "CertificateBuilder",
    "CertificateRevocationListBuilder",
    "X509::builder",
    "self_signed",
    "signed_by",
    "openssl",
    "lego",
    "newOrder",
    "new_order",
    "New-SelfSignedCertificate",
    "/tokens",
)
SKIP_MARKS: Final = {"skip", "skipif", "xfail", "skipTest", "importorskip"}


def _discovered(root: Path, scope: Path = Path()) -> set[tuple[str, str, int]]:
    found = set()
    for folder, dirs, names in os.walk(root / scope):
        dirs[:] = [name for name in dirs if name not in EXCLUDED_DIRS and not name.startswith(".")]
        for name in names:
            path = Path(folder) / name
            if path.suffix not in SOURCE_SUFFIXES or name.endswith(("_tests.rs", "_test.rs")):
                continue
            source = path.read_text(encoding="utf-8-sig")
            if any(signal in source for signal in SIGNALS):
                relative = path.relative_to(root).as_posix()
                found.update(
                    (f"{relative}::{function}", call, occurrence)
                    for function, call, occurrence in issuing_sites(path, source)
                )
    return found


def _skip_mark(node: ast.AST) -> bool:
    if isinstance(node, ast.Call):
        return _skip_mark(node.func)
    if isinstance(node, ast.Name):
        return node.id in SKIP_MARKS
    return isinstance(node, ast.Attribute) and node.attr in SKIP_MARKS


def _module_skips(tree: ast.Module) -> tuple[bool, set[str]]:
    """Find module-wide skips and names assigned to skip marks."""
    aliases: set[str] = set()
    for node in tree.body:
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            continue
        if isinstance(node, ast.Assign):
            names = {target.id for target in node.targets if isinstance(target, ast.Name)}
            value = node.value.func if isinstance(node.value, ast.Call) else node.value
            if (
                names
                and "pytestmark" not in names
                and isinstance(value, ast.Attribute)
                and isinstance(value.value, ast.Attribute)
                and value.value.attr == "mark"
                and _skip_mark(value)
            ):
                aliases.update(names)
                continue
        if any(
            _skip_mark(part) or (isinstance(part, ast.Name) and part.id in aliases)
            for part in ast.walk(node)
        ):
            return True, aliases
    return False, aliases


def _python_case(path: Path, name: str, case: str) -> bool:
    tree = ast.parse(path.read_text(encoding="utf-8"))
    skipped, aliases = _module_skips(tree)
    if skipped:
        return False
    for node in tree.body:
        if not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) or node.name != name:
            continue
        if any(
            _skip_mark(mark) or (isinstance(mark, ast.Name) and mark.id in aliases)
            for mark in node.decorator_list
        ):
            return False
        if any(_skip_mark(child) for child in ast.walk(node) if isinstance(child, ast.Call)):
            return False
        if not case:
            return True
        return _param_case(node, case)
    return False


def _param_case(node: ast.FunctionDef | ast.AsyncFunctionDef, case: str) -> bool:
    for decorator in node.decorator_list:
        for part in ast.walk(decorator):
            if not isinstance(part, ast.Call):
                continue
            if any(_skip_mark(mark) for mark in ast.walk(part)):
                continue
            if any(
                keyword.arg == "id"
                and isinstance(keyword.value, ast.Constant)
                and keyword.value.value == case
                for keyword in part.keywords
            ):
                return True
    return False


def _clock_case(root: Path, reference: str) -> bool:
    file, sep, test = reference.partition("::")
    name, _, case = test.partition("[")
    path = root / file
    if not sep or not path.is_file():
        return False
    if path.suffix == ".py":
        return name.startswith("test_") and _python_case(path, name, case.removesuffix("]"))
    attrs = re.search(
        rf"(?m)((?:^[ \t]*#\[[^\n]+\][ \t]*\n)+)[ \t]*(?:async )?fn {re.escape(name)}\s*\(",
        path.read_text(encoding="utf-8"),
    )
    return bool(attrs and re.search(r"#\[(?:\w+::)*test\]", attrs[1]) and "ignore" not in attrs[1])


def _check_proof(root: Path, row_id: str, entry: dict[str, str]) -> None:
    if proof := entry.get("clock_test"):
        assert not entry.get("owed"), f"{row_id}: a clock test and an owed step are both set"
        assert _clock_case(root, proof), (
            f"{row_id}: clock test missing, skipped or xfailed: {proof}"
        )
    else:
        assert entry.get("owed") in OWED.get(row_id, ()), f"{row_id}: missing clock test"


def _site(entry: dict) -> tuple[str, str, int]:
    return entry["at"], entry["call"], entry.get("occurrence", 1)


def _rows(root: Path) -> dict[str, dict]:
    section = (root / SPEC).read_text(encoding="utf-8").split("### 2.2", 1)[0]
    expected = set(re.findall(r"^\| ((?:C|R|T)-\d+) \|", section, re.MULTILINE))
    rows = {}
    for path in sorted((root / ROWS).glob("*.toml")):
        if path.name == "exceptions.toml":
            continue
        row = tomllib.loads(path.read_text(encoding="utf-8"))
        row_id = row["id"]
        assert row_id not in rows, f"{row_id}: duplicate registry row"
        assert path.stem == re.sub(r"^C-(\d)$", r"C-0\1", row_id), f"{path.name}: wrong id"
        rows[row_id] = row
    assert rows.keys() == expected, (
        f"registry ids missing={sorted(expected - rows.keys())}, extra={sorted(rows.keys() - expected)}"
    )
    return rows


def _registered(root: Path) -> set[tuple[str, str, int]]:
    known = set()
    roles = set()
    name_cases = set()
    for row_id, row in _rows(root).items():
        assert row["name"].strip(), f"{row_id}: missing name"
        if row["ends"]:
            assert row.get("renewed_by", "").strip().lower() not in {"", "nobody", "none"}, (
                f"{row_id}: no renewer"
            )
        else:
            assert row.get("why", "").strip(), f"{row_id}: no reason it cannot expire in use"
        makers = row.get("maker", [])
        if not makers:
            assert row.get("source", "").strip(), f"{row_id}: no maker or source"
            _check_proof(root, row_id, row)
        for maker in makers:
            site = _site(maker)
            role = maker["role"].strip()
            assert role and (site, role) not in roles, (
                f"{row_id}: missing or duplicate role at {site}"
            )
            roles.add((site, role))
            _check_proof(root, row_id, maker)
            if row_id in {"C-14", "C-22"} and (proof := maker.get("clock_test")):
                assert not any(case == proof and other != row_id for case, other in name_cases), (
                    f"{row_id}: the two public names need separate clock cases: {proof}"
                )
                name_cases.add((proof, row_id))
            known.add(site)
    return known


def assert_registry(root: Path, codex: Path | None = None) -> None:
    """Compare registry roles with discovered call sites and validate their proofs."""
    known = _registered(root)
    exceptions = tomllib.loads((root / ROWS / "exceptions.toml").read_text(encoding="utf-8"))
    exempt = set()
    for entry in exceptions.get("exception", []):
        assert entry["kind"] in {"reader", "test", "outside provider"} and entry["reason"].strip()
        assert _site(entry) not in exempt, f"duplicate exception: {_site(entry)}"
        exempt.add(_site(entry))
    assert not known & exempt, f"registered site is also an exception: {known & exempt}"
    found = _discovered(root)
    if codex is not None:
        assert (codex / CODEX_PROXY / "src").is_dir(), f"no network proxy in Codex export: {codex}"
        found |= _discovered(codex, CODEX_PROXY)
    else:
        known = {site for site in known if not site[0].startswith(f"{CODEX_PROXY}/")}
    assert not (found - known - exempt), (
        f"unregistered issuing sites: {sorted(found - known - exempt)}"
    )
    assert not ((known | exempt) - found), (
        f"stale issuing sites: {sorted((known | exempt) - found)}"
    )
