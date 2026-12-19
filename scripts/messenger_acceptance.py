#!/usr/bin/env python3
"""The live acceptance of one messenger adapter (spec DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT §11.2).

    scripts/messenger_acceptance.py --kakao|--wechat|--wecom [--out DIR] [--ragon PATH]
    scripts/messenger_acceptance.py --kakao|--wechat --stand-in

A tester runs it on a node with the phone in hand. It prints each step before it runs, so a run
needs no one else: send "ping" and read "pong"; make the agent ask for one approval and approve it;
make it ask for another and decline it. It records the transcript and the bridge's status (the
output of `ragon chat status`, before and after) in two files under --out and exits 0 only when
every step passed.

`--stand-in` runs the same sequence against the adapter's stand-in server instead of a phone: the
adapter's Rust conformance test `the_acceptance_sequence_ping_pong_approve_then_decline` (no
network, no account). It is the check that the script's sequence and the adapter agree; the live run
(the owner's, with the test accounts) is the acceptance itself.

Nothing is sent anywhere by this script. It reads what the tester types and what `ragon chat
status` prints, and masks anything that looks like a token before writing it down.
"""

from __future__ import annotations

import argparse
import datetime
import json
import re
import subprocess
import sys
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

ROOT = Path(__file__).resolve().parent.parent
# The cargo workspace is the prepared launcher export's codex-rs directory; neither the repository
# root nor ragon-rs/ defines a [workspace] (ragon-rs/Cargo.toml only inherits workspace fields).
DEFAULT_WORKSPACE = Path("~/.cache/dreamference/ragon-codex/test-src/codex-rs").expanduser()

# What each adapter's phone shows for an approval, and what the tester does to answer it.
ADAPTERS: dict[str, dict[str, str]] = {
    "kakao": {
        "name": "KakaoTalk",
        "approve": 'tap "Approve" under the message (or send "/approve" with the code shown)',
        "decline": 'tap "Decline" under the message (or send "/decline" with the code shown)',
        "test": "kakao",
    },
    "wechat": {
        "name": "WeChat",
        "approve": 'reply "YES" (or the code shown)',
        "decline": 'reply "NO" (or "NO" and the code shown)',
        "test": "wechat_ilink",
    },
    "wecom": {
        "name": "WeCom",
        "approve": 'reply "YES" (or the code shown)',
        "decline": 'reply "NO" (or "NO" and the code shown)',
        "test": "",
    },
}

APPROVAL_TASK = "Run the command `ls` in your working folder and show me what it prints."

# Long runs of token-like characters are masked before anything is written down.
_SECRET = re.compile(r"[A-Za-z0-9_\-+/=]{32,}")


def mask(text: str) -> str:
    return _SECRET.sub("[masked]", text)


@dataclass
class Step:
    title: str
    do: str
    expect: str
    # What the tester types back is checked by this (None: a yes/no answer is all that is asked).
    check: Callable[[str], bool] | None = None


_APPROVED = re.compile(r"approved\.?")


def approved_outcome(seen: str) -> bool:
    """True only for the bot's terminal confirmation ("Approved."); "Disapproved." and "Approved?" are not."""
    return bool(_APPROVED.fullmatch(" ".join(seen.lower().split())))


