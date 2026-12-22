"""The desktop app's parity with the Codex app (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §5).

Two of §5's checks, read from files only: the protocol inventory (the committed generated types,
the grouped list beside them and, in a checkout with the submodule, the pinned Codex's own schema
agree, so a Codex bump that moves a method fails here until the spec and the policy are reviewed),
and the policy coverage (every method a §2 row ships through is in ragon-rs/web/policy.json or on
the list of methods Phase 2 still has to add, with the item that adds it).

And three of the spec's own statements, held against the files they describe: §2.19's shortcut
table against keymap.json, §2.3's slash commands against composer.ts, and the policy's sizes.
"""

import json
import os
import re
import subprocess
from pathlib import Path

import pytest

from dreamference.chat.desktop_protocol_types import PROTOCOL_DIR, DesktopProtocolTypes
from dreamference.chat.desktop_runner import UI_DIR

REPO = Path(UI_DIR).parent.parent
SPEC = REPO / "specs" / "DREAMFERENCE_RAGON_DESKTOP_PARITY.md"
POLICY = REPO / "ragon-rs" / "web" / "policy.json"
INVENTORY = Path(UI_DIR) / "src" / "protocol-inventory.json"
KINDS = ("ClientRequest", "ServerRequest", "ServerNotification", "ClientNotification")

# How many methods of each kind the pinned Codex (rust-v0.158.0) has: §1.4 states these numbers.
UPSTREAM_COUNTS = {
    "ClientRequest": 170,
    "ServerRequest": 11,
    "ServerNotification": 85,
    "ClientNotification": 1,
}

PATCHED_METHODS = {"ClientRequest": {"account/ragon/signIn"}}

# Methods §2's Phase 2 rows ship through that ragon-rs/web/policy.json does not allow yet, with the
# §4.2 item that adds them. Adding one to the policy needs its Rust conformance run (cargo), so it
# lands with its item when that can run; this list shrinks as they do.
POLICY_TO_ADD = {
    "project/delete": 3,
    "project/import": 3,
    "project/move": 3,
    "threadSection/create": 3,
    "threadSection/list": 3,
    "threadSection/update": 3,
    "threadSection/delete": 3,
    "thread/section/move": 3,
    "thread/searchOccurrences": 3,
    "skills/extraRoots/set": 11,
    "plugin/skill/read": 11,
    "plugin/search": 11,
    "app/read": 11,
    "app/installed": 11,
}


# Methods a §2 row names that Ragon deliberately does not allow, with the reason. Empty since
# `thread/shellCommand` (the composer's `!` command) is allowed at `/airgapped off` and
# refused at `on` (policy.json's `airgappedRefusedRequests`), as the owner decided.
NOT_ADDED: dict[str, str] = {}

# Methods the policy allows only while `/airgapped` is off (among others it may list).
OFF_ONLY = {"thread/shellCommand"}


def methods_in(path: Path | str) -> set[str]:
    """The method names in a generated file, given as its path or as its text."""
    text = path.read_text(encoding="utf-8") if isinstance(path, Path) else path
    return set(re.findall(r'"method": "([^"]+)"', text))


def test_the_inventory_lists_every_method_of_the_committed_types_once():
    inventory = json.loads(INVENTORY.read_text(encoding="utf-8"))["kinds"]
    for kind in KINDS:
        listed = [name for group in inventory[kind].values() for name in group]
        assert len(listed) == len(set(listed)), kind
        assert set(listed) == methods_in(PROTOCOL_DIR / f"{kind}.ts"), kind
        patched = PATCHED_METHODS.get(kind, set())
        assert patched <= set(listed), kind
        assert len(set(listed) - patched) == UPSTREAM_COUNTS[kind], kind


def test_the_spec_states_the_inventory_counts():
    text = SPEC.read_text(encoding="utf-8")
    assert (
        f"{UPSTREAM_COUNTS['ClientRequest']} client requests, {UPSTREAM_COUNTS['ServerRequest']} server requests, "
        f"{UPSTREAM_COUNTS['ServerNotification']} server notifications, "
        f"{UPSTREAM_COUNTS['ClientNotification']} client notification"
    ) in text


