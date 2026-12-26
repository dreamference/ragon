"""A serde Visitor with visit_string must also have visit_str (bug #4151).

clippy::implement_visit_str stops `cargo clippy` for the web crate otherwise.
"""

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def _strip_comments(text):
    text = re.sub(r"(?s)/\*.*?\*/", "", text)
    return re.sub(r"//[^\n]*", "", text)


def _visitor_blocks(text):
    parts = re.split(r"(?m)^impl<'de> Visitor<'de> for ", text)
    return parts[1:]


def _bad_visitors(text):
    bad = []
    for block in _visitor_blocks(_strip_comments(text)):
        name = block.split(" ", 1)[0]
        body = block.split("\nimpl", 1)[0]
        if "fn visit_string" in body and "fn visit_str<" not in body:
            bad.append(name)
    return bad


def test_every_visitor_with_visit_string_has_visit_str():
    source = ROOT / "ragon-rs/web/src/admin/wire_json.rs"
    bad = _bad_visitors(source.read_text())
    assert not bad, f"visit_string without visit_str: {bad}"


def test_a_commented_out_visit_str_does_not_count():
    text = (
        "impl<'de> Visitor<'de> for V {\n"
        "    // fn visit_str<E: Error>(self) {}\n"
        "    fn visit_string<E: Error>(self) {}\n"
        "}\n"
    )
    assert _bad_visitors(text) == ["V"]