def workspace_problem(workspace: Path) -> str | None:
    """None when `workspace` is a cargo workspace root that includes ragon-chat; else why not."""
    workspace = workspace.absolute()
    manifest = workspace / "Cargo.toml"
    try:
        with manifest.open("rb") as source:
            table = tomllib.load(source).get("workspace")
        if not isinstance(table, dict):
            return f"{manifest} defines no [workspace]"
        # Cargo can include an explicitly listed member even when it also matches exclude.
        # The acceptance script requires an unambiguously included package.
        exclusions = table.get("exclude", [])
        if not isinstance(exclusions, list) or not all(isinstance(p, str) for p in exclusions):
            return f"{manifest} has invalid workspace exclusions"
        excluded = {path.resolve() for pattern in exclusions for path in workspace.glob(pattern)}

        # The launcher export brings in chat through a path dependency. Ask Cargo to resolve
        # implicit members and member globs, without fetching or building any dependencies.
        result = subprocess.run(
            [
                "cargo",
                "metadata",
                "--offline",
                "--no-deps",
                "--format-version",
                "1",
                "--manifest-path",
                str(manifest),
            ],
            cwd=workspace,
            capture_output=True,
            text=True,
            check=False,
        )
        if result.returncode:
            return f"Cargo could not resolve the workspace at {manifest}"
        metadata = json.loads(result.stdout)
        if Path(metadata["workspace_root"]).resolve() == workspace.resolve():
            for package in metadata["packages"]:
                if (
                    package["name"] == "ragon-chat"
                    and package["id"] in metadata["workspace_members"]
                ):
                    member = Path(package["manifest_path"])
                    if member.is_file() and excluded.isdisjoint(member.resolve().parents):
                        return None
    except (OSError, ValueError, KeyError, TypeError, RuntimeError):
        return f"Cannot verify the workspace at {manifest}"
    return f"{manifest} does not include ragon-chat as a workspace member"


def steps_for(adapter: str) -> list[Step]:
    facts = ADAPTERS[adapter]
    name = facts["name"]
    return [
        Step(
            "ping",
            f'On your phone, open the chat with the Ragon bot in {name} and send: ping',
            'The bot answers within a minute; type the answer you read (it should say "pong")',
            lambda seen: seen.strip().lower() in {"pong", "pong."},
        ),
        Step(
            "approve",
            f'Send: {APPROVAL_TASK} Then, when the bot asks for approval: {facts["approve"]}',
            'Type what the bot said after you approved (it should say "Approved")',
            approved_outcome,
        ),
        Step(
            "decline",
            f'Send the same request again. When the bot asks for approval: {facts["decline"]}',
            "Type what the bot said after you declined (it should say it was declined)",
            lambda seen: seen.strip().lower() in {"declined", "declined."},
        ),
    ]


class Console:
    """The tester's side: lines out, lines in. Replaced by a script in the tests."""

    def say(self, text: str) -> None:
        print(text, flush=True)

    def ask(self, prompt: str) -> str:
        try:
            return input(prompt)
        except EOFError:
            return ""


def bridge_status(ragon: str) -> str:
    try:
        done = subprocess.run([ragon, "chat", "status"], capture_output=True, text=True, timeout=60, check=False)
    except (OSError, subprocess.TimeoutExpired) as err:
        return f"(`{ragon} chat status` did not run: {type(err).__name__})"
    return (done.stdout + done.stderr).strip() or "(empty)"


@dataclass
class Run:
    adapter: str
    started: str
    status_before: str = ""
    status_after: str = ""
    results: list[dict[str, object]] = field(default_factory=list)

    @property
    def passed(self) -> bool:
        return bool(self.results) and all(r["passed"] for r in self.results)

    def as_json(self) -> dict[str, object]:
        return {
            "adapter": self.adapter,
            "started": self.started,
            "passed": self.passed,
            "status_before": mask(self.status_before),
            "status_after": mask(self.status_after),
            "steps": self.results,
        }


