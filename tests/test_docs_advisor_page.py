"""The advisor guide, site navigation and release label."""

from __future__ import annotations

import re
import runpy
from pathlib import Path
from types import SimpleNamespace
from typing import Final

import pytest

from dreamference.advisor.link import MAX_RTT_MS, MIN_MBIT_S
from dreamference.advisor.process_engine import START_WAIT_S
from dreamference.advisor.start_memory import AVAILABLE_FLOOR
from dreamference.advisor.windows_pair_pins import WindowsPairPins

REPO: Final[Path] = Path(__file__).resolve().parents[1]


def test_advisor_page_is_listed_and_is_not_thin() -> None:
    """The navigation uses the page title and the advisor guide has 250 words or more."""
    nav = (REPO / "mkdocs.yml").read_text(encoding="utf-8")
    page = (REPO / "docs" / "terminal" / "advisor.md").read_text(encoding="utf-8")

    assert "- terminal/advisor.md\n" in nav
    assert page.startswith("# Advisor\n")
    assert len(page.split()) >= 250


def test_advisor_page_says_how_setup_gets_its_program_and_what_is_sent() -> None:
    """The page says where the engine program comes from, whom a session asks and when, what is sent."""
    page = (REPO / "docs" / "terminal" / "advisor.md").read_text(encoding="utf-8")
    engine = (REPO / "dreamference" / "cli" / "advisor_command.py").read_text(encoding="utf-8")
    launcher = "".join(
        path.read_text(encoding="utf-8") for path in (REPO / "ragon-rs" / "src").glob("*.rs")
    )
    dev = (REPO / "docs" / "dev" / "advisor.md").read_text(encoding="utf-8")
    ask = (REPO / "ragon-rs" / "advise" / "src" / "hook.rs").read_text(encoding="utf-8")
    gate = (REPO / "ragon-rs" / "advise" / "src" / "gate.rs").read_text(encoding="utf-8")
    untracked = (REPO / "ragon-rs" / "advise" / "src" / "untracked.rs").read_text(encoding="utf-8")

    # When the way the engine program is installed, or the automatic consultations change, the page has to say so.
    assert "ProcessAdvisorEngine(" in engine
    assert 'ADVISOR="ragon-glm53-pair"' in (REPO / "install.sh").read_text(encoding="utf-8")
    assert "the installer puts it on every DGX Spark node, and on no other machine" in page
    assert "gets the program at the second `ragon update`" in page
    assert "advise::register(&codex_home" in launcher
    assert 'value("RAGON_ADVISOR_LEVEL", "level")' in launcher and "0 if failures >= 3" in gate
    assert "session_advisor(&env, &recorded)" in launcher  # the recorded setup decides
    assert 'git_diff(cwd, "HEAD", env.deadline, ' in ask and 'let mut args = vec!["diff", ' in ask
    assert "ragon_safegit::read_by(cwd, &args, " in ask

    for old in ("awaits the engine program", "do not include it yet", "cannot set it up yet"):
        assert old not in page
    assert "`ragon-glm53-pair`, of the installed release. It is never looked for on the PATH" in dev
    for half in (0, 1):
        assert f"ragon-admin advisor setup --half {half} --peer " in page
    assert "do not ask the advisor on their own" not in page
    assert "## When a session asks on its own" in page
    assert "[advisor]\nlevel = " in page and "from the next session on" in page
    assert "The same command has failed three times" in page
    assert all(f"| `{level}` |" in page for level in ("auto", "verdict", "off"))
    assert "`RAGON_ADVISOR_LEVEL` to `off`" in page
    # A project's own file cannot undo the user's `off`, and a shared name is not guessed at.
    assert "with_user_advisor(chosen, from_repository, &user)" in launcher
    assert launcher.count("let settings = settings_now();") == 2  # the hook and the session start
    assert "can lower the level for that project, but cannot raise it above yours" in page
    assert "when two of them share the name you set, neither is asked" in page
    assert "your messages in the session" in page and "the output of its commands" in page
    assert (
        "ask the advisor on their own only after it is set up on the machine they run on, " in page
    )
    assert "or on a pair of machines in the cluster of the primary they use" in page
    assert (
        "A node that only announces an advisor on the network is never asked by a session" in page
    )
    assert "when `ragon-admin advisor setup` has run on its own box, or when the cluster" in dev
    assert "from the recorded setup or the primary's answer" in dev
    probe = (REPO / "dreamference" / "advisor" / "ssh_link_probe.py").read_text(encoding="utf-8")
    assert "NativeNode.refusal(peer)" in probe
    native = (REPO / "dreamference" / "advisor" / "native_node.py").read_text(encoding="utf-8")
    assert "fetches and starts nothing" in dev and "nothing was fetched or" in native
    assert "uncommitted changes (`git diff HEAD`" in page
    # New files go along too, with what looks like a secret taken out.
    assert '"--others", "--exclude-standard"' in ask and "REDACT.redact(" in untracked
    assert "and its new files that Git does not track or ignore" in page


