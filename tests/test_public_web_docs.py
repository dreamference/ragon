"""PW14: the docs carry the risk text word for word and name only real commands, in a working order."""

import re
import shlex
from pathlib import Path

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.remote.remote_public_web_first_notice import (
    CERTIFICATE_RISK,
    RISK_PARAGRAPH,
    PublicWebFirstNotice,
)

ROOT = Path(__file__).resolve().parent.parent
PAGE = ROOT / "docs" / "nodes" / "public-page.md"
DEV = ROOT / "docs" / "dev" / "public-web.md"
FAQ = ROOT / "docs" / "community" / "faq.md"
SPEC = ROOT / "specs" / "DREAMFERENCE_RAGON_PUBLIC_WEB.md"


def _flat(path: Path) -> str:
    return " ".join(path.read_text(encoding="utf-8").split())


def _bash_blocks() -> list[list[str]]:
    """The lines of each of the page's bash blocks."""
    raw = PAGE.read_text(encoding="utf-8")
    blocks = re.findall(r"^( *)```bash\n(.*?)^\1```", raw, re.MULTILINE | re.DOTALL)
    assert len(blocks) == raw.count("```bash")
    return [[line.strip() for line in body.splitlines() if line.strip()] for _, body in blocks]


def _bash_lines() -> list[str]:
    """The lines of the page's first bash block, the recipe."""
    return _bash_blocks()[0]


def _public_commands() -> dict:
    """The subcommands of `ragon-admin web public`."""
    node = DreamferenceCLIController.build_parser()
    for word in ("web", "public"):
        node = next(
            a for a in node._actions if isinstance(a.choices, dict) and word in a.choices
        ).choices[word]
    return next(a for a in node._actions if isinstance(a.choices, dict)).choices


def test_the_user_page_carries_both_risk_texts_word_for_word() -> None:
    notice = PublicWebFirstNotice.text("n", staging=False)
    assert RISK_PARAGRAPH in SPEC.read_text(encoding="utf-8")
    for risk in (RISK_PARAGRAPH, CERTIFICATE_RISK):
        assert risk in _flat(PAGE)
        assert risk in notice


def test_the_user_page_lists_what_is_exposed() -> None:
    text = _flat(PAGE)
    for part in (
        "the sign-in page",
        "the node's chat and work threads",
        "the admin pages and Full Access",
    ):
        assert part in text
        assert part in PublicWebFirstNotice.text("n", staging=False)


def test_every_public_command_in_the_docs_is_real() -> None:
    commands = _public_commands()
    named = set()
    for path in (PAGE, FAQ):
        named |= set(re.findall(r"ragon-admin web public ([a-z-]+)", path.read_text("utf-8")))
    assert {"setup", "enable", "status", "renew", "disable"} <= named
    assert named <= set(commands)


def test_the_command_lines_of_the_page_parse() -> None:
    lines = _bash_lines()
    name = re.fullmatch(r'name="([^"]+)"', lines[0])
    assert name is not None
    parser = DreamferenceCLIController.build_parser()
    for line in lines[1:] + [line for block in _bash_blocks()[1:] for line in block]:
        words = shlex.split(line.replace("$name", name.group(1)), comments=True)
        if words:
            assert words[0] == "ragon-admin", line
            parser.parse_args(words[1:])


def test_the_recipe_is_in_a_working_order() -> None:
    lines = _bash_lines()
    name = re.fullmatch(r'name="([^"]+)"', lines[0])
    assert name is not None and "." in name.group(1) and name.group(1) == name.group(1).lower()
    at = {
        verb: next(i for i, line in enumerate(lines) if f"web public {verb} " in f"{line} ")
        for verb in ("setup", "enable")
    }
    assert at["setup"] < at["enable"]
    assert not [line for line in lines[at["enable"] :] if line.startswith("ragon web")]


def test_the_page_names_the_prerequisites_and_the_acceptance() -> None:
    text = _flat(PAGE)
    for part in (
        "`public_web = true`",
        "differ from the relay box's own name",
        "12 characters",
        "~/.config/dreamference/web-public-accepted",
    ):
        assert part in text


def test_the_dev_note_states_the_acceptance_rule() -> None:
    text = _flat(DEV)
    assert "one hash over both texts" in text
    assert "`disable --forget` keeps it" in text


def test_the_page_is_linked() -> None:
    nav = (ROOT / "mkdocs.yml").read_text(encoding="utf-8")
    assert "nodes/public-page.md" in nav
    assert "(../nodes/public-page.md)" in FAQ.read_text(encoding="utf-8")


def test_no_address_or_home_path_in_the_docs() -> None:
    for path in (PAGE, DEV):
        text = path.read_text(encoding="utf-8")
        assert not re.search(r"\b\d{1,3}(\.\d{1,3}){3}\b", text)
        assert "/home/" not in text