# The experimental snapshot embedded in the branded binary includes the patched methods.
@pytest.mark.skipif(
    not DesktopProtocolTypes.has_source(), reason="needs the protocol snapshot and zstd"
)
def test_the_inventory_matches_the_experimental_snapshot():
    exports = DesktopProtocolTypes.exports()
    for kind in KINDS:
        assert methods_in(exports[f"{kind}.ts"]) == methods_in(PROTOCOL_DIR / f"{kind}.ts"), kind


@pytest.mark.installed_binary
def test_the_inventory_and_protocol_types_match_the_built_ragon(tmp_path: Path) -> None:
    """Compares the committed types and inventory methods against `ragon app-server generate-ts`."""
    binary = (
        os.environ.get("RAGON_BIN")
        or os.environ.get("RAGON_T9_BINARY")
        or os.environ.get("RAGON_E2E_RAGON")
        or ""
    )
    if not binary or not Path(binary).is_file() or not os.access(binary, os.X_OK):
        message = "needs RAGON_BIN (a built ragon binary)"
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(f"RAGON_RELEASE_GATE=1 but {message}")
        pytest.skip(message)

    drift = subprocess.run(
        ["bash", str(REPO / "scripts" / "ci" / "desktop_protocol_drift.sh"), binary],
        capture_output=True,
        text=True,
        check=False,
    )
    assert drift.returncode == 0, f"{drift.stdout}\n{drift.stderr}"

    generated = tmp_path / "generated"
    codex_home = tmp_path / "home" / ".ragon"
    generated.mkdir()
    codex_home.mkdir(parents=True)
    subprocess.run(
        [binary, "app-server", "generate-ts", "--experimental", "--out", str(generated)],
        env={
            **os.environ,
            "HOME": str(codex_home.parent),
            "CODEX_HOME": str(codex_home),
            "DREAMFERENCE_VLLM_HOST": "http://127.0.0.1:9",
            "RAGON_UPSTREAM_TESTS": "1",
        },
        capture_output=True,
        check=True,
    )
    for kind in KINDS:
        assert methods_in(generated / f"{kind}.ts") == methods_in(PROTOCOL_DIR / f"{kind}.ts"), kind


def expand(token: str) -> list[str]:
    """`project/list|read|create` → project/list, project/read, project/create."""
    head, _, last = token.rpartition("/")
    return [f"{head}/{part}" if head else part for part in last.split("|")]


# A row that names a method by its family: the methods that come with it.
IMPLIED = {
    "command/exec": ["command/exec/write", "command/exec/resize", "command/exec/terminate"],
    "threadSection/*": [
        "threadSection/create",
        "threadSection/list",
        "threadSection/update",
        "threadSection/delete",
        "thread/section/move",
    ],
}


def cells_of(line: str) -> list[str]:
    """A Markdown table row's cells; a `|` inside backticks (`project/list|read`) does not split."""
    cells, current, in_code = [], "", False
    # The terminal's shortcut, Ctrl+`, is a lone backtick, not the start of code.
    for char in line.strip().strip("|").replace("+`", "+BACKTICK"):
        if char == "`":
            in_code = not in_code
        if char == "|" and not in_code:
            cells.append(current.strip())
            current = ""
        else:
            current += char
    cells.append(current.strip())
    return cells


def phase_2_methods() -> dict[str, list[str]]:
    """Client requests named in the mechanism column of §2's rows that Phase 2 ships, by row."""
    text = SPEC.read_text(encoding="utf-8")
    section = text[text.index("## 2. Every feature") : text.index("## 3. The look")]
    known = methods_in(PROTOCOL_DIR / "ClientRequest.ts")
    found: dict[str, list[str]] = {}
    for line in section.splitlines():  # noqa: PLR1702
        cells = cells_of(line) if line.startswith("|") else []
        if len(cells) < 4 or set(cells[0]) <= {"-", " "}:
            continue
        status, phase = cells[-2], cells[-1]
        if phase != "2" or not re.search(r"\*\*(Built|Same|Allowed|Partial|Ragon's)", status):
            continue
        for token in re.findall(r"`([^`]+)`", cells[1]):
            for name in expand(token):
                for method in [name, *IMPLIED.get(name, [])]:
                    if method in known:
                        found.setdefault(method, []).append(cells[0][:60])
    return found


