"""Bug #4151: a serde Visitor that implements visit_string must also implement visit_str
(clippy::implement_visit_str stops `cargo clippy` for the web crate)."""
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def _visitor_blocks(text):
    parts = re.split(r"(?m)^impl<'de> Visitor<'de> for ", text)
    return parts[1:]


def test_every_visitor_with_visit_string_has_visit_str():
    source = ROOT / "ragon-rs/web/src/admin/wire_json.rs"
    bad = []
    for block in _visitor_blocks(source.read_text()):
        name = block.split(" ", 1)[0]
        body = block.split("\nimpl", 1)[0]
        if "fn visit_string" in body and "fn visit_str<" not in body:
            bad.append(name)
    assert not bad, f"visit_string without visit_str: {bad}"
