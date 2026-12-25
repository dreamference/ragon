"""`ragon-rs/home_settings.rs` holds every switch Ragon reads from the agent's `config.toml` (tracker #2009).

Codex's start warning calls a setting ignored when it does not know it; codex-patches 0068 leaves this list
out. A new switch belongs in the list, or below when it is read only from the other file.
"""

import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).parents[1]
LIST = "ragon-rs/home_settings.rs"
SOURCES = ("ragon-rs", "ragon-code-rs", "dreamference", "docs", "desktop", "ide", "install.sh")

# Read from ~/.config/dreamference/config.toml only: in the agent's file these are ignored.
OTHER_FILE = {
    *("advisor_effort_rule", "advisor_short_context", "advisor_stream", "advisor_time_limit"),
    *(
        "advisor_mac_chain",
        "advisor_windows_pair",
        "ask_typed_reply",
        "chat_kakao_images",
        "claude_api",
        "claude_takeover",
    ),
    *("message_log", "messenger_groups", "node_health", "node_pairing_v2", "node_uninstall"),
    *("openai_api_gaps", "primary_watchdog", "public_web", "update_rollback"),
}
# Codex's own names, which it does not warn about.
CODEX = {
    *(
        "apps",
        "browser_use",
        "code_mode",
        "elevated_windows_sandbox",
        "experimental_windows_sandbox",
    ),
    *("guardian_approval", "in_app_local_automation", "memories", "network_proxy"),
    *("non_prefixed_mcp_tool_names", "plugins", "remote_plugin", "remote_sessions", "shell_tool"),
    *("view_image",),
}
# No switch of a user's: a test's recorder, a Cargo feature, a requirements table and made-up names.
NOT_A_SWITCH = {"browser_sim_recorder", "default", "feature_requirements", "other", "web"}

# `[features]` with a setting under it, or the table read by name and a key asked for.
SWITCH = re.compile(
    r"\[features\]\]?(?:\\r)?(?:\\n|\s)+([a-z][a-z0-9_]+)\s*="
    r'|"features"\)[^;"]{0,120}?\.get\("([a-z0-9_]+)"\)'
)


def _listed() -> list[str]:
    return re.findall(
        r'^    "([a-z0-9_.]+)",$', (ROOT / LIST).read_text(encoding="utf-8"), re.MULTILINE
    )


def _switches() -> dict[str, str]:
    """Each switch the tree names, with a file that names it."""
    command = ["git", "grep", "-lE", r'\[features\]|"features"', "--", *SOURCES]
    names = subprocess.run(
        command, cwd=ROOT, check=True, capture_output=True, text=True
    ).stdout.split("\n")
    found = {}
    for name in filter(None, names):
        text = (ROOT / name).read_text(encoding="utf-8", errors="replace")
        found |= {match[1] or match[2]: name for match in SWITCH.finditer(text)}
    return found


def test_every_switch_is_sorted_into_the_file_it_is_read_from():
    listed = {name.removeprefix("features.") for name in _listed() if name.startswith("features.")}
    found = _switches()
    unsorted = {
        n: f for n, f in found.items() if n not in listed | OTHER_FILE | CODEX | NOT_A_SWITCH
    }
    assert not unsorted, (
        f"add each to {LIST}, or to OTHER_FILE here when only the other file sets it"
    )
    assert not listed & (OTHER_FILE | CODEX)
    assert not (listed | OTHER_FILE) - found.keys(), "nothing names these any more"


def test_the_list_is_sorted_and_the_patch_reads_it():
    listed = _listed()
    assert listed == sorted(set(listed))
    patch = (ROOT / "codex-patches/0068-ragon-home-settings.patch").read_text(encoding="utf-8")
    assert f'include!("../../{LIST.replace("ragon-rs", "ragon")}")' in patch