def test_every_phase_2_method_is_allowed_or_listed():
    allowed = set(json.loads(POLICY.read_text(encoding="utf-8"))["allowedRequests"])
    needed = phase_2_methods()
    assert needed, "no methods found in §2: the parse is broken"
    missing = sorted(set(needed) - allowed - set(NOT_ADDED))
    print("\nPhase 2 methods still to add to policy.json:")
    for name in missing:
        print(f"  {name} (item {POLICY_TO_ADD.get(name, '?')}): {needed[name][0]}")
    assert missing == sorted(POLICY_TO_ADD), (
        "update POLICY_TO_ADD: a method was added to the policy or a row changed"
    )
    assert not set(POLICY_TO_ADD) & allowed
    assert not set(NOT_ADDED) & allowed, "a method Ragon refuses is in the policy"
    refused_at_on = set(json.loads(POLICY.read_text(encoding="utf-8"))["airgappedRefusedRequests"])
    assert OFF_ONLY <= refused_at_on <= allowed


def section(start: str, end: str) -> str:
    text = SPEC.read_text(encoding="utf-8")
    return text[text.index(start) : text.index(end)]


# §2.19's bindings in the spelling keymap.json uses.
KEY_NAMES = {"Esc": "Escape", "↑": "ArrowUp", "←": "ArrowLeft", "→": "ArrowRight"}
DASH = "\u2013"  # the en dash of a range: Ctrl+1\u20139
COMBO = re.compile(
    r"(?:(?:Ctrl|Alt|Shift|Super)\+)*"
    rf"(?:F\d+|Enter|Esc|Tab|PageUp|PageDown|[↑←→]|[A-Z0-9](?:{DASH}\d)?|[,/\[\]=\-`.])"
)


def spec_bindings() -> dict[str, list[str]]:
    """§2.19's table: each row's action and the bindings its last column names, ranges expanded."""
    found: dict[str, list[str]] = {}
    for line in section("### 2.19", "### 2.20").splitlines():
        cells = cells_of(line) if line.startswith("|") else []
        if len(cells) != 3 or cells[0] == "Group" or cells[2].startswith("---"):
            continue
        # Drop the asides (`(and mouse back / forward)`, the view switch's history) but keep `(or …)`.
        binding = re.sub(r"\((?!or )[^)]*\)", "", cells[2].replace("BACKTICK", "`"))
        binding = binding.replace("Page Up / Down", "PageUp / Ctrl+PageDown").replace(
            "Ctrl+, ;", "Ctrl+, ; "
        )
        keys = []
        for combo in COMBO.findall(binding):
            head, _, last = combo.rpartition("+")
            if DASH in last:
                low, high = last.split(DASH)
                keys += [f"{head}+{n}" for n in range(int(low), int(high) + 1)]
            elif head:
                keys.append(f"{head}+{KEY_NAMES.get(last, last)}")
            elif last not in ",/[]=-`.":  # a bare `/` separates two bindings
                keys.append(KEY_NAMES.get(last, last))
        found[cells[1]] = keys
    return found


def test_the_keymap_has_every_binding_of_the_spec_table():
    bound = {
        key
        for action in json.loads(
            (Path(UI_DIR) / "src" / "keymap.json").read_text(encoding="utf-8")
        )["actions"]
        for key in action["keys"]
    }
    rows = spec_bindings()
    assert len(rows) >= 30 and sum(len(keys) for keys in rows.values()) >= 70, (
        "the §2.19 parse is broken"
    )
    missing = {
        action: sorted(set(keys) - bound) for action, keys in rows.items() if set(keys) - bound
    }
    assert not missing, f"§2.19 bindings keymap.json lacks: {missing}"


