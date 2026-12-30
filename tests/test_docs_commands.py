"""Every ``ragon-admin <group> <sub>`` named in the docs exists in the argparse tree."""

import argparse
import os
import re
import sys
from pathlib import Path
from typing import Final

import pytest

from dreamference.accounts.accounts_user_admin import NAMED_PATH
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.node.node_settings import NODE_PAIRING_V2, NodeSettings
from dreamference.vllm_server.model_gate_compat import SANITIZED_PATHS

ROOT: Final[Path] = Path(__file__).resolve().parent.parent
README: Final[Path] = ROOT / "README.md"
COMMAND: Final[re.Pattern[str]] = re.compile(
    r"(?<!unrelated to `)ragon-admin ([a-z][a-z0-9-]*)(?: ([a-z][a-z0-9-]*))?(?![\w./-])"
)


@pytest.fixture(autouse=True)
def _pairing_by_request(monkeypatch: pytest.MonkeyPatch) -> None:
    """The docs also describe the commands that exist only with this switch on."""
    features = {**NodeSettings.features(), NODE_PAIRING_V2: True}
    monkeypatch.setattr(NodeSettings, "features", lambda: features)


def _choices(parser: argparse.ArgumentParser) -> dict[str, argparse.ArgumentParser] | None:
    """Return the subcommand map of a parser, or None when it has no subparsers."""
    for action in parser._actions:
        if isinstance(action, argparse._SubParsersAction):
            return dict(action.choices)
    return None


def _doc_files() -> list[Path]:
    """Return AGENTS.md, README.md and every Markdown file under docs/."""
    return [ROOT / "AGENTS.md", README, *sorted((ROOT / "docs").rglob("*.md"))]


def _mentions() -> list[tuple[str, str, str | None]]:
    """Return (location, group, sub) for every documented command."""
    found = []
    for path in _doc_files():
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            where = f"{os.path.relpath(path, ROOT)}:{number}"
            found.extend((where, *match.groups()) for match in COMMAND.finditer(line))
    return found


def _problems() -> list[str]:
    """Collect documented commands that the parser does not know."""
    # With the switches on: a page may describe a preview, and says that it is off.
    top = _choices(DreamferenceCLIController.build_parser(advisor_chain=True)) or {}
    found: list[str] = []
    for where, group, sub in _mentions():
        subs = _choices(top[group]) if group in top else None
        unknown = group not in top or (sub is not None and subs is not None and sub not in subs)
        if unknown:
            found.append(f"{where}: ragon-admin {group} {sub or ''}".strip())
    return found


FLAG: Final[re.Pattern[str]] = re.compile(r"(?<![\w-])(--[a-z][a-z0-9-]*)")


def _flags(parser: argparse.ArgumentParser) -> set[str]:
    """Return every long option the parser (and its nested subparsers) accepts."""
    found: set[str] = set()
    for action in parser._actions:
        found.update(o for o in action.option_strings if o.startswith("--"))
        if isinstance(action, argparse._SubParsersAction):
            for child in action.choices.values():
                found |= _flags(child)
    return found


def _doc_command_hits():
    """Yield (doc path, line number, COMMAND match) for every ragon-admin command in the docs."""
    for path in _doc_files():
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            yield from ((path, number, m) for m in COMMAND.finditer(line))


def _flag_problems() -> tuple[int, list[str]]:
    """Return (flags checked, documented ``ragon-admin ... --flag`` the parser rejects)."""
    top = _choices(DreamferenceCLIController.build_parser(advisor_chain=True)) or {}
    checked, bad = 0, []
    for path, number, match in _doc_command_hits():
        group, sub = match.groups()
        if group not in top or any(a.nargs == argparse.REMAINDER for a in top[group]._actions):
            continue  # unknown group, or one that forwards unparsed to another binary
        subs = _choices(top[group]) or {}
        known = _flags(subs.get(sub) if sub in subs else top[group]) | {"--help"}
        rest = re.split(r"[`|]|\s&&\s|;", match.string[match.end() :], maxsplit=1)[0]
        flags = FLAG.findall(rest)
        checked += len(flags)
        bad += [
            f"{os.path.relpath(path, ROOT)}:{number}: ragon-admin {group} {sub or ''} {flag}"
            for flag in flags
            if flag not in known
        ]
    return checked, bad


def test_every_flag_documented_on_a_ragon_admin_command_exists() -> None:
    """A flag renamed in the parser must also change in the docs (the check is not vacuous)."""
    checked, bad = _flag_problems()
    assert checked > 20
    assert bad == []


def test_the_parser_has_commands_to_check() -> None:
    """The guard is not vacuous: the parser has groups and the docs name commands."""
    assert _choices(DreamferenceCLIController.build_parser())
    assert any(COMMAND.search(p.read_text(encoding="utf-8")) for p in _doc_files())


def test_every_documented_ragon_admin_command_exists() -> None:
    """A command removed from the parser must also leave the docs."""
    assert _problems() == []


