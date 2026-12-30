"""`ragon-admin web public name claim|update|release` with `[features] public_names` on and off (#566).

The stand-in `ragon-name` is a script that records its arguments; the real one is tested in
`ragon-rs/names/tests/tls.rs`.
"""

import importlib.util
import re
import stat
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.admin.update_power_actions import SIBLING_BINARIES
from dreamference.cli.dreamference_cli_controller import main
from dreamference.config.airgapped_resolver import AirgappedResolver
from dreamference.node.fleet_bundle import OPTIONAL_BINARIES
from dreamference.node.node_settings import NodeSettings
from dreamference.runner import codex_branded_builder as cbb

ROOT = Path(__file__).resolve().parents[1]
NAME_BIN = "ragon-name"
TARGET = "aarch64-unknown-linux-gnu"
CLIENT_REQUIRED = [
    "ragon",
    "codex-code-mode-host",
    "ragon-search",
    "ragon-fetch",
    "ragon-code",
    "ragon-rescue",
]

CLAIM = ("claim", "alice", "--address", "198.51.100.7", "--service", "https://names.example")
UPDATE = ("update", "--address", "198.51.100.8")
ON = "[features]\npublic_names = true\n"
OFF: list[str | bytes] = [
    "",
    "[features]\npublic_names = false\n",
    '[features]\npublic_names = "true"\n',
    "[features]\npublic_names = 1\n",
    "features = true\n",
    "[features\npublic_names = true\n",
    "[features]\npublic_names =\n",
    b"[features]\npublic_names = true\n\xff\n",
    b"\x80[features]\npublic_names = true\n",
    ON + "digits = " + "9" * 5000 + "\n",
    ON + "deep = " + "[" * 20000 + "\n",
]


class Node:
    """A scratch home with a stand-in `ragon-name` that exits with `status`."""

    def __init__(self, home: Path) -> None:
        self.home, self.log = home, home / "ran"
        self.binary = home / "bin/ragon-name"
        self.binary.parent.mkdir()
        self.install(0)

    def install(self, status: int) -> None:
        self.binary.write_text(f'#!/bin/sh\necho "$@" >> {self.log}\nexit {status}\n')
        self.binary.chmod(self.binary.stat().st_mode | stat.S_IXUSR)

    def switch(self, text: str | bytes) -> None:
        path = self.home / ".config/dreamference/config.toml"
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(text, bytes):
            path.write_bytes(text)
        else:
            path.write_text(text, encoding="utf-8")

    def ran(self) -> list[str]:
        return self.log.read_text().splitlines() if self.log.exists() else []


@pytest.fixture
def node(tmp_path, monkeypatch) -> Node:
    monkeypatch.setenv("HOME", str(tmp_path))
    # Computed at import: what the parser reads is the same file.
    monkeypatch.setattr(
        "dreamference.config.config_path_resolver.GLOBAL_DREAMFERENCE_CONFIG_PATH",
        tmp_path / ".config/dreamference/config.toml",
    )
    made = Node(tmp_path)
    ragon = str(tmp_path / "bin/ragon")
    monkeypatch.setattr(AirgappedResolver, "binary", classmethod(lambda cls: ragon))
    monkeypatch.setattr(AirgappedResolver, "level", classmethod(lambda cls: "off"))
    return made


def run(*args: str) -> int:
    with pytest.raises(SystemExit) as exit_info:
        main(["web", "public", "name", *args])
    return int(exit_info.value.code or 0)


@pytest.mark.parametrize("text", OFF)
@pytest.mark.parametrize("words", [CLAIM, UPDATE])
def test_with_the_switch_off_nothing_is_run(node, capsys, text, words) -> None:
    node.switch(text)
    assert run(*words) == 1
    assert "public_names = true" in capsys.readouterr().out
    assert not NodeSettings.public_names()
    assert node.ran() == []


def test_unreadable_config_directory_leaves_the_switch_off(node, capsys) -> None:
    (node.home / ".config/dreamference/config.toml").mkdir(parents=True)
    assert not NodeSettings.public_names()
    assert run(*CLAIM) == 1
    assert "public_names = true" in capsys.readouterr().out
    assert node.ran() == []