def test_the_user_page_says_where_the_advisor_runs_and_that_windows_comes_later() -> None:
    """Ragon 0.9.12 has no advisor on Windows, so no user page tells how to turn it on."""
    for path in (REPO / "docs").rglob("*.md"):
        if "dev" not in path.relative_to(REPO / "docs").parts:
            assert "advisor_windows_pair" not in path.read_text(encoding="utf-8"), path
    page = (REPO / "docs" / "terminal" / "advisor.md").read_text(encoding="utf-8")
    assert "| Two DGX Spark |" in page
    assert "| Three Macs | Preview: see [Advisor on three Macs](advisor-three-macs.md). |" in page
    assert "| Windows | Not yet. The advisor for Windows comes in Ragon 0.9.13." in page
    assert "Windows" not in page.replace(
        "| Windows | Not yet. The advisor for Windows", ""
    ).replace("on a Windows node says so and changes nothing", "")


def test_the_windows_pair_is_described_as_it_is() -> None:
    dev = (REPO / "docs" / "dev" / "advisor.md").read_text(encoding="utf-8")
    part = dev[dev.index("## Two Windows nodes (preview, for ") : dev.index("## The packed halves")]
    advisor = REPO / "dreamference" / "advisor"
    manager = (advisor / "windows_service_manager.py").read_text(encoding="utf-8")
    service = (advisor / "service.py").read_text(encoding="utf-8")
    hook = (REPO / "ragon-rs" / "advise" / "src" / "hook.rs").read_text(encoding="utf-8")
    for command in (
        "setup --half 0 --peer SECOND",
        "setup --half 1 --peer FIRST",
        "status",
        "remove",
    ):
        assert f"`ragon-admin advisor {command}`" in part
    assert "PowerShell window as administrator" in part
    assert "advisor_windows_pair = true" in part and "is off until you switch it on" in part
    assert "ragon-advisor-packed.exe" in part and "ragon-advisor-packed.exe" in manager
    assert '"The advisor did not answer. Continuing without advice."' in hook
    assert "“The advisor did not answer. Continuing without advice.”" in part
    for line in ("loaded, but without the other half", "not connected", "on this box: "):
        assert line in part and line in service
    for folder in ("pair", "link", "run"):
        assert f"| `{folder}` |" in dev and f'"{folder}"' in manager
    stage = (REPO / "ragon-rs" / "supervisor" / "src" / "advisor_stage.rs").read_text("utf-8")
    assert "LINK_PORT: u16 = 7611" in stage and "port 7611" in dev
    assert "opens TCP port 7611 in the Windows firewall" in part and "`Ragon-Advisor-Link`" in part
    assert '"Ragon-Advisor-Link"' in manager
    assert "FRONT_PORT: u16 = 8730" in stage and "`127.0.0.1:8730`" in dev
    assert "ENDS_WITHIN: Duration = Duration::from_secs(10)" in stage and "waits 10 seconds" in dev


def test_the_page_on_three_macs_promises_nothing_and_quotes_the_product() -> None:
    """The preview is off by default, has no figure for speed or memory, and its words are the product's."""
    page = (REPO / "docs" / "terminal" / "advisor-three-macs.md").read_text(encoding="utf-8")
    hook = (REPO / "ragon-rs" / "advise" / "src" / "hook.rs").read_text(encoding="utf-8")
    service = (REPO / "dreamference" / "advisor" / "service.py").read_text(encoding="utf-8")

    assert page.startswith("# Advisor on three Macs (preview)\n")
    assert "This release cannot set it up yet" in page and "off unless you switch it on" in page
    assert "[features]\nadvisor_mac_chain = true" in page
    assert "Speed: measured later" in page and "Memory for each stage: measured later" in page
    assert not re.search(r"\d\s*(?:GB|GiB|tokens|seconds|minutes)", page)
    lost = "The advisor did not answer, so this session goes on without advice."
    assert lost in page and lost in hook
    assert "stays an ordinary node" in page and "stays an ordinary node" in service
    assert "not answering" in page and "set up differently; run its setup again" in service