def run(adapter: str, console: Console, status: Callable[[], str], now: Callable[[], str] | None = None) -> Run:
    stamp = now or (lambda: datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"))
    result = Run(adapter, stamp())
    steps = steps_for(adapter)
    console.say(f"Acceptance of {ADAPTERS[adapter]['name']}: {len(steps)} steps. Each step is printed before it runs.")
    result.status_before = status()
    console.say("Bridge status before:\n" + mask(result.status_before))
    for number, step in enumerate(steps, 1):
        console.say(f"\nStep {number} of {len(steps)}: {step.title}\n  Do: {step.do}\n  Then: {step.expect}")
        seen = console.ask("> ").strip()
        ok = bool(step.check(seen)) if step.check else True
        result.results.append({"step": step.title, "seen": mask(seen), "passed": ok, "at": stamp()})
        console.say("  " + ("ok" if ok else "FAILED: that is not what was expected"))
    result.status_after = status()
    console.say("\nBridge status after:\n" + mask(result.status_after))
    console.say("\n" + ("Every step passed." if result.passed else "Some step failed; see the transcript."))
    return result


def write(result: Run, out: Path) -> tuple[Path, Path]:
    out.mkdir(parents=True, exist_ok=True)
    stem = f"acceptance-{result.adapter}-{result.started.replace(':', '')}"
    json_path, md_path = out / f"{stem}.json", out / f"{stem}.md"
    json_path.write_text(json.dumps(result.as_json(), indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    lines = [f"# {ADAPTERS[result.adapter]['name']} acceptance, {result.started}", "", f"Verdict: {'passed' if result.passed else 'FAILED'}", ""]
    for item in result.results:
        lines.append(f"- {item['step']}: {'ok' if item['passed'] else 'FAILED'}; the tester saw: {item['seen']!r}")
    lines += ["", "## Bridge status before", "", "```", mask(result.status_before), "```", "", "## Bridge status after", "", "```", mask(result.status_after), "```", ""]
    md_path.write_text("\n".join(lines), encoding="utf-8")
    return json_path, md_path


SEQUENCE = "the_acceptance_sequence_ping_pong_approve_then_decline"


def stand_in_command(adapter: str) -> list[str] | None:
    test = ADAPTERS[adapter]["test"]
    if not test:
        return None
    return [
        "cargo",
        "test",
        "--release",
        "--offline",
        "-p",
        "ragon-chat",
        "--test",
        test,
        "--",
        SEQUENCE,
        "--exact",
        "--format",
        "pretty",
    ]


def main(argv: list[str] | None = None, console: Console | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    which = parser.add_mutually_exclusive_group(required=True)
    for key in ADAPTERS:
        which.add_argument(f"--{key}", dest="adapter", action="store_const", const=key)
    parser.add_argument("--out", type=Path, default=Path("messenger-acceptance"), help="where the transcript goes")
    parser.add_argument("--ragon", default="ragon", help="the ragon command")
    parser.add_argument("--workspace", type=Path, default=DEFAULT_WORKSPACE, help="the prepared launcher export's codex-rs directory (stand-in mode)")
    parser.add_argument("--stand-in", action="store_true", help="run the adapter's stand-in sequence instead of a phone")
    args = parser.parse_args(argv)
    console = console or Console()
    if args.stand_in:
        command = stand_in_command(args.adapter)
        if command is None:
            console.say(f"{ADAPTERS[args.adapter]['name']} has no stand-in sequence yet; run it live.")
            return 2
        problem = workspace_problem(args.workspace)
        if problem:
            console.say(f"Cannot run the stand-in: {problem}. Prepare the launcher export or pass --workspace.")
            return 2
        console.say("Step 1 of 1: the stand-in sequence (ping, pong, approve, decline): " + " ".join(command))
        try:
            completed = subprocess.run(command, check=False, cwd=args.workspace, stdout=subprocess.PIPE, text=True)
        except OSError as error:
            console.say(f"Cannot run the stand-in: {error}")
            return 2
        console.say(completed.stdout)
        if completed.returncode:
            return completed.returncode
        # libtest exits zero if the filter matched zero tests or the test was ignored.
        if f"test {SEQUENCE} ... ok" not in completed.stdout.splitlines():
            console.say("Cargo did not report a passing stand-in sequence.")
            return 1
        return 0
    result = run(args.adapter, console, lambda: bridge_status(args.ragon))
    json_path, md_path = write(result, args.out)
    console.say(f"Transcript: {json_path}\n            {md_path}")
    return 0 if result.passed else 1


if __name__ == "__main__":
    sys.exit(main())