def test_a_name_can_be_released_with_the_switch_off(node) -> None:
    assert run("release") == 0
    state = node.home / ".config/dreamference/name"
    assert node.ran() == [f"--airgapped off --state {state} release"]


def test_with_the_switch_on_the_binary_gets_the_level_and_the_words(node) -> None:
    node.switch(ON)
    assert run(*CLAIM) == 0
    assert run(*UPDATE) == 0
    head = f"--airgapped off --state {node.home / '.config/dreamference/name'}"
    assert node.ran() == [
        f"{head} --service https://names.example claim alice --address 198.51.100.7",
        f"{head} update --address 198.51.100.8",
    ]


@pytest.mark.parametrize("words", [CLAIM, UPDATE, ("release",)])
@pytest.mark.parametrize("level", ["on", "weird", "", None, RuntimeError("unreadable")])
def test_anything_but_an_air_gap_level_of_off_refuses(
    node, monkeypatch, capsys, level, words
) -> None:
    def answer(cls):
        if isinstance(level, Exception):
            raise level
        return level

    node.switch(ON)
    monkeypatch.setattr(AirgappedResolver, "level", classmethod(answer))
    assert run(*words) == 1
    assert "/airgapped is on" in capsys.readouterr().out
    assert node.ran() == []


def test_the_binarys_exit_code_is_the_commands(node) -> None:
    node.install(1)
    assert run("release") == 1
    assert len(node.ran()) == 1


def test_a_missing_binary_is_said(node, capsys) -> None:
    node.binary.unlink()
    assert run("release") == 1
    assert "ragon-name is not installed" in capsys.readouterr().out


def test_the_other_words_of_the_group_still_parse(node, capsys) -> None:
    with pytest.raises(SystemExit) as exit_info:
        main(["web", "public", "name"])
    assert exit_info.value.code == 2
    assert "claim" in capsys.readouterr().err


def test_cli_help_and_switch_refusal_announce_no_public_service_and_require_service(
    node, capsys
) -> None:
    node.switch("")
    assert run(*CLAIM) == 1
    refusal = capsys.readouterr().out
    assert "project's domain" not in refusal
    assert "public_names = true" in refusal
    assert "--service" in refusal and "RAGON_NAME_SERVICE" in refusal

    for argv in (["web", "public", "name", "--help"], ["web", "public", "name", "claim", "--help"]):
        with pytest.raises(SystemExit) as exit_info:
            main(argv)
        assert exit_info.value.code == 0
        shown = capsys.readouterr().out
        assert "project's domain" not in shown
    with pytest.raises(SystemExit):
        main(["web", "public", "name", "claim", "--help"])
    claim_help = " ".join(capsys.readouterr().out.split())
    assert "required unless `RAGON_NAME_SERVICE` is set" in claim_help


def test_explicit_empty_service_is_passed_through_not_dropped(node, monkeypatch) -> None:
    from dreamference.remote import remote_public_web_name as rpn

    seen: list[list[str]] = []

    def fake_run(command: list[str], **_kwargs) -> subprocess.CompletedProcess[str]:
        seen.append(list(command))
        return subprocess.CompletedProcess(command, 0)

    monkeypatch.setenv("RAGON_NAME_SERVICE", "https://env.example")
    monkeypatch.setattr(rpn.subprocess, "run", fake_run)
    node.switch(ON)
    assert run("claim", "alice", "--address", "198.51.100.7", "--service", "") == 0
    state = str(node.home / ".config/dreamference/name")
    assert seen == [
        [
            str(node.binary),
            "--airgapped",
            "off",
            "--state",
            state,
            "--service",
            "",
            "claim",
            "alice",
            "--address",
            "198.51.100.7",
        ]
    ]