def test_the_disk_space_of_a_windows_half_is_what_the_pins_need() -> None:
    dev = (REPO / "docs" / "dev" / "advisor.md").read_text(encoding="utf-8")
    pins = WindowsPairPins.release()
    own = [sum(e.size for e in pins.entries() if e.half in (None, half)) for half in (0, 1)]
    need = (max(own) + pins.largest_file) / 1e9
    assert 95 < need < 100 and "**About 100 GB of free disk space.**" in dev
    assert f"About {max(own) / 1e9:.0f} GB stay in use" in dev
    assert f"{own[0] / 1e9:.1f} GB for half 0 or {own[1] / 1e9:.1f} GB for half 1" in dev
    assert f"at most {pins.largest_file / 1e9:.1f} GB" in dev
    assert "A download of 204 GB" in dev and "204.5 GB in 33 weight files" in dev
    assert len(pins.first_files) == 33


def test_the_setup_page_promises_an_earlier_setup_back_only_where_setup_restores_it() -> None:
    """#4052: after a failed step Linux and macOS put an earlier setup back; Windows does not."""
    dev = (REPO / "docs" / "dev" / "advisor.md").read_text(encoding="utf-8")
    service = (REPO / "dreamference" / "advisor" / "service.py").read_text(encoding="utf-8")
    [setup] = [line for line in dev.splitlines() if line.startswith("Setup reports success only")]
    unix, windows = service.split("    def _windows_setup(")

    assert "self._undo(" in unix and "self._undo(" not in windows
    promises = [part for part in re.split(r"(?<=[.:]) ", setup) if "put back" in part]
    assert promises == [
        "On Linux and macOS the boot target, the pairing files and an earlier setup are then put back."
    ]
    assert "On Windows an earlier setup is not: " in setup
    assert "nothing is set up on that box until a setup succeeds" in setup


def test_the_developer_page_promises_an_answer_only_by_the_exit_status() -> None:
    """The last text on the screen is no success yet: a skip counts until the command's last check."""
    dev = (REPO / "docs" / "dev" / "advisor.md").read_text(encoding="utf-8")

    assert "a skip after it is written comes too late" not in dev
    assert "Only the end of the command with status 0 does." in dev


@pytest.mark.parametrize(
    "setting, title",
    [("", "Advisor"), ("true", "Advisor"), ("false", "Advisor (preview)")],
)
def test_published_advisor_label(tmp_path, monkeypatch, setting, title):
    """The site and its Markdown copy show the release label selected by the build."""
    path = tmp_path / "release.toml"
    if setting:
        path.write_text(f"[features]\nadvisor_out_of_preview = {setting}\n")
    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", str(path))
    hook = runpy.run_path(str(REPO / "docs/overrides/brand.py"))
    config = SimpleNamespace(extra={})
    hook["on_config"](config)
    page = SimpleNamespace(file=SimpleNamespace(dest_uri="terminal/advisor/index.html"))
    source = (REPO / "docs/terminal/advisor.md").read_text(encoding="utf-8")
    rendered = hook["on_page_markdown"](source, page, config, [])
    hook["on_post_build"]({"site_dir": str(tmp_path)})
    assert rendered.splitlines()[0] == f"# {title}"
    assert (tmp_path / "terminal/advisor/index.md").read_text() == rendered
    if setting != "false":
        assert "preview" not in rendered.replace("| Three Macs | Preview: see", "").lower()


def test_the_developer_page_states_the_limits_and_speeds_the_code_has() -> None:
    """#85: no placeholder is left, and the quoted limits and speeds are those of the code."""
    dev = (REPO / "docs" / "dev" / "advisor.md").read_text(encoding="utf-8")
    flat = " ".join(dev.split())

    assert "SKELETON" not in dev and "TODO(" not in dev
    assert f"above {MAX_RTT_MS:.0f} ms" in flat and f"below {MIN_MBIT_S:.0f} Mbit/s" in flat
    assert f"up to {START_WAIT_S / 60:.0f} minutes for the half to listen" in flat
    assert f"no further below {AVAILABLE_FLOOR // 1024**2:,} MiB" in flat
    assert "the pair writes 22.5 tokens a second" in flat and "it wrote 17.57" in flat
    packet = (REPO / "ragon-rs" / "advise" / "src" / "packet.rs").read_text(encoding="utf-8")
    assert "DEFAULT_CAP_CHARS: usize = 192_000;" in packet and "cut to 192,000 characters" in flat
    assert "DIFF_CAP_CHARS: usize = 40_000;" in packet
    assert "at most 40,000 characters of diff" in flat
    hook = (REPO / "ragon-rs" / "advise" / "src" / "hook.rs").read_text(encoding="utf-8")
    assert "wait: Duration::from_secs(180)," in hook and "is 3 minutes for an interactive" in flat
    assert "from_secs(20 * 60)" in hook and "20 minutes for a background completion" in flat
    assert "TIME_LIMIT: Duration = Duration::from_secs(90);" in hook and "it is 90 seconds" in flat
