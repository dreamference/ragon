"""Generates docs/reference/admin.md, the `ragon-admin` command reference on the product site.

The page is built from the real argparse parser, not typed by hand, so it cannot drift from the
CLI: rerun this after adding or changing a subcommand and commit the result.

    .venv/bin/python scripts/gen_admin_reference.py
"""

import argparse
import pathlib
import sys
from typing import Final

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

OUTPUT: Final[str] = str(
    pathlib.Path(__file__).resolve().parent.parent / "docs" / "reference" / "admin.md"
)

HEADER: Final[str] = (
    "# `ragon-admin` reference\n"
    "\n"
    # l3 is split so the source line stays under 120 chars
    "`ragon-admin` runs everything around the agent: the model server, the sidecars "
    "(search, images, voice, Google), the desktop app,\n"
    "models, and the mail commands the agent calls (`gmail`). The agent itself is "
    "`ragon`, and its web\n"
    "commands are programs of their own, `ragon-search` and `ragon-fetch`; "
    "see [Terminal agent](../terminal/overview.md).\n"
    "\n"
    '!!! note "Generated from the CLI"\n'
    "    This page is generated from `ragon-admin`'s own argument parser by\n"
    "    `scripts/gen_admin_reference.py`. Run `ragon-admin <command> --help` for the same text locally.\n"
    "\n"
)


def subparsers_of(parser: argparse.ArgumentParser) -> list[argparse._SubParsersAction]:
    """Returns the subparsers actions of a parser."""
    return [a for a in parser._actions if isinstance(a, argparse._SubParsersAction)]


def option_rows(parser: argparse.ArgumentParser) -> list[str]:
    """Returns the markdown table rows for a parser's options."""
    rows = []
    for action in parser._actions:
        if isinstance(action, (argparse._HelpAction, argparse._SubParsersAction)):
            continue
        if action.help == argparse.SUPPRESS:  # hidden from --help, so hidden here too
            continue
        name = ", ".join(f"`{s}`" for s in action.option_strings) or f"`{action.dest}`"
        text = (action.help or "").replace("|", "\\|").replace("\n", " ").strip()
        if text and not text.endswith((".", ")")):
            text += "."
        if action.choices and not isinstance(action.choices, dict):
            text += (
                (" " if text else "")
                + "One of: "
                + ", ".join(f"`{c}`" for c in action.choices)
                + "."
            )
        rows.append(f"| {name} | {text} |")
    return rows


def render(parser: argparse.ArgumentParser, path: list[str], depth: int, out: list[str]) -> None:
    """Appends the reference sections of a subcommand tree to out."""
    for group in subparsers_of(parser):
        seen = set()
        helps = {a.dest: a.help for a in group._choices_actions}
        for name, sub in group.choices.items():
            if id(sub) in seen:  # aliases point at the same parser
                continue
            if helps.get(name) == argparse.SUPPRESS:  # a hidden subcommand (`node askpass`)
                continue
            seen.add(id(sub))
            aliases = [n for n, p in group.choices.items() if p is sub and n != name]
            full = [*path, name]
            out.append(f"{'#' * min(depth, 4)} `ragon-admin {' '.join(full)}`\n")
            if helps.get(name):
                out.append(
                    f"{helps[name].strip()}.\n"
                    if not helps[name].strip().endswith(".")
                    else f"{helps[name].strip()}\n"
                )
            if aliases:
                out.append(f"Alias: {', '.join(f'`{a}`' for a in aliases)}.\n")
            rows = option_rows(sub)
            if rows:
                out.append("| Option | Description |\n|---|---|")
                out.extend(rows)
                out.append("")
            render(sub, full, depth + 1, out)


def generate() -> str:
    """Returns the reference page for the CLI as it is now."""
    parser = DreamferenceCLIController.build_parser()
    out: list[str] = [HEADER, "## Global options\n", "| Option | Description |\n|---|---|"]
    out.extend(option_rows(parser))
    out.append("\n## Commands\n")
    render(parser, [], 3, out)
    return "\n".join(out).rstrip() + "\n"


def main() -> None:
    """Writes the reference page and says where."""
    pathlib.Path(OUTPUT).write_text(generate(), encoding="utf-8")
    sys.stdout.write(f"wrote {OUTPUT}\n")


if __name__ == "__main__":
    main()