@pytest.mark.parametrize("system", ["linux", "darwin", "win32"])
def test_every_platform_enables_ragon_name_in_the_client_build(system) -> None:
    code = (
        f"import sys, types; sys.platform = {system!r}\n"
        "mac = types.SimpleNamespace(_get_proxy_settings=dict, _get_proxies=dict)\n"
        "sys.modules.setdefault('_scproxy', mac)\n"
        "from dreamference.runner import codex_branded_builder as b\n"
        "print(getattr(b, 'BUILDS_NAME', False))\n"
    )
    done = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True, cwd=ROOT)
    if system == "win32" and sys.platform != "win32" and done.returncode:
        pytest.skip("the builder imports Windows modules there")
    assert done.stdout.strip() == "True", done.stderr


@pytest.mark.parametrize("built", [True, False])
def test_ragon_name_is_built_and_required_for_is_current_beside_ragon(
    monkeypatch, tmp_path, built
) -> None:
    for flag in (
        "SIGNAL",
        "DELEGATE",
        "MONITOR",
        "AUTOMATIONS_RUNNER",
        "AUTOMATIONS_CLI",
        "RESCUE",
        "WATCHDOG",
        "EXPORT",
        "PROFILE",
    ):
        monkeypatch.setattr(cbb, f"BUILDS_{flag}", False)
    monkeypatch.setattr(cbb, "IS_WINDOWS", False)
    monkeypatch.setattr(cbb, "EXE_SUFFIX", "")
    monkeypatch.setattr(cbb, "BUILDS_NAME", built, raising=False)
    command: list[str] = []
    names: list[tuple[str, str]] = []
    cbb.CodexBrandedBuilder._add_extra_binaries(command, names, {})
    assert command == (["-p", "ragon-names", "--bin", NAME_BIN] if built else [])
    assert names == ([(NAME_BIN, NAME_BIN)] if built else [])

    monkeypatch.setattr(cbb, "INSTALL_DIR", str(tmp_path))
    monkeypatch.setattr(cbb.CodexBrandedBuilder, "build_key", classmethod(lambda cls: "k"))
    (tmp_path / "build-key").write_text("k\n", encoding="utf-8")
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    for required in ("ragon", "codex-code-mode-host"):
        target = bin_dir / required
        target.write_text("#!/bin/sh\n", encoding="utf-8")
        target.chmod(0o755)
    assert cbb.CodexBrandedBuilder.is_current() is not built
    sibling = bin_dir / NAME_BIN
    sibling.write_text("#!/bin/sh\n", encoding="utf-8")
    sibling.chmod(0o755)
    assert cbb.CodexBrandedBuilder.is_current() is True


def test_exported_workspace_includes_ragon_names_member(tmp_path) -> None:
    workspace = tmp_path / "codex-rs"
    names_crate = workspace / "ragon" / "names"
    names_crate.mkdir(parents=True)
    (names_crate / "Cargo.toml").write_text('[package]\nname = "ragon-names"\n', encoding="utf-8")
    manifest = workspace / "Cargo.toml"
    manifest.write_text('[workspace]\nmembers = [\n    "cli",\n]\n', encoding="utf-8")
    register = getattr(cbb.CodexBrandedBuilder, "_include_exported_leaf_members", None)
    assert register is not None
    register(str(tmp_path))
    assert '"ragon/names",' in manifest.read_text(encoding="utf-8")


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX packaging script")
@pytest.mark.parametrize("built", [True, False])
def test_posix_package_script_packs_ragon_name_when_built(tmp_path, built) -> None:
    folder = tmp_path / "bin"
    folder.mkdir()
    for binary in [*CLIENT_REQUIRED, *([NAME_BIN] if built else [])]:
        path = folder / binary
        path.write_text("#!/bin/sh\n", encoding="utf-8")
        path.chmod(0o755)
    subprocess.run(
        [
            "bash",
            str(ROOT / "scripts" / "package_ragon.sh"),
            TARGET,
            str(folder),
            str(tmp_path / "out"),
        ],
        check=True,
    )
    sums = (tmp_path / "out" / f"ragon-{TARGET}.sha256sums").read_text(encoding="utf-8")
    assert (f"{NAME_BIN}-{TARGET}.gz" in sums) == built
    assert (tmp_path / "out" / f"{NAME_BIN}-{TARGET}.gz").exists() == built


