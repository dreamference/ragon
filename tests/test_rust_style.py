"""The Rust style counter, and the ratchet over its counts (docs/dev/rust-style.md, #7361).

The ratchet: no file's count of explicit lifetime parameters, `Rc<RefCell` or hand-written error
`impl From` may rise above `tests/rust_style_baseline.json`, and a file missing from it (a new
file) has none outside a `// hot-path:` comment. Lowering the baseline after a cleanup:
    python3 scripts/rust_style_score.py --write-baseline tests/rust_style_baseline.json
"""

import importlib.util
import json
from pathlib import Path
from typing import Final

REPO_ROOT: Final[Path] = Path(__file__).resolve().parent.parent
BASELINE_PATH: Final[Path] = REPO_ROOT / "tests" / "rust_style_baseline.json"

_SPEC = importlib.util.spec_from_file_location(
    "rust_style_score", REPO_ROOT / "scripts" / "rust_style_score.py"
)
assert _SPEC is not None and _SPEC.loader is not None
style = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(style)

LIFETIMES: Final[str] = """
struct Session<'a> { user: &'a str }
impl<'a> Session<'a> { fn open<'b: 'a, T: Into<&'b str>>(value: T) -> Self { todo!() } }
fn apply<F: for<'c> Fn(&'c str)>(call: F, fixed: &'static str, any: Session<'_>) {}
trait Lend { type Item<'d>; }
"""
NOT_CODE: Final[str] = """
// struct Comment<'a>; Rc<RefCell<u8>>
/* outer /* impl<'a> */ impl From<io::Error> for AError {} */
const TEXT: &str = "fn f<'a>() Rc<RefCell<u8>>";
const RAW: &str = r#"a "quoted" fn f<'a>()"#;
fn chars() { 'outer: loop { let _ = ('a', '\\'', b'<', '\\u{41}'); break 'outer; } }
"""
SHARED: Final[str] = """
type One = Rc<RefCell<u8>>;
type Two = std::rc::Rc<std::cell::RefCell<u8>>;
type Three = Rc<Vec<u8>>;
"""
ERRORS: Final[str] = """
#[derive(Debug, thiserror::Error)]
enum Derived {}
struct Refusal;
struct Stamp;
fn run() -> Result<Vec<(u8, u8)>, Refusal> { todo!() }
impl From<io::Error> for StoreError {}
impl From<io::Error> for Derived {}
impl<T> From<T> for Refusal {}
impl std::convert::From<Fault<u8>> for std::io::Error {}
impl From<Stat> for Stamp {}
impl From<Config> for String {}
"""
HOT: Final[str] = """
// hot-path: parser benchmark, owned slices were 2x slower
#[derive(Clone)]
struct Fast<'a> { text: &'a str }

// hot-path:
struct Unnamed<'a> { text: &'a str }

// hot-path: parser benchmark

struct Apart<'a> { text: &'a str }
"""


def tree(root: Path, files: dict[str, str]) -> Path:
    """Write a small checkout with one crate, `one`, holding `files`."""
    manifest = '[package]\nname = "one"\n[dependencies]\nanyhow = "1"\nserde = "1"\n'
    manifest += '[dev-dependencies]\nthiserror = "2"\n'
    for path, text in {"one/Cargo.toml": manifest, **files}.items():
        (root / path).parent.mkdir(parents=True, exist_ok=True)
        (root / path).write_text(text, encoding="utf-8")
    return root


def counts_of(root: Path, source: str) -> dict[str, int]:
    """Return the counts of one file holding `source`."""
    report = style.score(tree(root, {"one/src/lib.rs": source}))
    return {key: report["totals"][key] for key in (*style.MEASURES, "hot_path")}


def test_lifetime_parameters_are_counted_where_they_are_declared(tmp_path):
    assert counts_of(tmp_path, LIFETIMES)["lifetime_params"] == 5


def test_comments_strings_and_characters_are_not_code(tmp_path):
    assert counts_of(tmp_path, NOT_CODE) == dict.fromkeys((*style.MEASURES, "hot_path"), 0)


def test_rc_refcell_is_counted_with_and_without_the_paths(tmp_path):
    assert counts_of(tmp_path, SHARED)["rc_refcell"] == 2


def test_hand_written_from_impls_count_for_error_types_only(tmp_path):
    assert counts_of(tmp_path, ERRORS)["error_from_impls"] == 4


def test_only_a_hot_path_comment_that_names_something_is_an_exception(tmp_path):
    counts = counts_of(tmp_path, HOT)
    assert (counts["lifetime_params"], counts["hot_path"]) == (2, 1)


def test_the_report_names_our_crates_and_their_error_crates(tmp_path):
    skipped = "struct A<'a>(&'a u8);"
    root = tree(
        tmp_path,
        {
            "one/src/lib.rs": "",
            "one/target/debug/build.rs": skipped,
            "codex/codex-rs/Cargo.toml": '[package]\nname = "codex"\n',
            "codex/codex-rs/lib.rs": skipped,
            "runs/1/Cargo.toml": '[package]\nname = "run"\n',
            "loose.rs": skipped,
        },
    )
    report = style.score(root)
    assert list(report["crates"]) == ["one"]
    assert report["crates"]["one"]["error_crates"] == ["anyhow"]
    assert report["totals"]["lifetime_params"] == 0


def test_the_same_tree_gives_the_same_bytes(tmp_path, capsys):
    root = tree(tmp_path, {"one/src/b.rs": SHARED, "one/src/a.rs": LIFETIMES})
    written = root / "baseline.json"
    outputs = []
    for _ in range(2):
        assert style.main(["--root", str(root), "--write-baseline", str(written)]) == 0
        outputs.append((capsys.readouterr(), written.read_bytes()))
    assert outputs[0] == outputs[1]
    assert outputs[0][0].err.startswith("Rust style: 5 explicit lifetime parameters, 2 Rc<RefCell")
    assert json.loads(written.read_text()) == {
        "one/src/a.rs": {"lifetime_params": 5},
        "one/src/b.rs": {"rc_refcell": 2},
    }


def test_no_rust_style_count_rises_above_the_baseline():
    recorded = json.loads(BASELINE_PATH.read_text(encoding="utf-8"))
    risen = [
        f"{path}: {measure} {recorded.get(path, {}).get(measure, 0)} -> {count}"
        for path, counts in style.baseline(style.score(REPO_ROOT)).items()
        for measure, count in counts.items()
        if count > recorded.get(path, {}).get(measure, 0)
    ]
    assert not risen, (
        "Rust style counts rose (docs/dev/rust-style.md; a new file starts at zero):\n"
        + "\n".join(risen)
    )