def test_a_wrong_command_or_flag_in_the_readme_is_caught(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    copy = tmp_path / "README.md"
    copy.write_text(
        README.read_text(encoding="utf-8")
        + "\n```bash\nragon-admin server frobnicate\nragon-admin server start --no-such-flag\n```\n",
        encoding="utf-8",
    )
    monkeypatch.setattr(sys.modules[__name__], "README", copy)
    (command,) = _problems()
    assert command.endswith("ragon-admin server frobnicate")
    (flag,) = _flag_problems()[1]
    assert flag.endswith("ragon-admin server start --no-such-flag")


def test_the_wechat_addon_page_opens_with_the_warning_and_is_linked_after_the_official_routes():
    """KW3: the warning is the first paragraph; the overview links the page after its own table."""
    page = (ROOT / "docs" / "messengers-wechat-addon.md").read_text(encoding="utf-8")
    paragraphs = [p for p in page.split("\n\n") if not p.startswith("#")]
    assert paragraphs[0] == (
        "**This uses an unofficial client. It is against WeChat's terms. "
        "Your WeChat account can be restricted or banned.**"
    )
    assert "wechaty" in page and "wxauto" in page and "/v1/chat/completions" in page
    overview = (ROOT / "docs" / "apps" / "messengers" / "overview.md").read_text(encoding="utf-8")
    assert overview.index("| **Discord** |") < overview.index("messengers-wechat-addon.md")
    assert "messengers-wechat-addon.md" in (ROOT / "mkdocs.yml").read_text(encoding="utf-8")


def test_wechat_addon_posts_to_the_authenticated_model_gate() -> None:
    """The documented URL must use the account API base and a model-gate route."""
    page = (ROOT / "docs" / "messengers-wechat-addon.md").read_text(encoding="utf-8")
    accounts = (ROOT / "docs" / "nodes" / "accounts.md").read_text(encoding="utf-8")
    base = re.search(r"^export OPENAI_BASE_URL=(.+)$", accounts, re.MULTILINE)
    assert base
    url = re.search(r"`POST (https://[^`]+)`", page)
    assert url and url[1] == base[1] + "/chat/completions"
    assert "/" + url[1].split("/", 3)[-1] in SANITIZED_PATHS
    assert "model gate" in page and "Authorization: Bearer" in page
    assert "ragon web" not in page


def test_accounts_guide_distinguishes_first_sign_in_paths() -> None:
    """The first sign-in section covers local setup, remote setup, and ordinary sign-in."""
    page = (ROOT / "docs" / "nodes" / "accounts.md").read_text(encoding="utf-8")
    _, _, section = page.partition("## First sign-in\n")
    first_sign_in = " ".join(section.partition("\n### ")[0].split())
    assert (
        'Run `ragon` in a terminal on that node. It opens the "Create an account" form'
        in first_sign_in
    )
    assert "connect from another computer before the first account exists" in first_sign_in
    assert "On a fresh installation, Ragon opens the sign-in screen directly" in first_sign_in
    assert "before accounts were added, you may first see an upgrade note" in first_sign_in
    assert "Press Enter to open the sign-in screen" in first_sign_in


def _accounts_section(heading: str) -> str:
    """The text of one second-level section of the accounts page, on one line."""
    page = (ROOT / "docs" / "nodes" / "accounts.md").read_text(encoding="utf-8")
    _, found, rest = page.partition(f"\n## {heading}\n")
    assert found, f"the accounts page has no section {heading!r}"
    return " ".join(rest.partition("\n## ")[0].split())


# The `/users` row's actions, as Markdown writes the pipes in a table.
_USERS_ACTIONS_ROW: Final[str] = r"/users reset\|promote\|demote\|remove <name> <your password>"


def test_accounts_guide_says_who_resets_a_forgotten_password() -> None:
    """A person who forgot the password learns who resets it, how, and who cannot (tracker #3018)."""
    section = _accounts_section("A forgotten password")
    assert "admin of your node" in section
    assert "`ragon-admin node user reset <name>`" in section
    assert "Dreamference and its support cannot reset it" in section
    assert "accounts exist only on your node" in section
    # `/users reset` once answered 404 (tracker #3634): the page names it only in the form the client
    # takes, with the admin's password, and the client posts it to the service's route.
    page = (ROOT / "docs" / "nodes" / "accounts.md").read_text(encoding="utf-8")
    assert page.count("/users reset") == page.count(_USERS_ACTIONS_ROW) == 1
    client = (ROOT / "ragon-rs" / "src" / "auth" / "slash.rs").read_text(encoding="utf-8")
    assert 'usage("/users [reset|promote|demote|remove <name> <your password>]")' in client
    assert 'format!("/ragon/v1/users/named/{action}")' in client
    assert NAMED_PATH == "/ragon/v1/users/named/"
    assert "ends every sign-in" in section
    assert "API keys and chat pairings stay" in section
    assert "shell access on the primary" in section
    assert "**Required**" in section


def test_accounts_guide_says_how_to_cut_off_a_lost_phone() -> None:
    """Each way a phone can reach a node is named with what ends it (tracker #3019)."""
    section = _accounts_section("A lost or stolen phone")
    commands = re.findall(r"`((?:ragon|ragon-admin|/)[^`]*)`", section)
    assert commands[0] == "ragon logout --all", "the one thing to do comes first"
    for way, command in (
        ("web sign-in", "ragon-admin node user reset <name>"),
        ("saved password", "/password <current> <new>"),
        ("chat pairing", "ragon-admin node user unbind <name> <kind> <identity>"),
        ("Signal", "ragon signal remove"),
        ("API key", "/apikey revoke <name>"),
        ("sync", "ragon web revoke <device id or name>"),
        ("remote access", "ragon-admin remote revoke <peer>"),
    ):
        assert f"`{command}`" in section, f"{way}: {command} is missing"
    for words in ("Revoke all sessions", "Phones and chats", "Tailscale", "already on the phone"):
        assert words in section
    # Bare `/password` only prints its usage.
    assert "`/password`" not in section
    assert "`/password <current> <new>`" in section

    # Who can do what: a person's own steps come before the ones that need the node's admin.
    start, own, rest = section.partition("### What you can do yourself")
    own_steps, admins, rest = rest.partition("### What needs your node's admin")
    admin_steps, open_and_fast, timing = rest.partition("### What stays open, and how fast")
    assert own and admins and open_and_fast, "the three subsections, in this order"
    assert "`ragon logout --all`" in start
    for command in ("/apikey revoke <name>", "/sessions revoke <n>"):
        assert f"`{command}`" in own_steps and f"`{command}`" not in admin_steps
    for command in (
        "ragon-admin node user unbind <name> <kind> <identity>",
        "ragon chat <messenger> group disallow <group>",
        "ragon chat <messenger> group members remove <group> <user id>",
        "ragon signal remove --name <name>",
        "ragon web revoke <device id or name>",
        "ragon-admin remote revoke <peer>",
    ):
        assert f"`{command}`" in admin_steps and f"`{command}`" not in own_steps

    # What stays open, and what ends it (tracker #3635 and the group allow-list).
    assert "`ragon chat stop`" in section and "`ragon chat start`" in section
    assert "`telegram-app`" in section and "its own number" in section
    for bound in ("5 seconds", "30 seconds", "60 seconds"):
        assert bound in timing


def test_accounts_guide_does_not_say_the_terminal_lists_chat_pairings() -> None:
    """The terminal's `/sessions` lists sign-ins only; pairings are on the Account page."""
    page = (ROOT / "docs" / "nodes" / "accounts.md").read_text(encoding="utf-8")
    row = next(line for line in page.splitlines() if line.startswith("| `/sessions`"))
    assert "lists and revokes your sessions and your phone or chat pairings" not in row
    assert "Account page" in row


def test_accounts_guide_states_what_the_account_commands_do() -> None:
    """`/apikey` lists and `/apikey new` mints; a chat's `/sessions` can unpair (tracker #3306)."""
    page = (ROOT / "docs" / "nodes" / "accounts.md").read_text(encoding="utf-8")
    assert "`/apikey new [name]`" in page
    assert "`/apikey list`" not in page
    assert "mint it with `/apikey`" not in page and "mint it with `/apikey new`" in " ".join(
        page.split()
    )
    assert "and read only" not in page


def test_accounts_guide_gives_each_account_command_its_real_form() -> None:
    """The rows and the chat note match `plan` in slash.rs and the bridges' commands (#3306)."""
    page = (ROOT / "docs" / "nodes" / "accounts.md").read_text(encoding="utf-8")
    section = _accounts_section("Slash commands")
    rows = {line.split("`")[1]: line for line in page.splitlines() if line.startswith("| `/")}
    assert "usage" not in rows["/whoami"]
    assert "/password <current> <new>" in rows and "twice" not in rows["/password <current> <new>"]
    assert "`/sessions revoke <id>`" in rows["/sessions"]
    assert "`/sessions revoke --all`" in rows["/sessions"]
    assert "everyone's sessions" not in rows["/users"] and _USERS_ACTIONS_ROW in rows["/users"]
    assert "/delete-account <your username>" in rows
    # Signal reads neither command: it sends them to the model as a question.
    assert "In a chat (Signal" not in section
    assert "Signal has neither" in section


@pytest.mark.xfail(strict=True, reason="bug #5705: scope the local document index example to Linux")
def test_extensions_index_example_is_linux_only() -> None:
    page = (ROOT / "docs" / "extend" / "overview.md").read_text(encoding="utf-8")
    recommendation = page.split("## Which one to start with", 1)[1].split("Connect an MCP server", 1)[0]
    example = next(line for line in page.splitlines() if line.startswith("ragon docs list"))
    assert "On Linux" in recommendation.split("add a folder of documents", 1)[0]
    assert "Linux only" in example