def test_windows_packager_requires_and_packs_ragon_name(tmp_path, monkeypatch) -> None:
    spec = importlib.util.spec_from_file_location(
        "package_ragon", ROOT / ".github" / "scripts" / "package_ragon.py"
    )
    assert spec and spec.loader
    package = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(package)
    win_target = "x86_64-pc-windows-msvc"
    folder = tmp_path / "bin"
    folder.mkdir()
    programs = (
        "ragon-primary-watchdog",
        "ragon-telemetry-export",
        "ragon-automation-run-one",
        "ragon-profile",
    )
    for binary in (*CLIENT_REQUIRED, *programs):
        (folder / f"{binary}.exe").write_text(binary, encoding="utf-8")
    monkeypatch.setattr(package, "IS_WINDOWS", True)
    monkeypatch.setattr(package, "EXE_SUFFIX", ".exe")
    monkeypatch.setattr(
        package.CodexBrandedBuilder, "host_target", classmethod(lambda cls: win_target)
    )
    ragon_exe = str(folder / "ragon.exe")
    monkeypatch.setattr(
        package.CodexBrandedBuilder, "executable_path", classmethod(lambda cls: ragon_exe)
    )
    monkeypatch.setattr(sys, "argv", ["package_ragon.py", str(tmp_path / "out")])
    with pytest.raises(SystemExit, match=NAME_BIN):
        package.main()
    (folder / f"{NAME_BIN}.exe").write_text(NAME_BIN, encoding="utf-8")
    package.main()
    sums = (tmp_path / "out" / f"ragon-{win_target}.sha256sums").read_text(encoding="utf-8")
    assert f"{NAME_BIN}-{win_target}.gz" in sums


def test_workflows_installers_updater_and_bundles_ship_ragon_name_off_path() -> None:
    release_build = (ROOT / ".github" / "workflows" / "release-build.yml").read_text(
        encoding="utf-8"
    )
    assert f'"$bin/{NAME_BIN}" > "dist/{NAME_BIN}-$target.gz"' in release_build
    summed = re.search(r'sha256sum ("ragon-\$target\.gz"[^>]*)>', release_build)
    assert summed and f'"{NAME_BIN}-$target.gz"' in summed.group(1)

    for rel in (
        Path(".github/workflows/build-clients.yml"),
        Path("scripts/macos/sign_binaries.sh"),
    ):
        text = (ROOT / rel).read_text(encoding="utf-8")
        listed = re.search(r"for name in (ragon codex-code-mode-host ragon-search [^;]*);", text)
        assert listed and NAME_BIN in listed.group(1).split(), str(rel)

    install_sh = (ROOT / "install.sh").read_text(encoding="utf-8")
    optional_sh = re.search(r'^OPTIONAL="([^"]*)"$', install_sh, re.M)
    assert optional_sh and NAME_BIN in optional_sh.group(1).split()
    unlinked = re.search(r'case "\$name" in ([a-z0-9|-]+)\) ;; \*\) link', install_sh)
    assert unlinked and NAME_BIN in unlinked.group(1).split("|")

    install_ps1 = (ROOT / "install.ps1").read_text(encoding="utf-8")
    optional_ps1 = re.search(r"^    \$Optional = @\((.*)\)$", install_ps1, re.M)
    assert optional_ps1 and f'"{NAME_BIN}"' in optional_ps1.group(1)

    update_rs = (ROOT / "ragon-rs" / "src" / "update.rs").read_text(encoding="utf-8")
    assert 'pub const NAME_COMMAND: &str = "ragon-name";' in update_rs
    linux_only = update_rs[: update_rs.index('os == "linux"')].rsplit("match name {", 1)[1]
    assert "NAME_COMMAND" not in linux_only
    unlinked_rs = update_rs[update_rs.index("pub fn linked_onto_path") :].split("}", 1)[0]
    assert "NAME_COMMAND" in unlinked_rs

    assert NAME_BIN in OPTIONAL_BINARIES
    assert NAME_BIN in SIBLING_BINARIES