def test_the_composer_offers_the_slash_commands_the_spec_lists():
    row = next(
        line
        for line in section("### 2.3", "### 2.4").splitlines()
        if line.startswith("| Slash commands")
    )
    stated = set(re.findall(r"`/([a-z]+)`", cells_of(row)[2]))
    gone = {"cavemode", "prompt"}  # removed, and never added
    assert gone <= stated
    composer = (Path(UI_DIR) / "src" / "composer.ts").read_text(encoding="utf-8")
    listed = composer[composer.index("export const SLASH_COMMANDS") :]
    offered = set(re.findall(r'\{ name: "([a-z]+)"', listed[: listed.index("\n];")]))
    assert offered == stated - gone


def test_the_policy_has_the_sizes_the_spec_states():
    policy = json.loads(POLICY.read_text(encoding="utf-8"))
    text = SPEC.read_text(encoding="utf-8")
    sizes = [
        len(policy[key])
        for key in ("allowedRequests", "allowedNotifications", "droppedThreadFields")
    ]
    assert "({} requests, {} notification, {} dropped thread fields".format(*sizes) in text, sizes


def test_the_app_server_starts_as_the_spec_states():
    # §1.5: `<resources>/ragon -c features.code_mode_host=true app-server` with `LOG_FORMAT=json`.
    server = (REPO / "desktop" / "electron" / "src" / "server.ts").read_text(encoding="utf-8")
    # "Approve for me" (tracker #934) appends its own `-c` flags to this list when it is on.
    assert 'const flags = ["-c", "features.code_mode_host=true"];' in server
    assert 'args: [...flags, "app-server"]' in server
    assert 'LOG_FORMAT: "json"' in server


# T9 (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §9): the start-up a Codex IDE client sends. The
# app-server is a scripted child over stdio JSONL (a real `ragon app-server` needs a built
# binary and a model server; the e2e stand-in in desktop/electron/e2e is the TypeScript twin).
IDE_CONTEXT_TEXT = (
    "# Context from my IDE setup:\n\n## Active file: src/main.rs\n\n## Open tabs:\n- main.rs: src/main.rs\n\n"
    "## My request for Codex:\nexplain this function"
)

SCRIPTED_APP_SERVER = r"""
import json, sys
state = {}
def say(frame):
    sys.stdout.write(json.dumps(frame) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    m = json.loads(line)
    p = m.get("params") or {}
    method = m.get("method")
    if method == "initialized":
        continue
    if method != "initialize" and not state.get("seen"):
        say({"id": m["id"], "error": {"code": -32002, "message": "Not initialized"}})
        continue
    if method == "initialize":
        if not (p.get("clientInfo") or {}).get("name"):
            say({"id": m["id"], "error": {"code": -32602, "message": "clientInfo.name is required"}})
            continue
        state["seen"] = True
        say({"id": m["id"], "result": {"userAgent": "scripted"}})
    elif method == "account/read":
        say({"id": m["id"], "result": {"account": None, "requiresOpenaiAuth": False}})
    elif method == "thread/start":
        say({"id": m["id"], "result": {"thread": {"id": "t1", "cwd": p.get("cwd")}, "cwd": p.get("cwd")}})
        say({"method": "thread/started", "params": {"thread": {"id": "t1"}}})
    elif method == "turn/start":
        first = (p.get("input") or [{}])[0]
        ok = first.get("type") == "text" and first.get("text", "").startswith("# Context from my IDE setup:")
        if not ok:
            say({"id": m["id"], "error": {"code": -32602, "message": "input must start with a text item"}})
            continue
        say({"id": m["id"], "result": {"turn": {"id": "u1", "items": [], "status": "inProgress", "error": None}}})
        say({"method": "item/completed", "params": {"threadId": p["threadId"], "turnId": "u1",
             "item": {"type": "userMessage", "id": "m1", "content": p["input"]}}})
        done = {"id": "u1", "status": "completed"}
        say({"method": "turn/completed", "params": {"threadId": p["threadId"], "turn": done}})
    else:
        say({"id": m["id"], "error": {"code": -32601, "message": "method not found: " + str(method)}})
"""


