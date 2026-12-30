"""Check the documented ragon-admin command groups and usage."""

import argparse
import re
from pathlib import Path

from dreamference.cli import DreamferenceCLIController

CLI_DOC = Path(__file__).resolve().parent.parent / "docs" / "dev" / "cli.md"


def _top_level_commands() -> list[str]:
    parser = DreamferenceCLIController.build_parser()
    for action in parser._actions:
        if isinstance(action, argparse._SubParsersAction):
            return list(action.choices)
    return []


def test_every_parser_group_is_listed_in_the_cli_notes() -> None:
    text = CLI_DOC.read_text(encoding="utf-8")
    missing = [
        name
        for name in _top_level_commands()
        if not re.search(r"`" + re.escape(name) + r"[`\s{]", text)
    ]
    assert not missing, f"docs/dev/cli.md does not list: {missing}"


@pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #4532: the synopsis permits NAME with --repo"
)
def test_adapter_install_synopsis_presents_name_and_repo_as_alternatives(capsys) -> None:
    """The CLI accepts exactly one adapter source selector."""
    spec = CLI_DOC.parents[2] / "specs" / "DREAMFERENCE_CLI.md"
    synopses = re.findall(
        r"^ragon-admin adapter install (.+)$", spec.read_text(encoding="utf-8"), re.MULTILINE
    )
    selectors = set()
    for synopsis in synopses:
        for alternative in synopsis.split("|"):
            options = set(re.findall(r"\bNAME\b|--repo\b", alternative))
            assert len(options) <= 1, f"Adapter install synopsis permits both selectors: {synopsis}"
            selectors.update(options)
    assert selectors == {"NAME", "--repo"}

    with pytest.raises(SystemExit) as stopped:
        DreamferenceCLIController.run_cli(["adapter", "install", "--help"])
    assert stopped.value.code == 0
    help_text = capsys.readouterr().out
    reference = (CLI_DOC.parents[1] / "reference" / "admin.md").read_text(encoding="utf-8")
    for synopsis in synopses:
        line = f"ragon-admin adapter install {synopsis}"
        assert line in help_text
        assert line in reference
