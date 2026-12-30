"""`ragon-rs/home_settings.rs` holds every switch Ragon reads from the agent's `config.toml` (tracker #2009).

Codex's start warning calls a setting ignored when it does not know it; codex-patches 0068 leaves this list
out. A new switch belongs in the list, or below when it is read only from the other file.
"""

import os
import re
import subprocess
import sys
import threading
from pathlib import Path

import pytest

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
from tests.built_ragon import built_here
from tests.test_ragon_old_outputs_built import Model
from tests.test_ragon_old_outputs_built import account as old_account

ROOT = Path(__file__).parents[1]
RAGON = os.environ.get("RAGON_BIN") or CodexBrandedBuilder.executable_path()
account = old_account  # the throwaway home and folder of the built-ragon tests
LIST = "ragon-rs/home_settings.rs"
SOURCES = ("ragon-rs", "ragon-code-rs", "dreamference", "docs", "desktop", "ide", "install.sh")

# Read from ~/.config/dreamference/config.toml only: in the agent's file these are ignored.
OTHER_FILE = {
    *("advisor_effort_rule", "advisor_short_context", "advisor_stream", "advisor_time_limit"),
    *(
        "advisor_8bit_weights",
        "advisor_drafts",
        "advisor_mac_chain",
        "advisor_out_of_preview",
        "advisor_windows_pair",
        "ask_typed_reply",
        "chat_kakao_images",
        "claude_api",
        "claude_takeover",
    ),
    *("message_log", "messenger_groups", "messenger_views", "node_health"),
    *("node_pairing_v2", "node_uninstall"),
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
    *("non_prefixed_mcp_tool_names", "plugin_sharing", "plugins", "remote_plugin"),
    *("remote_sessions", "shell_tool"),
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


def _files_under_sources() -> list[str]:
    """Every file under SOURCES, for a tree without `.git` (tracker #3735).

    Installed and built folders are left out, as git would not list them.
    """

    def refuse(error: OSError) -> None:
        raise error

    found = [name for name in SOURCES if (ROOT / name).is_file()]
    for source in SOURCES:
        if not (ROOT / source).is_dir():
            continue
        for folder, names, files in os.walk(ROOT / source, onerror=refuse):
            names[:] = sorted(set(names) - {".venv", "node_modules", "target", "__pycache__"})
            paths = (Path(folder) / name for name in sorted(files))
            found += [p.relative_to(ROOT).as_posix() for p in paths if p.is_file()]
    return found


def _switches() -> dict[str, str]:
    """Each switch the tree names, with a file that names it."""
    if (ROOT / ".git").exists():
        command = ["git", "grep", "-lE", r'\[features\]|"features"', "--", *SOURCES]
        names = subprocess.run(
            command, cwd=ROOT, check=True, capture_output=True, text=True
        ).stdout.split("\n")
    else:
        names = _files_under_sources()
    found = {}
    for name in filter(None, names):
        text = (ROOT / name).read_text(encoding="utf-8", errors="replace")
        found |= {match[1] or match[2]: name for match in SWITCH.finditer(text)}
    return found


def test_the_switches_are_found_in_a_tree_without_git(tmp_path, monkeypatch):
    (tmp_path / "docs" / "node_modules").mkdir(parents=True)
    (tmp_path / "docs" / "a.md").write_text("[features]\nfound_switch = true\n")
    (tmp_path / "docs" / "node_modules" / "b.md").write_text("[features]\nvendored = true\n")
    (tmp_path / "install.sh").write_text("[features]\nfrom_a_file = true\n")
    monkeypatch.setattr(sys.modules[__name__], "ROOT", tmp_path)

    assert _switches() == {"found_switch": "docs/a.md", "from_a_file": "install.sh"}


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


def _exec(account, config: str):
    """One built `ragon exec` turn whose home holds `config`; the finished process."""
    model = Model([], lambda n: 100)
    threading.Thread(target=model.serve_forever, daemon=True).start()
    home = account / "home"
    (home / "config.toml").write_text(config)
    env = {
        "PATH": "/usr/bin:/bin:" + str(Path(RAGON).parent),
        "HOME": str(home),
        "CODEX_HOME": str(home),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{model.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(account / "ragon.toml"),
        "DREAMFERENCE_RAGON_GMAIL": "false",
        "NO_COLOR": "1",
    }
    try:
        return subprocess.run(
            [RAGON, "exec", "--skip-git-repo-check", "Say done."],
            cwd=account / "work", env=env, capture_output=True, text=True, timeout=170,
            stdin=subprocess.DEVNULL,
        )  # fmt: skip
    finally:
        model.shutdown()
        model.server_close()


def _need_ragon():
    """No built ragon: skip, or fail under the release gate (`RAGON_RELEASE_GATE=1`)."""
    if not Path(RAGON).exists():
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(f"no built ragon at {RAGON}")
        pytest.skip(f"no built ragon at {RAGON}")


@pytest.mark.installed_binary
@built_here(RAGON)
def test_the_built_ragon_does_not_call_its_own_settings_ignored(account):
    _need_ragon()
    switches = "".join(
        f"{name.split('.', 1)[1]} = false\n" for name in _listed() if name.startswith("features.")
    )
    tables = "".join(f"[{name}]\n" for name in _listed() if "." not in name)
    done = _exec(account, f"[features]\n{switches}{tables}[not_a_setting_of_anyone]\nx = 1\n")
    said = done.stdout + done.stderr
    assert done.returncode == 0, said[-3000:]
    assert "not_a_setting_of_anyone" in said, said[-3000:]  # the warning is there to be read
    named = [
        name for name in _listed() if re.search(rf"(?<![\w.]){re.escape(name)}(?![\w.])", said)
    ]
    assert not named, f"called ignored: {named}\n{said[-3000:]}"


@pytest.mark.installed_binary
@built_here(RAGON)
def test_a_damaged_opt_in_switch_leaves_the_built_ragon_running(account):
    _need_ragon()
    done = _exec(account, '[features]\nbrowser_composer = "yes"\nscheduled_view = 7\n')
    said = done.stdout + done.stderr
    assert done.returncode == 0, said[-3000:]
    assert done.stdout.strip() == "done", said[-3000:]
    # A switch of Codex's own keeps Codex's refusal: only the launcher's names are read as off.
    refused = _exec(account, '[features]\nshell_tool = "yes"\n')
    assert refused.returncode != 0 and "features.shell_tool" in refused.stderr, (
        refused.stdout + refused.stderr
    )


def _offers_the_browser(account, value: str) -> bool:
    """Whether one `ragon app-server` start offers the composer the browser.

    The evidence is the record it leaves for the desktop app, with `browser_use` off so that only
    `browser_composer` can ask for it.
    """
    model = Model([], lambda n: 100)
    threading.Thread(target=model.serve_forever, daemon=True).start()
    home = account / "home"
    instance = "0123456789abcdef" * 2
    (home / "config.toml").write_text(
        f"[features]\nbrowser_use = false\nbrowser_composer = {value}\n"
    )
    env = {
        "PATH": "/usr/bin:/bin:" + str(Path(RAGON).parent),
        "HOME": str(home),
        "CODEX_HOME": str(home),
        "DREAMFERENCE_VLLM_HOST": f"http://127.0.0.1:{model.server_address[1]}",
        "DREAMFERENCE_CONFIG_PATH": str(account / "ragon.toml"),
        "DREAMFERENCE_RAGON_GMAIL": "false",
        "NO_COLOR": "1",
        "CODEX_RAGON_APP_SERVER_INSTANCE": instance,
    }
    try:
        server = subprocess.Popen(
            [RAGON, "app-server"], cwd=account / "work", env=env, text=True,
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )  # fmt: skip
        try:
            said = "".join(server.communicate(timeout=170))
        finally:
            server.kill()
    finally:
        model.shutdown()
        model.server_close()
    assert server.returncode == 0, said[-3000:]
    return (home / "browser" / f"app-server.{server.pid}.{instance}.json").exists()


@pytest.mark.installed_binary
@built_here(RAGON)
def test_a_damaged_opt_in_switch_is_off_in_the_built_ragon(account):
    _need_ragon()
    assert _offers_the_browser(account, "true"), "the switch turned on offers nothing"
    for damaged in ('"yes"', '"true"', "1"):
        assert not _offers_the_browser(account, damaged), f"{damaged} was read as on"