def _ide_client_startup(tmp_path, command=None, with_turn=True):
    """Run a Codex IDE client's start-up against an app-server child; return (frames sent, frames heard).

    Args:
        tmp_path: Working directory (and script folder) of the child.
        command: The child's argv; the scripted app-server when None.
        with_turn: Send the turn/start too (a real server needs a model for it).
    """
    import subprocess
    import sys

    if command is None:
        script = tmp_path / "scripted_app_server.py"
        script.write_text(SCRIPTED_APP_SERVER, encoding="utf-8")
        command = [sys.executable, "-I", str(script)]
    child = subprocess.Popen(
        command,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
        cwd=tmp_path,
    )
    sent: list[dict] = []
    heard: list[dict] = []

    def call(frame: dict) -> dict:
        sent.append(frame)
        child.stdin.write(json.dumps(frame) + "\n")
        child.stdin.flush()
        while True:
            answer = json.loads(child.stdout.readline())
            heard.append(answer)
            if answer.get("id") == frame["id"]:
                return answer

    try:
        call(
            {
                "id": 1,
                "method": "initialize",
                "params": {
                    "clientInfo": {
                        "name": "codex_vscode",
                        "title": "Codex VS Code Extension",
                        "version": "0.0.0",
                    }
                },
            }
        )
        child.stdin.write(json.dumps({"method": "initialized"}) + "\n")
        sent.append({"method": "initialized"})
        call({"id": 2, "method": "account/read", "params": {"refreshToken": False}})
        started = call({"id": 3, "method": "thread/start", "params": {"cwd": str(tmp_path)}})
        thread = started["result"]["thread"]["id"]
        if with_turn:
            call(
                {
                    "id": 4,
                    "method": "turn/start",
                    "params": {
                        "threadId": thread,
                        "input": [{"type": "text", "text": IDE_CONTEXT_TEXT, "text_elements": []}],
                    },
                }
            )
            while heard[-1].get("method") != "turn/completed":
                heard.append(json.loads(child.stdout.readline()))
    finally:
        child.stdin.close()
        child.wait(timeout=10)
    return sent, heard


def test_a_codex_ide_clients_startup_is_one_ragon_accepts(tmp_path):
    sent, heard = _ide_client_startup(tmp_path)
    assert [f.get("method") for f in sent] == [
        "initialize",
        "initialized",
        "account/read",
        "thread/start",
        "turn/start",
    ]
    assert not [f for f in heard if "error" in f]
    echoed = next(f for f in heard if f.get("method") == "item/completed")["params"]["item"]
    assert echoed["content"][0]["text"].startswith("# Context from my IDE setup:")
    assert "\n## My request for Codex:\nexplain this function" in echoed["content"][0]["text"]


def test_the_real_ragon_app_server_accepts_that_startup(tmp_path, monkeypatch):
    # Opt-in (the tests never spawn the installed ragon): RAGON_T9_BINARY names a built ragon.
    # initialize, account/read and thread/start only: turn/start needs a model server.
    import os

    binary = os.environ.get("RAGON_T9_BINARY")
    if not binary or not Path(binary).is_file():
        pytest.skip("RAGON_T9_BINARY does not name a built ragon")
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("CODEX_HOME", str(home))
    sent, heard = _ide_client_startup(
        tmp_path,
        command=[binary, "-c", "features.code_mode_host=true", "app-server"],
        with_turn=False,
    )
    assert [f.get("method") for f in sent] == [
        "initialize",
        "initialized",
        "account/read",
        "thread/start",
    ]
    assert not [f for f in heard if "error" in f]


def test_every_request_of_that_startup_passes_the_policy():
    # The extension's filter is the desktop app's: each request the start-up sends must be allowed.
    allowed = set(json.loads(POLICY.read_text(encoding="utf-8"))["allowedRequests"])
    assert {"initialize", "account/read", "thread/start", "turn/start"} <= allowed


def test_the_scripted_app_server_refuses_what_a_codex_client_would_not_send(tmp_path):
    import subprocess
    import sys

    script = tmp_path / "scripted_app_server.py"
    script.write_text(SCRIPTED_APP_SERVER, encoding="utf-8")
    out = subprocess.run(
        [sys.executable, "-I", str(script)],
        input=json.dumps({"id": 1, "method": "turn/start", "params": {}}) + "\n",
        capture_output=True,
        text=True,
        cwd=tmp_path,
        timeout=20,
        check=True,
    ).stdout
    assert json.loads(out)["error"]["message"] == "Not initialized"
