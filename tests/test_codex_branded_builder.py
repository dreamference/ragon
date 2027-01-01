"""The Ragon-branded Codex is built from a patched *copy* of the submodule, and is the only Codex the runner uses."""

import ast
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path
from typing import Final
from unittest.mock import patch

import pytest
from test_codex_test_runner import _long_snapshot, windows_without_long_paths

from dreamference.chat.desktop_installer import DesktopInstaller
from dreamference.runner import codex_branded_builder as builder_module
from dreamference.runner.codex_branded_builder import (
    CODEX_LOCKFILE,
    CODEX_LOCKFILE_COMMIT,
    CODEX_SUBMODULE_DIR,
    RAGON_CRATE_DIR,
    CodexBrandedBuilder,
)
from dreamference.runner.codex_installer import CodexInstaller


def _rustc_works() -> bool:
    """Whether the `rustc` first on PATH runs; asking never creates a `.rustup` in the real home.

    It can be a standalone compiler or a rustup proxy. A proxy without a toolchain home would create
    one, so it is then given an empty temporary one (and fails there).
    """
    if shutil.which("rustc") is None:
        return False
    home = Path(os.environ.get("RUSTUP_HOME") or Path.home() / ".rustup")
    with tempfile.TemporaryDirectory() as empty:
        env = dict(os.environ)
        if not home.is_dir():
            env.update(RUSTUP_HOME=empty, RUSTUP_AUTO_INSTALL="0")
        return subprocess.run(["rustc", "--version"], env=env, capture_output=True).returncode == 0


# These run at collection, before any test has its own home.
# A rustup proxy finds its toolchain under the real home, so a test that compiles is given this.
RUSTUP_HOME: str = os.environ.get("RUSTUP_HOME") or str(Path.home() / ".rustup")
RUSTC_WORKS = _rustc_works()
SUBMODULE_PRESENT = Path(CODEX_SUBMODULE_DIR, "codex-rs").is_dir()


def _write_python_standin(directory: Path, name: str, body: str) -> Path:
    """Writes a runnable cross-platform Python executable stand-in in `directory`."""
    lines = body.splitlines(keepends=True)
    if lines and lines[0].startswith("#!"):
        body = "".join(lines[1:])
    directory.mkdir(parents=True, exist_ok=True)
    if os.name == "nt":
        from pip._vendor.distlib.scripts import ScriptMaker

        with tempfile.TemporaryDirectory() as src_dir:
            Path(src_dir, name).write_text(f"#!python\n{body}", encoding="utf-8", newline="\n")
            maker = ScriptMaker(src_dir, str(directory))
            maker.clobber = True
            maker.executable = sys.executable
            return Path(maker.make(name)[0])
    path = directory / name
    path.write_text(f"#!{sys.executable}\n{body}", encoding="utf-8", newline="\n")
    path.chmod(0o755)
    return path


def test_the_patch_series_is_ordered_and_non_empty():
    names = [Path(p).name for p in CodexBrandedBuilder.patches()]
    assert names == sorted(names)
    assert any("brand" in name for name in names)


@pytest.mark.skipif(not SUBMODULE_PRESENT, reason="codex submodule not checked out")
def test_every_patch_applies_to_the_pinned_submodule_and_leaves_it_untouched(tmp_path):
    assert CodexBrandedBuilder.prepare_source(str(tmp_path / "src"))
    session = (
        tmp_path / "src" / "codex-rs" / "tui" / "src" / "history_cell" / "session.rs"
    ).read_text(encoding="utf-8")
    assert '"OpenAI Codex"' not in session and '"Ragon"' in session
    # The plugin catalog's section label is what "<label> unavailable." shows when the section fails.
    requests = (
        tmp_path / "src" / "codex-rs" / "tui" / "src" / "app" / "background_requests.rs"
    ).read_text(encoding="utf-8")
    assert '"vertical",\n            "Curated",' in requests
    # The launcher crate is copied in from ragon-rs/ and reached through one dependency line.
    assert (tmp_path / "src" / "codex-rs" / "ragon" / "src" / "lib.rs").is_file()
    # The automations runner's contract and real-P1 binding are exported beside `codex-rs/ragon`.
    assert (
        tmp_path / "src" / "codex-rs" / "contracts" / "ragon-rs-automations" / "v1" / "Cargo.toml"
    ).is_file()
    runner_cfg = (
        tmp_path / "src" / "codex-rs" / "ragon" / "automations-runner" / ".cargo" / "config.toml"
    ).read_text(encoding="utf-8")
    assert 'AGREED_INTERFACE = "ragon-rs-automations@1"' in runner_cfg
    assert 'AGREED_INTERFACE_IMPL = "real"' in runner_cfg
    assert (tmp_path / "src" / "codex-rs" / "ragon" / "automations-runner" / "Cargo.lock").is_file()
    cli_cfg = (
        tmp_path / "src" / "codex-rs" / "ragon" / "automations-cli" / ".cargo" / "config.toml"
    ).read_text(encoding="utf-8")
    assert 'AGREED_INTERFACE = "ragon-rs-automations@1"' in cli_cfg
    assert 'AGREED_INTERFACE_IMPL = "real"' in cli_cfg
    assert (tmp_path / "src" / "codex-rs" / "ragon" / "automations-cli" / "Cargo.lock").is_file()
    cli_manifest = (tmp_path / "src" / "codex-rs" / "cli" / "Cargo.toml").read_text(
        encoding="utf-8"
    )
    assert 'ragon-launcher = { path = "../ragon" }' in cli_manifest
    cli_main = (tmp_path / "src" / "codex-rs" / "cli" / "src" / "main.rs").read_text(
        encoding="utf-8"
    )
    assert "ragon_launcher::parse::<MultitoolCli>().await?" in cli_main
    # The exit summary's "To continue this session, run: codex resume <id>" names ragon (found by a
    # capture of a session's end); `codex/` itself is never changed.
    assert (
        'println!("{}", line.replace("codex resume", "ragon resume")'
        '.replace("codex --remote", "ragon --remote").replace("codex agents", "ragon agents"));'
    ) in cli_main
    assert 'println!("{line}");\n        }\n    }\n    if is_fatal' not in cli_main
    # The launcher says whom the --remote dial trusts: the primary under its own id, any other server
    # by CODEX_CA_CERTIFICATE beside the native roots; unset, it dials exactly as before (0044).
    client = tmp_path / "src" / "codex-rs" / "app-server-client"
    remote = (client / "src" / "remote.rs").read_text(encoding="utf-8")
    assert "ragon_launcher::remote_default::dial_tls(&websocket_url)?" in remote
    assert "/*disable_nagle*/ false,\n            connector," in remote
    assert "connect_async_with_config(" not in remote
    # Both Noise rendezvous dialers trust the same CA; unset, they dial as before (0052).
    exec_server = tmp_path / "src" / "codex-rs" / "exec-server" / "src"
    dialer = (exec_server / "client_transport.rs").read_text(encoding="utf-8")
    assert "maybe_build_rustls_client_config_with_custom_ca()" in dialer
    assert "new_with_tls_mode(&http_client_factory, tls_mode)" in dialer
    executor = (exec_server / "remote.rs").read_text(encoding="utf-8")
    assert "client_transport::rendezvous_tls_mode()" in executor
    assert "TungsteniteDefault" not in executor
    assert 'ragon-launcher = { path = "../ragon" }' in (client / "Cargo.toml").read_text(
        encoding="utf-8"
    )
    # The managed daemon's updater fetches the primary's install script (the gate named in
    # CODEX_APP_SERVER_LOGIN_ISSUER), which runs `ragon update`; never the vendor's, and with no
    # gate, or one reached over plain http beyond this machine's loopback (the daemon pipes the
    # script to /bin/sh), an empty URL no request can reach (0045, spec A9).
    daemon = tmp_path / "src" / "codex-rs" / "app-server-daemon" / "src" / "update_loop.rs"
    update_loop = daemon.read_text(encoding="utf-8")
    assert "chatgpt.com/codex/install" not in update_loop
    assert 'std::env::var("CODEX_APP_SERVER_LOGIN_ISSUER")' in update_loop
    assert 'format!("{gate}/ragon/v1/install.{ext}")' in update_loop
    assert 'gate.starts_with("https://") || is_loopback_http(gate)' in update_loop
    assert '"127.0.0.1" | "localhost" | "[::1]"' in update_loop
    assert 'gate.starts_with("http://")' not in update_loop
    assert "match http.get(&INSTALL_URL).await? {" in update_loop
    status = subprocess.run(
        ["git", "-C", CODEX_SUBMODULE_DIR, "status", "--porcelain"], capture_output=True, text=True
    )
    assert status.stdout == ""


@pytest.mark.skipif(not SUBMODULE_PRESENT, reason="codex submodule not checked out")
@pytest.mark.skipif(not RUSTC_WORKS, reason="needs a working rustc")
def test_the_daemons_install_url_refuses_an_issuer_without_transport_protection(
    tmp_path, monkeypatch
):
    # Attack (review 2026-11-30): the launcher names a plain-http gate in
    # CODEX_APP_SERVER_LOGIN_ISSUER, and the daemon pipes whatever that gate's install script says to
    # /bin/sh, so a script on the network path would run. The patched `install_url` and its own
    # unit test (the two Rust items pulled out of the exported source, no other crate needed) are
    # compiled and run: https and loopback are used, every other issuer gives "".
    if Path(RUSTUP_HOME).is_dir():
        monkeypatch.setenv("RUSTUP_HOME", RUSTUP_HOME)
    assert CodexBrandedBuilder.prepare_source(str(tmp_path / "src"))
    daemon = tmp_path / "src" / "codex-rs" / "app-server-daemon" / "src"
    update_loop = (daemon / "update_loop.rs").read_text(encoding="utf-8")
    start = update_loop.index("fn install_url")
    end = update_loop.index("\n}\n", update_loop.index("fn is_loopback_http")) + 3
    tests = (daemon / "update_loop_tests.rs").read_text(encoding="utf-8")
    unit = tests[tests.index("#[test]\nfn install_url") :]
    source = tmp_path / "install_url.rs"
    source.write_text(
        update_loop[start:end]
        + "\n#[cfg(test)]\nmod tests {\n    use super::install_url;\n    use std::assert_eq;\n"
        + unit
        + "}\n",
        encoding="utf-8",
    )
    binary = tmp_path / ("install_url_test" + builder_module.EXE_SUFFIX)
    build = subprocess.run(
        ["rustc", "--edition", "2024", "--test", str(source), "-o", str(binary)],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    assert build.returncode == 0, build.stderr[-2000:]
    run = subprocess.run([str(binary)], capture_output=True, text=True)
    assert run.returncode == 0, run.stdout[-2000:]
    assert "1 passed" in run.stdout


@pytest.fixture
def stand_in_codex(tmp_path, monkeypatch):
    """A stand-in submodule, patch and launcher crate; returns the folder of an unrelated repository."""

    def git(*args, cwd):
        subprocess.run(
            ["git", "-c", "user.name=test", "-c", "user.email=test@example.invalid", *args],
            cwd=cwd,
            check=True,
            capture_output=True,
        )

    submodule = tmp_path / "codex"
    (submodule / "codex-rs").mkdir(parents=True)
    (submodule / "codex-rs" / "main.rs").write_text("codex\n", newline="\n", encoding="utf-8")
    git("init", "-q", cwd=submodule)
    git("add", "-A", cwd=submodule)
    git("commit", "-q", "-m", "pin", cwd=submodule)
    commit = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=submodule, capture_output=True, text=True
    ).stdout.strip()
    patch_file = tmp_path / "0001-brand.patch"
    patch_file.write_text(
        "diff --git a/codex-rs/main.rs b/codex-rs/main.rs\n--- a/codex-rs/main.rs\n"
        "+++ b/codex-rs/main.rs\n@@ -1 +1 @@\n-codex\n+ragon\n",
        newline="\n",
        encoding="utf-8",
    )
    crate = tmp_path / "ragon-rs"
    crate.mkdir()
    outer = tmp_path / "outer"
    outer.mkdir()
    git("init", "-q", cwd=outer)
    monkeypatch.setattr(builder_module, "CODEX_SUBMODULE_DIR", str(submodule))
    monkeypatch.setattr(builder_module, "RAGON_CRATE_DIR", str(crate))
    monkeypatch.setattr(CodexBrandedBuilder, "source_commit", classmethod(lambda cls: commit))
    monkeypatch.setattr(CodexBrandedBuilder, "patches", classmethod(lambda cls: [str(patch_file)]))
    monkeypatch.setattr(
        CodexBrandedBuilder, "stamp_version", classmethod(lambda cls, manifest, version: True)
    )
    return outer


def test_the_patches_apply_to_an_export_inside_another_git_repository(stand_in_codex):
    # Run from a folder inside a repository, `git apply` resolves the patch's paths from that
    # repository's top and silently skips every hunk outside the folder: the export came out
    # unpatched and prepare_source still said it succeeded (found, exporting into a
    # worktree). Here the export is inside an unrelated repository.
    assert CodexBrandedBuilder.prepare_source(str(stand_in_codex / "export"))
    assert (stand_in_codex / "export" / "codex-rs" / "main.rs").read_text(
        encoding="utf-8"
    ) == "ragon\n"


def test_the_export_builds_from_the_committed_lockfile(stand_in_codex, tmp_path, monkeypatch):
    # Upstream's lock cannot pin the crates ragon-rs/ brings in, so without this copy every build
    # resolved them afresh from crates.io (found: 55 crates, pgp and mdns-sd among them).
    lockfile = tmp_path / "Cargo.lock"
    lockfile.write_text("# pinned\n", encoding="utf-8")
    monkeypatch.setattr(builder_module, "CODEX_LOCKFILE", str(lockfile))
    assert CodexBrandedBuilder.prepare_source(str(stand_in_codex / "export"))
    assert (stand_in_codex / "export" / "codex-rs" / "Cargo.lock").read_text(
        encoding="utf-8"
    ) == "# pinned\n"

    lockfile.unlink()
    with pytest.raises(FileNotFoundError):
        CodexBrandedBuilder.prepare_source(str(stand_in_codex / "export"))


@pytest.mark.parametrize("name", ["experimental", "stable"])
def test_a_protocol_snapshot_is_exported_and_keys_the_build(
    name, stand_in_codex, tmp_path, monkeypatch
):
    snapshot = tmp_path / f"app-server-exports-{name}.json.zst"
    snapshot.write_bytes(b"snapshot one")
    monkeypatch.setattr(builder_module, f"{name.upper()}_PROTOCOL_EXPORT", snapshot)
    first = CodexBrandedBuilder.build_key()

    snapshot.write_bytes(b"snapshot two")
    assert CodexBrandedBuilder.build_key() != first
    export = stand_in_codex / "export"
    assert CodexBrandedBuilder.prepare_source(str(export))
    embedded = export / "codex-rs/app-server-protocol/schema/precomputed" / snapshot.name
    assert embedded.read_bytes() == b"snapshot two"


def test_codex_branded_builder_prepare_source_raises_when_archive_has_no_stdout(
    tmp_path, monkeypatch
):
    """prepare_source raises a RuntimeError when git archive has no stdout pipe."""

    class _NoStdoutPopen:
        """A Popen stand-in whose stdout is None (the guard at line 454)."""

        def __init__(self, *args, **kwargs):
            self.stdout = None

        def wait(self):
            return 0

        def close(self):
            pass

    monkeypatch.setattr(builder_module.subprocess, "Popen", _NoStdoutPopen)
    monkeypatch.setattr(CodexBrandedBuilder, "source_commit", classmethod(lambda cls: "a" * 40))
    monkeypatch.setattr(builder_module, "CODEX_SUBMODULE_DIR", str(tmp_path))

    with pytest.raises(RuntimeError, match="has no stdout"):
        CodexBrandedBuilder.prepare_source(str(tmp_path / "export"))


def _locked_names(lock_path):
    return {
        package["name"]
        for package in tomllib.loads(Path(lock_path).read_text(encoding="utf-8"))["package"]
    }


def _third_party_dependencies(manifest):
    """Yields the name of every dependency of a ragon-rs manifest that comes from a registry."""
    data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    kinds = ("dependencies", "build-dependencies", "dev-dependencies")
    tables = [
        table.get(kind, {}) for table in [data, *data.get("target", {}).values()] for kind in kinds
    ]
    for name, spec in (item for table in tables for item in table.items()):
        if not isinstance(spec, dict):
            yield name
        elif "path" not in spec and not spec.get("workspace"):
            yield spec.get("package", name)


def test_shipped_launcher_code_uses_no_codex_crate_that_only_its_tests_depend_on():
    """A crate under dev-dependencies compiles in the tests and is unknown to the shipped library."""
    crate = Path(RAGON_CRATE_DIR)
    data = tomllib.loads((crate / "Cargo.toml").read_text(encoding="utf-8"))
    tables = [data, *data.get("target", {}).values()]
    shipped = {name.replace("-", "_") for table in tables for name in table.get("dependencies", {})}
    test_only = {
        name.replace("-", "_") for table in tables for name in table.get("dev-dependencies", {})
    } - shipped
    texts = {path: path.read_text(encoding="utf-8") for path in (crate / "src").rglob("*.rs")}
    test_modules = {
        name
        for text in texts.values()
        for name in re.findall(r"#\[cfg\(test\)\]\s*(?:pub(?:\(crate\))? )?mod (\w+);", text)
    }
    tests_start = re.compile(
        r"^#\[cfg\((?:test|all\(test\b.*)\)\]\n(?:#\[.*\]\n)*mod \w+ \{", flags=re.M
    )
    used = {}
    for path, text in texts.items():
        if test_modules & {path.stem, *path.relative_to(crate / "src").parts[:-1]}:
            continue
        code = tests_start.split(text)[0]
        code = re.sub(r"//.*", "", code)
        for name in re.findall(r"\b(codex_\w+)::", code):
            if name in test_only:
                used.setdefault(name, set()).add(path.name)
    assert not used


def test_all_launcher_test_binaries_use_the_private_home_harness():
    crate = Path(RAGON_CRATE_DIR)
    integration = crate / "tests"
    targets = [crate / "src/lib.rs", *integration.glob("*.rs"), *integration.glob("*/main.rs")]
    # Proofs on the built ragon, which the environment names. The macro would drop that name and turn them
    # into skips, and two of them are also compiled alone with rustc (scripts/qa/post_build_*.sh), without the
    # macro crate. Each gives ragon a home of its own instead.
    own_home = {
        integration / "no_codex_signin.rs": '.env("HOME", &home)',
        integration / "airgapped_sandbox_network.rs": '.env("HOME", &home)',
        integration / "code_index_session.rs": '.env("HOME", &home)',
        integration / "sandbox_workspace_write.rs": '.env("HOME", user_home)',
    }
    for proof, sets_home in own_home.items():
        text = proof.read_text(encoding="utf-8")
        assert sets_home in text and "env::var" in text and "RAGON_" in text, proof
    for target in targets:
        if target in own_home:
            continue
        assert "extern crate ragon_test_home_macros;" in target.read_text(encoding="utf-8"), target
    for folder in (crate / "src", integration):
        for source in folder.rglob("*.rs"):
            assert "#[tokio::test" not in source.read_text(encoding="utf-8"), (
                f"{source}: use #[test] on async tests to run them in a private home"
            )


def test_the_lockfile_pins_every_third_party_crate_of_ragon_rs():
    # Cargo builds without --locked, so a crate the lock does not name is resolved to whatever is
    # newest on crates.io that day. A new dependency in ragon-rs/ means refreshing the lock.
    locked = _locked_names(CODEX_LOCKFILE)
    unpinned = set()
    for manifest in Path(RAGON_CRATE_DIR).rglob("Cargo.toml"):
        if "target" not in manifest.parts:
            unpinned |= {
                f"{name} ({manifest.relative_to(RAGON_CRATE_DIR)})"
                for name in _third_party_dependencies(manifest)
                if name not in locked
            }
    assert not unpinned, (
        f"refresh codex-patches/Cargo.lock (docs/dev/codex-build.md): {sorted(unpinned)}"
    )


def test_every_dependency_in_the_lockfile_names_one_locked_package():
    # Cargo writes a bare name only while the lock holds that crate once, and "name version"
    # otherwise. A hand-added second version leaves the bare names pointing at either, which is
    # how a second libsqlite3-sys broke resolution of the 0.9.3 build: regenerate the lock instead.
    packages = tomllib.loads(Path(CODEX_LOCKFILE).read_text(encoding="utf-8"))["package"]
    versions = {}
    for package in packages:
        versions.setdefault(package["name"], set()).add(package["version"])
    broken = set()
    for package in packages:
        for dependency in package.get("dependencies", []):
            name, *rest = dependency.split(" ")
            locked = versions.get(name, set())
            if (rest and rest[0] not in locked) or (not rest and len(locked) != 1):
                broken.add(f"{package['name']} {package['version']} -> {dependency}")
    assert not broken, sorted(broken)


def test_the_lockfile_was_made_for_the_pinned_codex():
    # A submodule bump keeps the lock's old upstream pins until the lock is refreshed with it.
    listed = subprocess.run(
        ["git", "-C", builder_module.REPO_ROOT, "ls-files", "-s", "codex"],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    if listed.returncode != 0 or not listed.stdout:
        pytest.skip("not a git checkout")
    assert listed.stdout.split()[1] == CODEX_LOCKFILE_COMMIT, (
        "refresh codex-patches/Cargo.lock with the bump"
    )


def test_the_lockfile_fetches_only_from_crates_io_and_pinned_git():
    for package in tomllib.loads(Path(CODEX_LOCKFILE).read_text(encoding="utf-8"))["package"]:
        source = package.get("source", "registry+https://github.com/rust-lang/crates.io-index")
        assert source.startswith(
            ("registry+https://github.com/rust-lang/crates.io-index", "git+https://")
        ), package


@pytest.mark.skipif(not SUBMODULE_PRESENT, reason="codex submodule not checked out")
def test_the_lockfile_keeps_every_crate_upstream_pins():
    upstream = subprocess.run(
        ["git", "-C", CODEX_SUBMODULE_DIR, "show", f"{CODEX_LOCKFILE_COMMIT}:codex-rs/Cargo.lock"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    ).stdout
    third_party = {
        package["name"] for package in tomllib.loads(upstream)["package"] if package.get("source")
    }
    assert third_party <= _locked_names(CODEX_LOCKFILE)


def test_the_codex_submodule_is_committed_as_a_submodule():
    # A worktree whose codex/ was replaced by a symlink to another checkout's committed that symlink
    # once: the Windows build then found no codex/.github/actions and the
    # release run failed. The index must hold codex as a submodule (mode 160000), never a link.
    listed = subprocess.run(
        ["git", "-C", builder_module.REPO_ROOT, "ls-files", "-s", "codex"],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    if listed.returncode != 0 or not listed.stdout:
        pytest.skip("not a git checkout")
    assert listed.stdout.split()[0] == "160000", listed.stdout


def test_the_crates_that_embed_the_app_server_raise_the_layout_depth():
    # The app server's request futures nest one level past rustc's default of 128, so a release build
    # of codex-app-server-client's tests and of the codex-exec program stopped with "queries overflow
    # the depth limit" (dreamference/ragon-tracker#2770). The attribute counts per crate root.
    patch_file = Path(builder_module.CODEX_PATCH_DIR) / "0073-app-server-layout-depth.patch"
    text = patch_file.read_text(encoding="utf-8")
    for part, root in zip(
        text.split("diff --git ")[1:],
        ("app-server-client/src/lib.rs", "exec/src/main.rs"),
        strict=True,
    ):
        assert f"+++ b/codex-rs/{root}" in part.splitlines()
        assert '+#![recursion_limit = "256"]' in part.splitlines()


MAX_CODEX_PATCH_COUNT: Final[int] = 97
PATCH_COUNT_APPROVALS: Final[tuple[tuple[int, str, str], ...]] = ()
PATCH_ARTIFACTS: Final[frozenset[str]] = frozenset(
    {
        "Cargo.lock",
        "app-server-exports-experimental.json.zst",
        "app-server-exports-stable.json.zst",
    }
)


def _patch_history(repo: Path, *args: str) -> str:
    result = subprocess.run(
        ["git", "-C", str(repo), *args],
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 0, (
        f"patch count baseline unavailable ({' '.join(args)}): {result.stderr.strip()}"
    )
    return result.stdout


def _patch_approval_records(source: str) -> set[tuple[int, str, str]]:
    for statement in ast.parse(source).body:
        if (
            isinstance(statement, ast.AnnAssign)
            and isinstance(statement.target, ast.Name)
            and statement.target.id == "PATCH_COUNT_APPROVALS"
            and statement.value is not None
        ):
            return set(ast.literal_eval(statement.value))
    return set()


def _has_new_approval(
    count: int,
    approvals: set[tuple[int, str, str]],
    old_approvals: set[tuple[int, str, str]],
) -> bool:
    return any(
        approved == count
        and re.fullmatch(r"#[1-9][0-9]*", issue)
        and re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", date)
        for approved, issue, date in approvals - old_approvals
    )


def _check_patch_growth(
    current: set[str],
    baseline: set[str],
    approvals: set[tuple[int, str, str]],
    old_approvals: set[tuple[int, str, str]],
) -> None:
    if len(current) <= len(baseline):
        return
    assert _has_new_approval(len(current), approvals, old_approvals), (
        f"patch count {len(current)} exceeds baseline {len(baseline)} without a new owner approval. "
        f"Added files: {', '.join(sorted(current - baseline))}"
    )


def _patch_names(repo: Path, commit: str) -> set[str]:
    names = _patch_history(repo, "ls-tree", "-z", "--name-only", f"{commit}:codex-patches")
    return {name for name in names.split("\0") if name.endswith(".patch")}


def _check_patch_line(repo: Path, current: set[str]) -> None:
    """Judge the count against the last state of this line that kept the rule, so no base ref is needed.

    The walk starts at the parent of the commit that brought the record. A raise without its own
    approval never becomes the baseline. A shallow checkout has no such history and fails.
    """
    shallow = _patch_history(repo, "rev-parse", "--is-shallow-repository").strip()
    assert shallow == "false", (
        "patch count baseline unavailable: this checkout is shallow. "
        "Run `git fetch --unshallow`, or name the base commit in RAGON_PATCH_BASE_REF"
    )
    record = "tests/test_codex_branded_builder.py"
    log = ("log", "--first-parent", "-m", "--reverse", "--format=%H")
    recorded = _patch_history(repo, *log, "-G^MAX_CODEX_PATCH_COUNT: ", "HEAD", "--", record)
    commits: list[str] = []
    start = "HEAD"
    if recorded:
        first = recorded.split()[0]
        later = _patch_history(repo, *log, f"{first}..HEAD", "--", record, "codex-patches")
        commits = [first, *later.split()]
        # The line's own first parent, or the commit itself when the repository starts there.
        start = _patch_history(repo, "rev-list", "--parents", "-n", "1", first).split()[:2][-1]
    baseline = _patch_names(repo, start)
    old_approvals: set[tuple[int, str, str]] = set()
    for commit in commits:
        names = _patch_names(repo, commit)
        approvals = _patch_approval_records(_patch_history(repo, "show", f"{commit}:{record}"))
        if len(names) <= len(baseline) or _has_new_approval(len(names), approvals, old_approvals):
            baseline = names
            old_approvals |= approvals
    _check_patch_growth(current, baseline, set(PATCH_COUNT_APPROVALS), old_approvals)


def _base_patch_approvals(repo: Path, ancestor: str) -> set[tuple[int, str, str]]:
    shallow = _patch_history(repo, "rev-parse", "--is-shallow-repository").strip()
    assert shallow == "false", (
        "patch count baseline unavailable: this checkout is shallow. Run `git fetch --unshallow`"
    )
    record = "tests/test_codex_branded_builder.py"
    approvals = _patch_approval_records(_patch_history(repo, "show", f"{ancestor}:{record}"))
    # A row removed from the accepted line is still an old approval.
    history = _patch_history(
        repo,
        "log",
        "--first-parent",
        "-m",
        "--diff-filter=AM",
        "--format=%H",
        ancestor,
        "--",
        record,
    )
    for commit in history.split():
        approvals |= _patch_approval_records(_patch_history(repo, "show", f"{commit}:{record}"))
    return approvals


def _check_patch_directory(patch_dir: Path) -> None:
    current = set()
    for entry in patch_dir.iterdir():
        assert entry.is_file() and not entry.is_symlink(), f"unexpected file: {entry.name}"
        if entry.name in PATCH_ARTIFACTS:
            continue
        assert re.fullmatch(r"[0-9]{4}-[a-z0-9][a-z0-9-]*\.patch", entry.name), (
            f"unexpected file: {entry.name}"
        )
        current.add(entry.name)
    assert len(current) == MAX_CODEX_PATCH_COUNT, (
        f"patch count is {len(current)}; MAX_CODEX_PATCH_COUNT must be {len(current)} "
        f"(currently {MAX_CODEX_PATCH_COUNT})"
    )

    repo = patch_dir.parent
    if not (repo / ".git").exists():
        return
    ref = os.environ.get("RAGON_PATCH_BASE_REF", "")
    if not ref.strip("0"):
        _check_patch_line(repo, current)
        return
    base = _patch_history(
        repo, "rev-parse", "--verify", "--end-of-options", f"{ref}^{{commit}}"
    ).strip()
    ancestor = _patch_history(repo, "merge-base", "HEAD", base).strip()
    baseline = _patch_names(repo, ancestor)
    if len(current) > len(baseline):
        _check_patch_growth(
            current, baseline, set(PATCH_COUNT_APPROVALS), _base_patch_approvals(repo, ancestor)
        )


def test_the_patch_count_equals_the_record():
    _check_patch_directory(Path(builder_module.CODEX_PATCH_DIR))


@pytest.mark.parametrize(
    ("approvals", "old_approvals", "allowed"),
    [
        (set(), set(), False),
        ({(2, "#1", "2026-12-29")}, set(), True),
        ({(2, "#1", "2026-12-29")}, {(2, "#1", "2026-12-29")}, False),
        ({(3, "#1", "2026-12-29")}, set(), False),
        ({(2, "ordinary review", "2026-12-29")}, set(), False),
    ],
)
def test_a_raise_needs_a_new_approval_line(approvals, old_approvals, allowed):
    baseline = {"0001-one.patch"}
    current = baseline | {"0002-two.patch"}
    if allowed:
        _check_patch_growth(current, baseline, approvals, old_approvals)
    else:
        with pytest.raises(AssertionError, match=r"0002-two\.patch"):
            _check_patch_growth(current, baseline, approvals, old_approvals)


@pytest.mark.parametrize(
    "filename", ["9900-count-probe.patch", "notes.diff", "extra.patch", "README"]
)
def test_codex_patches_rejects_unexpected_files(tmp_path, monkeypatch, filename):
    patch_dir = tmp_path / "codex-patches"
    shutil.copytree(builder_module.CODEX_PATCH_DIR, patch_dir)
    (patch_dir / filename).write_text("extra\n", encoding="utf-8")
    monkeypatch.setattr(builder_module, "CODEX_PATCH_DIR", str(patch_dir))

    with pytest.raises(AssertionError, match=r"patch count|unexpected file"):
        test_the_patches_stay_small()


def _commit_patch_record(repo, patches, constant, approvals):
    shutil.rmtree(repo / "codex-patches", ignore_errors=True)
    (repo / "codex-patches").mkdir(parents=True)
    for number in range(1, patches + 1):
        (repo / "codex-patches" / f"{number:04}-probe.patch").write_text("x\n", encoding="utf-8")
    (repo / "tests").mkdir(exist_ok=True)
    record = (
        ""
        if constant is None
        else f"MAX_CODEX_PATCH_COUNT: Final[int] = {constant}\n"
        f"PATCH_COUNT_APPROVALS: Final[tuple[tuple[int, str, str], ...]] = {approvals!r}\n"
    )
    (repo / "tests" / "test_codex_branded_builder.py").write_text(record, encoding="utf-8")
    _probe_git(repo, "add", "-A")
    _probe_git(repo, "commit", "-q", "-m", "probe")


def _probe_git(repo, *args):
    identity = ("-c", "user.name=probe", "-c", "user.email=probe@example.invalid")
    subprocess.run(
        ["git", "-C", str(repo), *identity, "-c", "commit.gpgsign=false", *args],
        check=True,
        capture_output=True,
    )


def _patch_record_repo(tmp_path, monkeypatch, steps):
    """Commit each (patches, constant, approvals) and make the last one the running record; no remote, no base.

    A constant of None is a commit from before the record existed.
    """
    repo = tmp_path / "line"
    repo.mkdir()
    _probe_git(repo, "init", "-q", "-b", "line")
    for step in steps:
        _commit_patch_record(repo, *step)
    monkeypatch.delenv("RAGON_PATCH_BASE_REF", raising=False)
    monkeypatch.setattr(sys.modules[__name__], "MAX_CODEX_PATCH_COUNT", steps[-1][1])
    monkeypatch.setattr(sys.modules[__name__], "PATCH_COUNT_APPROVALS", steps[-1][2])
    return repo


APPROVED_THREE: Final[tuple[tuple[int, str, str], ...]] = ((3, "#1", "2026-12-29"),)
APPROVED_FOUR: Final[tuple[tuple[int, str, str], ...]] = ((4, "#1", "2026-12-29"),)


@pytest.mark.parametrize(
    "steps",
    [
        pytest.param([(2, 2, ())], id="unchanged"),
        pytest.param([(3, 3, ()), (2, 2, ())], id="a fall"),
        pytest.param([(2, 2, ()), (3, 3, APPROVED_THREE)], id="an approved raise"),
        pytest.param(
            [(1, 1, ()), (3, 3, APPROVED_THREE), (2, 2, APPROVED_THREE)],
            id="a fall after an approved raise",
        ),
        pytest.param(
            [(2, 2, ()), (3, 3, ()), (3, 3, APPROVED_THREE)], id="approved after the raise"
        ),
        pytest.param([(2, None, ()), (2, 2, ())], id="the record is new"),
    ],
)
def test_the_patch_count_needs_no_base_ref(tmp_path, monkeypatch, steps):
    repo = _patch_record_repo(tmp_path, monkeypatch, steps)
    _check_patch_directory(repo / "codex-patches")


@pytest.mark.parametrize(
    "steps",
    [
        pytest.param([(2, 2, ()), (3, 3, ())], id="patch and record together"),
        pytest.param([(2, 2, ()), (3, 2, ()), (3, 3, ())], id="patch first, record later"),
        pytest.param([(3, 3, ()), (2, 2, ()), (3, 3, ())], id="a freed slot taken again"),
        pytest.param([(2, 2, ()), (4, 4, ()), (3, 3, ())], id="a raise partly taken back"),
        pytest.param(
            [(2, 2, ()), (3, 3, APPROVED_THREE), (2, 2, APPROVED_THREE), (3, 3, APPROVED_THREE)],
            id="an approval used twice",
        ),
        pytest.param(
            [(2, 2, ()), (2, 2, APPROVED_THREE), (3, 3, APPROVED_THREE)],
            id="an approval the baseline already had",
        ),
        pytest.param(
            [(2, 2, APPROVED_THREE), (2, 2, ()), (3, 3, APPROVED_THREE)],
            id="an old approval taken out and put back",
        ),
        pytest.param(
            [(2, 2, ()), (4, 4, ()), (3, 3, APPROVED_FOUR)], id="an approval for another count"
        ),
        pytest.param([(2, None, ()), (3, 3, ())], id="a raise hidden in the first record"),
    ],
)
def test_a_raise_is_refused_without_a_base_ref(tmp_path, monkeypatch, steps):
    repo = _patch_record_repo(tmp_path, monkeypatch, steps)
    with pytest.raises(AssertionError, match="without a new owner approval"):
        _check_patch_directory(repo / "codex-patches")


def test_a_raise_that_a_merge_brings_is_refused_without_a_base_ref(tmp_path, monkeypatch):
    repo = _patch_record_repo(tmp_path, monkeypatch, [(2, 2, ())])
    _probe_git(repo, "checkout", "-q", "-b", "side")
    _commit_patch_record(repo, 3, 3, ())
    _probe_git(repo, "checkout", "-q", "line")
    _probe_git(repo, "merge", "-q", "--no-ff", "-m", "probe", "side")
    monkeypatch.setattr(sys.modules[__name__], "MAX_CODEX_PATCH_COUNT", 3)
    with pytest.raises(AssertionError, match="without a new owner approval"):
        _check_patch_directory(repo / "codex-patches")


@pytest.mark.parametrize(
    "steps",
    [
        pytest.param([(2, 2, ()), (3, 3, ())], id="a raise it cannot see"),
        pytest.param([(3, 3, ()), (2, 2, ())], id="a fall"),
    ],
)
def test_a_shallow_checkout_without_a_base_ref_fails(tmp_path, monkeypatch, steps):
    repo = _patch_record_repo(tmp_path, monkeypatch, steps)
    _probe_git(tmp_path, "clone", "-q", "--depth", "1", repo.as_uri(), "shallow")
    with pytest.raises(AssertionError, match=r"baseline unavailable.*shallow"):
        _check_patch_directory(tmp_path / "shallow" / "codex-patches")


def test_a_base_ref_that_cannot_be_read_still_fails(tmp_path, monkeypatch):
    repo = _patch_record_repo(tmp_path, monkeypatch, [(2, 2, ())])
    monkeypatch.setenv("RAGON_PATCH_BASE_REF", "origin/absent")
    with pytest.raises(AssertionError, match=r"baseline unavailable.*origin/absent"):
        _check_patch_directory(repo / "codex-patches")


def test_a_base_ref_does_not_make_a_retired_approval_new(tmp_path, monkeypatch):
    repo = _patch_record_repo(
        tmp_path,
        monkeypatch,
        [(2, 2, ()), (3, 3, APPROVED_THREE), (2, 2, ()), (3, 3, APPROVED_THREE)],
    )
    monkeypatch.setenv("RAGON_PATCH_BASE_REF", "HEAD^")
    with pytest.raises(AssertionError, match="without a new owner approval"):
        _check_patch_directory(repo / "codex-patches")


def _checked_patch_sizes() -> dict[str, int]:
    _check_patch_directory(Path(builder_module.CODEX_PATCH_DIR))
    return {Path(p).name: Path(p).stat().st_size for p in CodexBrandedBuilder.patches()}


def test_the_patches_stay_small():
    # Anything bigger than a hook or a one-line string belongs in ragon-rs/, which Cargo compiles
    # into the same binary; the patches are only the places Codex has to call it or say "Ragon".
    # (The prompt rename used to be a ~390 KB patch to models.json; it is now rebrand() in Rust.)
    # Each hide/disable hook costs ~550 bytes, mostly diff headers, so the cap allows a few more of
    # those; it exists to catch a return to whole-file patches, not to count one-line hooks. Raised
    # from 20,000, explicitly and only by what was needed, for the product-name hooks
    # in 0001 (slash-command descriptions, the Full Access warning, `exec`'s reply label). Raised to
    # 25,000 for 0017's cave-mode hooks (~3 KB: `/cavemode` in five places, and the
    # extension's registration in the app server and in `debug prompt-input`); the series was 21,807
    # bytes before it. Raised to 27,500 for 0018's `/night` hooks (2,133 bytes: the
    # variant, its description, two capability lists and three dispatch arms); the series was
    # 24,800 bytes before it and is 26,933 after. Raised to 31,500 for 0019's
    # `/airgapped` hooks (4,242 bytes: the slash command in seven places, two World State
    # registrations, and the sandbox helper's dependency and three-line hook); 31,175 after. Raised
    # to 32,500 for 0020's two one-line hooks in core (1,250 bytes: MCP tools sent to
    # the model as plain functions, and a call mapped back to its server), without which no MCP
    # tool reaches the local model at all; 32,425 after. Raised to 33,750 for 0019's
    # Full Access hooks (1,261 bytes: the Full Access row disabled at `on` in both permission
    # pickers, and `/airgapped` told whether the session runs in Full Access); 33,686 after.
    # Once the user approved a ceiling of 37,500 for two planned patches, the context
    # budget's masking hook (~0.9 KB) and RAGON_APPS' `/apps` hooks (~2.4 KB). The cap is still
    # raised here only when each lands, by its size as written, with a line saying so. Raised to
    # 34,750 for 0021's observation masking (1,011 bytes: one dependency line, and four lines at the
    # end of `for_prompt_annotated` that read the size auto-compaction uses and hand it with the
    # items to the leaf crate ragon-rs/masking); 34,697 after. Raised to 36,250 for
    # 0022's `/apps` hooks (1,371 bytes: the TUI's gate also opens when Ragon offers apps, and the
    # app server answers `app/list` with Ragon's rows before any directory request); 36,068 after.
    # Once the user approved a ceiling of 38,500 for the Desktop Work window's hook. Raised
    # to 37,500 for 0023's air-gap check in the app server (1,220 bytes: a dependency
    # line, and a validator on the config's permission constraint that refuses Full Access at `on`
    # for every client of the app server); 37,288 after. Raised to 41,000 for 0025's
    # `/node` hooks (3,382 bytes: the variant, its description, two capability lists, two dispatch
    # arms sending an app event, and the event's arm, which suspends the TUI with `with_restored` and
    # runs ragon-admin node in the terminal); approved by the user up to ~41 KB for
    # /node; 40,693 after.
    # Once the user also approved a ceiling of 39,500 for Windows' `/airgapped on`: 0024
    # (2,042 bytes: a dependency line, a helper that clears a command's network when its session is
    # sealed, and the two elevated Windows sandbox entry points calling it, so the command runs as
    # the offline account) made 39,330 on its own.
    # Raised to 43,000 when 0024 and 0025 were merged together: each approval was
    # given with the other absent, and the two together make 42,741. Not raised when
    # 0020 grew by 217 bytes (the request hook also takes the request's input, and one line turns each
    # output item back) so Code Mode's `exec` is offered as a function on SGLang; 42,958 after.
    # Raised to 45,000, once, by the owner, to cover three changes together: drop-first
    # compaction (0026, 1,039 bytes: a method on the history that hands its items and size to
    # ragon-rs/masking's `drop_first`, and three lines at the top of `run_auto_compact` that skip the
    # summary when the drop was enough; 43,997 after), the sandbox fix and the coming compaction
    # cache patch.
    # Not raised for 0027 (675 bytes,: the request hook also gets the thread id and whether
    # the request is a compaction, so a compaction offers the turn's tools and hits the prefix cache;
    # logic in ragon-rs/tools/src/compaction.rs), the cache patch the cap allowed for; 44,672 after.
    # Not raised for /import: two lines in 0012's hunk hide it (163 bytes; a patch of
    # its own would have cost ~550 and crossed the cap), since its plugin step clones a marketplace
    # hosted on GitHub, which the egress audit does not cover; 44,835 after.
    # Not raised for the exit summary's resume line: one hunk in 0001's
    # cli/src/main.rs (`codex resume` -> `ragon resume` where the lines are printed), paid for by
    # dropping two of 0001's optional hunk-header section names; 44,952 after.
    # Raised to 46,849 for 0028's `/adapter` hook (1,849 bytes: the variant, its
    # description, two capability lists, the queue-drain list and two dispatch arms that print the
    # handler's lines and send its model as `AppEvent::UpdateModel`; the handler is in
    # ragon-rs/src/adapter.rs, and the hunk headers carry no section names); the series was 44,952
    # bytes before it and is 46,801 after.
    # Raised to 55,000 by the owner, on top of that series, for the sandbox's
    # host sockets, the vendor names in the TUI and ragon-claude's five TUI hooks (about 3.8 KB).
    # The first: 0019's sandbox hunk denied the host's control sockets for every managed profile
    # (`ragon_airgapped::host_sockets`, 377 bytes), after a sandboxed command ran `docker restart` on
    # the host; 47,178 after. Now only at /airgapped on (`host_sockets_at`).
    # The compatibility mode's five TUI hooks, 0029-compat-hooks (3,464 bytes; 50,642 after), each
    # one call into ragon-rs/src/compat_keys.rs that answers "Codex's own behaviour" outside the mode:
    # Enter in the composer (a draft ending in `\` gets a newline; Claude Code's command names run
    # Codex's command or are answered), Ctrl+C / Ctrl+D asking for a second press (three uses of
    # DOUBLE_PRESS_QUIT_SHORTCUT_ENABLED), `[` and `v` in the transcript overlay (the conversation into
    # the session's history, or $EDITOR through Tui::with_restored), and Shift+Tab (BackTab) as the approval-
    # mode shortcut.
    # Raised to 58,000 by the owner, for the vendor names (6,881 bytes; 57,523 after):
    # /apps in the slash-command popup (upstream's popup drops it whatever the connectors gate says)
    # and the status card's account line in 0001, and 0030-neutral-vendor-names, which rewords every
    # user-reachable "ChatGPT" and "OpenAI" string the patches had left (the app page, the plugin
    # install rows, the plugin catalog's "OpenAI Curated", the remote catalogs' sign-in hints, the
    # model menu's base-URL warning) and the /hooks screen's "Right before Codex ends its turn".
    # Not raised for 0031-read-only-network (1,004 bytes: a dependency line and one
    # line in SandboxManager::transform giving the read-only sandbox the network below
    # /airgapped on): the series' 59 `index` lines, which `git apply` does not need, were dropped
    # to make room (1,770 bytes); 56,757 after.
    # Raised to 60,000 with the owner's approval, for the Windows fixes W1/W2/W9
    # (0032 guard fails closed, 0033 sandbox window station, 0034 doctor on Windows); 59,496 after.
    # Raised to 64,000 by the owner: headroom for Windows and compat fixes; 59,496 then.
    # Not raised for 0035 (640 bytes: the code-mode host found beside the resolved
    # executable); 60,136 after. Down the same day when cave mode was removed: 0017 (2,834 bytes)
    # deleted and 0018, 0019, 0025 and 0028 re-cut; 57,571 after. Not raised for 0036 (554 bytes:
    # the trust evaluation agent in the macOS network policy); 62,774 after.
    # Raised to 76,000 by the owner for 0040 (login issuer) and 0041 (multi-entry auth.json); 74,901 after.
    # Raised to 82,000 for 0039 (account slash commands and the Account status item, 5,333 bytes); 81,298 after.
    # Raised to 115,500 for 0042 (the account/ragon/signIn request and its handler, 33,677 bytes,
    # 25,000 of them the regenerated app-server schema; the binary .zst exports stay out); 114,975 after.
    # Raised to 116,500 for 0043 (Ragon Digest inside Ragon, 1,071 bytes: one call on each command
    # output into the leaf crate ragon-rs/digest, off unless the launcher switches it on); 116,046 after.
    # Raised to 116,700 for the release's own number in the version lines (601 bytes in 0001 and 0034:
    # a four-part release such as 0.9.8.1 is stamped 0.9.8+1 for Cargo); 116,647 after.
    # Raised to 118,300 for 0044 (the --remote dial also trusts CODEX_CA_CERTIFICATE, 1,542 bytes);
    # 118,189 after.
    # Raised to 119,700 for 0045 (the daemon's updater fetches the primary's install script, 1,396
    # bytes); 119,636 after.
    # Raised to 122,900 for 0045's https-or-loopback rule and its unit test (3,149 bytes more);
    # 122,785 after. Raised to 125,300 for 0046 (a loopback http address is a valid backend origin
    # for the account read and the request routing, 2,416 bytes); 125,201 after.
    # Raised to 129,300 for 0047 (the launcher's pin-only, name-bound overlay host in Codex's HTTP client
    # builder, 4,036 bytes; the owner approved the patch 2026-12-01 20:05Z); 129,237 after.
    # Raised to 129,700 for row A68 (0014 sets no-new-privileges in main() before Codex builds its
    # runtime, RQ-9.2; 224 bytes); 129,461 after.
    # Raised to 132,500 for 0049 (cloud-tasks accepts the primary's host via ragon-airgapped, 3,345
    # bytes, 0006 removed) on top of 0007's re-pointing (129,686 before it); 132,485 after.
    # Added 1,929 bytes for 0050's default-off direct exec-server feature and guard.
    # A24-F1 explicitly adds 832 bytes to 0042 for the sign-in issuer and verified node id.
    # 6 bytes more: its reload is awaited (`.await`), without which it never ran (#67).
    # Tracker #310 adds another 579 bytes to 0042 for the optional replacement password.
    # Keep the allowance specific to 0042 so it gives the rest of the series no extra room.
    sizes = _checked_patch_sizes()
    # The terminal reads the active advisor hook status while its final JSON is pending.
    assert sizes.pop("0062-advisor-stream.patch") <= 1020
    # The app-server sends the hook's preview to the thread's subscribed windows.
    assert sizes.pop("0064-advisor-ui-progress.patch") <= 4600
    sign_in_growth = max(0, sizes["0042-ragon-account-signin-rpc.patch"] - 33_677)
    assert sign_in_growth <= 1_417
    # #878: 0049 also keeps both cloud task loggers' file under CODEX_HOME, out of the user's checkout.
    log_growth = max(0, sizes["0049-ragon-cloud-tasks-primary-host.patch"] - 3_345)
    assert log_growth <= 714
    # BU25 adds only a terminal history hook. Its implementation and tests are in ragon-rs.
    assert sizes.pop("0050-browser-history.patch", 0) <= 857
    # 0051 is the default-off direct exec-server feature and its guard.
    assert sizes.pop("0051-direct-remote-sessions.patch", 0) <= 1_929
    # 0052 (the Noise rendezvous dialers trust CODEX_CA_CERTIFICATE, 3,020 bytes) has its own
    # allowance, so it gives the rest of the series no extra room.
    assert sizes.pop("0052-rendezvous-ca-certificate.patch") <= 3_020
    # #891 alone (owner, 2026-12-22): the shared realtime hook is allowed past the cap by its
    # size, 5,699 bytes. No other patch can use these bytes.
    assert sizes.pop("0055-ragon-shared-realtime.patch") <= 5_699
    # #885 alone (owner, 2026-12-22): the shared local daemon goes past the cap by its size.
    assert sizes.pop("0053-ragon-implicit-daemon.patch") <= 5_216
    # 0056 tells ragon-rs/src/turn_trace.rs when a traced turn starts and ends, and
    # (#185) in which folder its thread works, so that a turn under the air gap never leaves (1,451).
    assert sizes.pop("0056-turn-trace.patch") <= 1_451
    # 0054 keeps a cloud attempt's number when an earlier attempt has no patch.
    assert sizes.pop("0054-cloud-attempt-numbers.patch") <= 2_290
    # 0057 (a continued chat keeps its place in the list, 4,074 bytes; owner, 2026-12-22)
    # has its own allowance, so it gives the rest of the series no extra room.
    assert sizes.pop("0057-fork-in-thread-list.patch") <= 4_074
    # Tracker #389: 0058 withholds the managed network proxy from every command started while
    # air-gapped (shell snapshot, sandbox transform, Linux helper, Windows elevated sandbox and
    # `codex sandbox`). Its allowance is its own size and gives the rest no extra room.
    assert sizes.pop("0058-airgapped-managed-network.patch") <= 10_001
    # 0059 hands ragon-rs/queue the wait for a model request (1,129 bytes; #1112). Its allowance
    # is its own size and gives the rest no extra room.
    assert sizes.pop("0059-queue-place.patch") <= 1_129
    # Tracker #1323: 0060 starts the launcher's own Windows hooks without PowerShell. Its allowance
    # is its own size and gives the rest no extra room.
    assert sizes.pop("0060-hooks-without-shell.patch") <= 1_762
    # Tracker #1356: 0061 lets the launcher send Windows PowerShell to a hook's folder when its name
    # has brackets. Its allowance is its own size and gives the rest no extra room.
    assert sizes.pop("0061-hooks-in-bracket-folders.patch") <= 939
    # Tracker #1260: 0063 prints ragon-rs/src/node_silence.rs's two lines in the terminal app's
    # conversation (one hook), where Codex only counts warnings. Its allowance is its own size.
    assert sizes.pop("0063-node-silence-in-transcript.patch") <= 397
    # Tracker #1972: 0065 reads a file again after a write that failed, so that a refused first
    # attempt which changed nothing does not cost the turn its diff. Its allowance is its own size.
    assert sizes.pop("0065-failed-write-delta.patch") <= 3_827
    # Tracker #6360, #6362, #6364, #6367 and patch 0100: each has its own allowance, its own size.
    # Tracker #2575: 0102 sends the launcher's note about a sandbox that cannot start to clients of the
    # app server (ragon-rs/src/userns.rs). Its allowance is its own size.
    # Tracker #1037: 0103 takes the last rule of `ragon sandbox` on macOS from
    # ragon-rs/src/seatbelt_rule.rs. Its allowance too.
    for name, allowed in (
        ("0096-no-replay-of-written-patch.patch", 5_480),
        ("0097-patch-context-addition.patch", 834),
        ("0098-patch-keeps-context-text.patch", 3_680),
        ("0099-patch-move-keeps-mode.patch", 960),
        ("0100-exec-rejected-image.patch", 1_596),
        ("0102-sandbox-notice-to-clients.patch", 645),
        ("0103-sandbox-on-older-macos.patch", 440),
    ):
        assert sizes.pop(name) <= allowed
    # Tracker #1999: 0066 asks ragon-rs/same-file whether two names in a patch are one file, before
    # `apply_patch` replaces or deletes it. Its allowance is its own size.
    assert sizes.pop("0066-move-to-the-same-file.patch") <= 7_813
    # Tracker #1371: 0067 gives the terminal app the key that skips an advisor's wait (two hooks
    # into ragon-rs/src/advise.rs); #4751 hands over the thread. Its allowance is its own size.
    assert sizes.pop("0067-advisor-skip-key.patch") <= 1_234
    # Tracker #2009: 0068 keeps the settings of ragon-rs/home_settings.rs out of Codex's warning about
    # ignored settings. Its allowance is its own size and gives the rest no extra room.
    assert sizes.pop("0068-ragon-home-settings.patch") <= 360
    # Tracker #2770: 0073 raises rustc's layout depth in two crate roots that upstream left at the
    # default. Its allowance is its own size.
    assert sizes.pop("0073-app-server-layout-depth.patch") <= 933
    # Tracker #2147: 0069 lets a damaged value of an opt-in switch in [features] count as off.
    # Its allowance is its own size (1,674 bytes) and gives the rest no extra room.
    assert sizes.pop("0069-feature-switch-values.patch") <= 1_674
    # Tracker #2771: 0072 has `cargo test -p codex-cli` run its tests and the `codex` they start without
    # the launcher (three lines in the crate's build script) and without a browser for `mcp login`.
    # Its allowance is its own size.
    assert sizes.pop("0072-cli-tests-without-the-launcher.patch") <= 1037
    # Tracker #2060: 0070 writes files for the agent through ragon-rs/whole-write, which puts the old
    # text back when a write fails. Its allowance is its own size.
    assert sizes.pop("0070-failed-write-keeps-the-file.patch") <= 5_614
    # Tracker #2645: 0076 gives the hook after a tool the command of a patch that the shell tool applied.
    # Its allowance is its own size.
    assert sizes.pop("0076-hook-after-a-shell-patch.patch") <= 472
    # Tracker #2635: 0077 copies files through ragon-rs/whole-write, which keeps the file at the
    # destination when the copy fails. Its allowance is its own size.
    assert sizes.pop("0077-failed-copy-keeps-the-file.patch") <= 806
    # Tracker #2789: 0071 closes the Windows sandbox account's loopback with the filters of
    # ragon-rs/windows_loopback.rs. Its allowance is its own size and gives the rest no extra room.
    assert sizes.pop("0071-sandbox-loopback.patch") <= 8_505
    # Trackers #2963, #2968: 0074 keeps `exec-server --remote` to the launcher's rules at the server it
    # names (its pin, no proxy) and asks the launcher before the saved sign-in is renewed or sent.
    # Its allowance is its own size and gives the rest no extra room.
    assert sizes.pop("0074-exec-server-sign-in.patch") <= 7_840
    # Tracker #3632: 0075 sets the inner sandbox stage's parent-death signal again, which Ubuntu's
    # bwrap AppArmor profile clears. Its allowance is its own size.
    assert sizes.pop("0075-sandbox-parent-death.patch") <= 1_590
    # Tracker #2588: 0078 lets ragon-rs/granted_file.rs open and mount a writable root that is a file.
    # Its allowance is its own size, with one test of Codex's own, inline in bwrap.rs, that looked for
    # the mount by name.
    assert sizes.pop("0078-one-file-write-grant.patch") <= 2_526
    # Tracker #2772: 0001 rebrands the expected usage lines of the plugin marketplace help test, which
    # is inline in cli/src/main.rs, where the test patches of codex-tests/ cannot reach (815 bytes).
    # #2809: `/app` runs `ragon app`; most of the patch removes the vendor app's launch script.
    # It says too when the session's folder is on another machine. Its allowance is its own size.
    # The command itself is in ragon-rs, its test in codex-tests/.
    assert sizes.pop("0079-app-opens-ragon.patch") <= 4_925
    # #4073: a request is logged with its size, not its body. Its allowance is its own size.
    assert sizes.pop("0081-http-log-without-body.patch") <= 862
    # #3802: patch-specific allowance approved 2026-12-27T05:19Z.
    assert sizes.pop("0082-patch-approval-waiters.patch") <= 4_269
    # The join of 0.9.13's fixes; each new patch's allowance is its own size. #5678, #5689:
    # `exec` reports a last message it could not write.
    assert sizes.pop("0083-exec-last-message-write.patch") <= 3_348
    # #5903: a late cursor reply does not overwrite the scrollback; the patch carries its test,
    # because upstream keeps this file's tests inline.
    assert sizes.pop("0084-inline-startup-cursor.patch") <= 3_618
    # #5625: a patched file keeps its line endings.
    assert sizes.pop("0085-preserve-patch-line-endings.patch") <= 480
    # #5847: the state of a thread's own MCP servers.
    assert sizes.pop("0086-thread-mcp-status.patch") <= 2_940
    for own, allowed in (
        ("0089-exec-closed-stdout.patch", 2_578),
        ("0090-exec-output-schema-bom.patch", 505),
        # #6378: an answer cut at its limit is not finished, whatever its last event is called.
        ("0110-cut-answer-is-incomplete.patch", 1_186),
    ):
        assert sizes.pop(own) <= allowed
    # #6374: the thread name index is changed under a lock shared between processes.
    assert sizes.pop("0092-session-index-lock.patch") <= 2_040
    # #6432: a 429 that asks for a short wait is retried after it, also before a transport switch,
    # and the user is told a wait that is too long or that no retry is left for.
    assert sizes.pop("0093-rate-limit-retry-after.patch") <= 4_802
    # #6471: the default light syntax theme is darkened until it reads.
    assert sizes.pop("0094-light-theme-contrast.patch") <= 1_950
    # #5992, #6104: `exec` fails on a session name it does not find, and names an image it dropped.
    assert sizes.pop("0095-exec-resume-missing-name.patch") <= 894
    # #6152: keep the unreadable local-image warning restricted to the user-input boundary.
    assert sizes.pop("0101-attached-image-warning.patch") <= 1_388
    # Raised from 133,294, by what was needed, for growth in 0001 (1,047 bytes, #5854), 0002
    # (1,651 bytes, #5716) and 0029 (221 bytes, #5894); 135,347 after.
    # Raised from 135,348, by what was needed, for 0034's Mac search fallback (832 bytes, #5597);
    # 136,179 after. Raised from 136,180, by what was needed, for 0047's growth (1,138 bytes,
    # #6013), 0087 (601 bytes, #6229) and 0088 (1,121 bytes, #6464); 139,039 after.
    # Raised from 139,040, by what was needed, for 0040 (243 bytes, #4938); 139,282 after.
    assert sum(sizes.values()) - sign_in_growth - log_growth < 139_283


def test_an_airgapped_windows_command_cannot_start_with_loopback_open():
    # Tracker #2789. What the filters stop is tested beside them (ragon-rs/windows_loopback.rs) and on
    # a real Windows by scripts/qa/windows_airgapped_loopback.py; this holds the hooks around them.
    patch = Path(
        next(p for p in CodexBrandedBuilder.patches() if Path(p).name.startswith("0071-"))
    ).read_text(encoding="utf-8")
    added = "\n".join(line[1:].strip() for line in patch.splitlines() if line.startswith("+"))
    assert '#[path = "../../ragon/windows_loopback.rs"]\nmod loopback;' in added
    # A setup that could not set the filters fails, whatever the state of the accounts.
    assert "wfp_result.map_err(|err| {" in added
    assert "\n-        wfp_result?;\n" in patch
    # The filters follow the setup's own proxy ports, and are removed with the others.
    assert "&payload.proxy_ports,\npayload.allow_local_binding," in added
    assert added.count("delete_loopback_filters(engine.handle)?;") == 2
    # An air-gapped command never keeps the ports an earlier setup left open.
    sealed = (
        "let proxy_settings_mode = if sealed {\ncrate::WindowsSandboxProxySettingsMode::Reconcile"
    )
    assert sealed in added


# A Rust source naming a file by include_str!, include_bytes!, a module's path or CARGO_MANIFEST_DIR plus a path.
NAMED_FILE = re.compile(
    r'include_(?:str|bytes)!\s*\(\s*"(?P<beside>[^"]+)"'
    r'|(?m:^)\s*#\[path\s*=\s*"(?P<module>[^"]+)"\s*\]'
    r'|CARGO_MANIFEST_DIR"\s*\)[^;"]{0,60}"/?(?P<crate>\.\./[^"]*)"'
)
# These two look for a file of the checkout and pass without it.
SKIP_IN_THE_EXPORT = {"ragon-rs/desk/src/folder.rs", "ragon-rs/log/tests/telemetry.rs"}


def _files_missing_from_the_export(repo: Path) -> list[str]:
    exported = (repo / "ragon-rs", repo / "contracts" / "ragon-rs-automations" / "v1")
    missing = []
    for source in sorted((repo / "ragon-rs").rglob("*.rs")):
        name = source.relative_to(repo).as_posix()
        if "target" in source.parts or not source.is_file() or name in SKIP_IN_THE_EXPORT:
            continue
        crate = next(folder for folder in source.parents if (folder / "Cargo.toml").is_file())
        for match in NAMED_FILE.finditer(source.read_text(encoding="utf-8")):
            named = match["beside"] or match["module"] or match["crate"]
            path = ((crate if match["crate"] else source.parent) / named).resolve()
            # A name that is no file here is one of Codex's own sources, beside the crates there. A
            # module is always ours: without its file the crate does not compile (tracker #2245).
            is_exported = any(path.is_relative_to(root) for root in exported)
            if (path.is_file() and not is_exported) or (match["module"] and not path.is_file()):
                missing.append(f"{name}: {named}")
    return missing


def test_no_crate_reads_a_file_that_the_export_leaves_out(tmp_path):
    # The release runs the crates' tests in the export, which holds ragon-rs and one contract. A test
    # reading another file of the repository passes in a checkout and stops the release (#354, #1259).
    assert _files_missing_from_the_export(Path(builder_module.REPO_ROOT).resolve()) == []

    crate = tmp_path / "ragon-rs" / "one"
    (crate / "tests").mkdir(parents=True)
    (crate / "Cargo.toml").touch()
    for name in ("tests/data/a.json", "ragon-rs/vectors/b.json", "docs/c.md"):
        (tmp_path / name).parent.mkdir(parents=True, exist_ok=True)
        (tmp_path / name).touch()
    (crate / "tests" / "a.rs").write_text(
        'let a = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/a.json");\n'
        'let b = Path::new(env!("CARGO_MANIFEST_DIR")).join("../vectors/b.json");\n'
        'let c = include_str!("../../../docs/c.md");\n'
        'let d = include_str!("../../../tui/src/lib.rs");\n'
        '#[path = "../../vectors/b.json"]\nmod b;\n'
        '#[path = "../../../docs/c.md"]\nmod c;\n'
        '#[path = "../../two/src/gone.rs"]\nmod gone;\n'
    )
    assert _files_missing_from_the_export(tmp_path) == [
        "ragon-rs/one/tests/a.rs: ../../tests/data/a.json",
        "ragon-rs/one/tests/a.rs: ../../../docs/c.md",
        "ragon-rs/one/tests/a.rs: ../../../docs/c.md",
        "ragon-rs/one/tests/a.rs: ../../two/src/gone.rs",
    ]


def test_remote_control_is_shown_and_its_host_check_takes_only_the_pinned_primary():
    # Patch 0007 re-pointed (REMOTE_SESSIONS §7.4, D3): nothing hides `remote-control` any more,
    # and the relay's host check gains one https arm for the host the launcher names in
    # RAGON_PRIMARY_HOST (auth::codex_env, a pinned https gate only). The plain http arm, loopback
    # only, is untouched, so plain http to another machine stays refused.
    text = Path(
        next(p for p in CodexBrandedBuilder.patches() if Path(p).name.startswith("0007-"))
    ).read_text()
    changed = [
        line for line in text.splitlines() if line[:1] in "+-" and line[:3] not in ("+++", "---")
    ]
    assert not any("hide" in line for line in changed)
    assert (
        '+        "https" if std::env::var("RAGON_PRIMARY_HOST").ok().as_deref()'
        " == remote_control_url.host_str() => {}"
    ) in changed
    assert '+    if std::env::var_os("RAGON_DESKTOP_REMOTE").is_some() {' in changed
    assert "+        if is_allowed_remote_control_chatgpt_host(&host) {" in changed
    assert '+        remote_control_url.set_path("/backend-api/desktop/");' in changed
    auth = Path(RAGON_CRATE_DIR, "src", "auth", "mod.rs").read_text()
    assert 'pub const PRIMARY_HOST_ENV: &str = "RAGON_PRIMARY_HOST";' in auth


def test_the_reconnect_hint_under_watch_is_one_call_in_0008():
    # Under `ragon --remote <address> --watch <host id>` Codex dials the launcher's loopback
    # listener, so its exit hint would name a port that ends with the process. One added line in
    # 0008 (before the auth-env arm of `run_tui_with_recovery`, no context above it, to stay under
    # the cap) hands the hint to relay_forward::reconnect_hint, which names the address typed and
    # the flag (REMOTE_SESSIONS §7.4, row 6).
    text = Path(
        next(p for p in CodexBrandedBuilder.patches() if Path(p).name.startswith("0008-"))
    ).read_text()
    added = [
        line for line in text.splitlines() if line.startswith("+") and "reconnect_hint" in line
    ]
    assert added == [
        "+                if let Some(d) = &mut exit_info.disconnect_info"
        " { ragon_launcher::relay_forward::reconnect_hint(&mut d.command) }"
    ]
    forward = Path(RAGON_CRATE_DIR, "src", "relay_forward.rs").read_text()
    assert "pub fn reconnect_hint(command: &mut Vec<String>)" in forward


def test_airgapped_treats_every_profile_without_a_sandbox_like_full_access():
    # The air gap is enforced by the sandbox helper, and Codex runs no helper for any profile whose
    # network is on and whose file system is fully writable: Full Access, but also a
    # `[permissions]` profile with `":root" = "write"`. Asking only "is it Full Access?" let such a
    # profile take `/airgapped on`, and a configured `on`, with commands that kept the network.
    # Both checks now ask Codex's own question: does this profile get a sandbox?
    texts = {
        Path(p).name: Path(p).read_text(encoding="utf-8") for p in CodexBrandedBuilder.patches()
    }
    no_sandbox = "codex_sandboxing::policy_transforms::runs_without_platform_sandbox("
    tui = texts["0019-airgapped.patch"]
    assert "PermissionProfile::Disabled)).into_iter()" not in tui
    assert tui.count(no_sandbox + "self.config.permissions.permission_profile())") == 2
    # The question is asked in one place, Codex's sandboxing crate, with its own unit test there.
    assert "+pub fn runs_without_platform_sandbox(profile: &PermissionProfile) -> bool {" in tui
    assert (
        "+fn a_profile_writing_the_whole_disk_with_the_network_on_runs_without_a_sandbox() {" in tui
    )
    app_server = texts["0023-airgapped-app-server.patch"]
    assert "permission_refusal(matches!(p, PermissionProfile::Disabled)" not in app_server
    assert "permission_refusal(" + no_sandbox + "p)" in app_server


def test_the_exit_summary_names_ragon_in_every_command_it_prints():
    # Codex's exit summary prints `codex resume`, and for a task left running on a daemon or a
    # remote server also `codex --remote <address> resume` and `codex agents`; the CLI prints it
    # (patch 0001) with each command renamed, so none of them sends the user to a missing binary.
    import re

    cli = Path(
        next(p for p in CodexBrandedBuilder.patches() if Path(p).name.startswith("0001-"))
    ).read_text(encoding="utf-8")
    line = next(
        line
        for line in cli.splitlines()
        if line.startswith("+") and "format_exit_messages" not in line and "line.replace(" in line
    )
    printed = (
        "Reconnect: codex --remote ws://server:80/ resume 1. Stop the current turn: run codex agents. "
        "Or run codex resume."
    )
    for old, new in re.findall(r'replace\("([^"]*)", "([^"]*)"\)', line):
        printed = printed.replace(old, new)
    assert "codex" not in printed


def test_the_build_key_changes_with_the_patches(tmp_path):
    patch_dir = tmp_path / "patches"
    patch_dir.mkdir()
    (patch_dir / "0001-a.patch").write_text("one", encoding="utf-8")
    with (
        patch.object(builder_module, "CODEX_PATCH_DIR", str(patch_dir)),
        patch.object(CodexBrandedBuilder, "source_commit", return_value="a" * 40),
    ):
        first = CodexBrandedBuilder.build_key()
        (patch_dir / "0001-a.patch").write_text("two", encoding="utf-8")
        assert CodexBrandedBuilder.build_key() != first


def test_the_build_key_changes_with_the_launcher_source(tmp_path):
    crate = tmp_path / "ragon-rs"
    (crate / "src").mkdir(parents=True)
    (crate / "src" / "lib.rs").write_text("// one", encoding="utf-8")
    with (
        patch.object(builder_module, "RAGON_CRATE_DIR", str(crate)),
        patch.object(CodexBrandedBuilder, "source_commit", return_value="a" * 40),
    ):
        first = CodexBrandedBuilder.build_key()
        (crate / "src" / "lib.rs").write_text("// two", encoding="utf-8")
        assert CodexBrandedBuilder.build_key() != first


def test_the_build_key_changes_with_the_ui_that_ragon_web_embeds(tmp_path):
    ui = tmp_path / "ui"
    (ui / "src").mkdir(parents=True)
    (ui / "src" / "App.tsx").write_text("// one", encoding="utf-8")
    (ui / "node_modules").mkdir()
    (ui / "dist").mkdir()
    with (
        patch.object(builder_module, "WEB_UI_DIR", str(ui)),
        patch.object(CodexBrandedBuilder, "source_commit", return_value="a" * 40),
    ):
        first = CodexBrandedBuilder.build_key()
        # Installed packages and a previous build's output are not sources.
        (ui / "node_modules" / "x.js").write_text("x", encoding="utf-8")
        (ui / "dist" / "index.html").write_text("x", encoding="utf-8")
        assert CodexBrandedBuilder.build_key() == first
        assert CodexBrandedBuilder.web_ui_files() == [str(ui / "src" / "App.tsx")]
        (ui / "src" / "App.tsx").write_text("// two", encoding="utf-8")
        assert CodexBrandedBuilder.build_key() != first


def test_ragon_is_not_built_without_the_ui_it_serves(tmp_path, capsys):
    # A `ragon` whose `ragon web` serves the placeholder page is the bug this build step fixes.
    ui = tmp_path / "ui"
    ui.mkdir()
    (ui / "package.json").write_text("{}", encoding="utf-8")
    with (
        patch.object(builder_module, "WEB_UI_DIR", str(ui)),
        patch.object(builder_module.shutil, "which", return_value=None),
    ):
        assert CodexBrandedBuilder.build_web_ui() is None
    assert "npm is needed" in capsys.readouterr().out

    calls = []

    def fake_call(command, cwd=None, env=None):
        calls.append(command[1:])
        if command[1:] == ["run", "build"]:
            (ui / "dist").mkdir()
            (ui / "dist" / "index.html").write_text("<html>", encoding="utf-8")
        return 0

    with (
        patch.object(builder_module, "WEB_UI_DIR", str(ui)),
        patch.object(builder_module, "WEB_UI_DIST", str(ui / "dist")),
        patch.object(builder_module.shutil, "which", return_value="/usr/bin/npm"),
        patch.object(builder_module.subprocess, "call", side_effect=fake_call),
    ):
        assert CodexBrandedBuilder.build_web_ui() == str(ui / "dist")
    assert calls == [["ci", "--ignore-scripts", "--no-audit", "--no-fund"], ["run", "build"]]

    with (
        patch.object(builder_module, "BUILD_CACHE_DIR", str(tmp_path / "cache")),
        patch.object(CodexBrandedBuilder, "build_key", return_value="k"),
        patch.object(CodexBrandedBuilder, "prepare_source", return_value=True),
        patch.object(
            CodexBrandedBuilder,
            "fetch_rusty_v8",
            return_value={"RUSTY_V8_ARCHIVE": "a", "RUSTY_V8_SRC_BINDING_PATH": "b"},
        ),
        patch.object(DesktopInstaller, "install_rust", return_value=True),
        patch.object(CodexBrandedBuilder, "build_web_ui", return_value=None),
        patch.object(
            builder_module.subprocess, "call", side_effect=AssertionError("cargo must not run")
        ),
    ):
        assert CodexBrandedBuilder._build_locked() is False


def test_the_export_reports_ragons_version_not_the_upstream_tag(tmp_path, monkeypatch):
    # Every banner reads CARGO_PKG_VERSION, so the workspace version is what `ragon --version`, the
    # session header and the status card show; it is stamped into the export, never the submodule.
    manifest = tmp_path / "Cargo.toml"
    manifest.write_text(
        '[workspace]\nmembers = ["cli"]\n\n[workspace.package]\nversion = "0.158.0"\n'
        'edition = "2024"\n\n[workspace.dependencies]\nfoo = { version = "1" }\n',
        encoding="utf-8",
    )
    assert CodexBrandedBuilder.stamp_version(str(manifest), "0.9.1")
    text = manifest.read_text(encoding="utf-8")
    assert '[workspace.package]\nversion = "0.9.1"\n' in text and 'foo = { version = "1" }' in text
    assert not CodexBrandedBuilder.stamp_version(str(manifest), "not a version")
    # A patch release of a release (0.9.8.1) is no version Cargo takes: its fourth number becomes
    # build metadata.
    assert CodexBrandedBuilder.stamp_version(str(manifest), "0.9.8.1")
    assert '[workspace.package]\nversion = "0.9.8+1"\n' in manifest.read_text(encoding="utf-8")
    assert CodexBrandedBuilder.cargo_version("0.9.8") == "0.9.8"
    assert CodexBrandedBuilder.cargo_version("0.9.9-rc.1") == "0.9.9-rc.1"
    # A candidate of a patch release keeps its suffix as Cargo's pre-release.
    assert CodexBrandedBuilder.cargo_version("0.9.9.2-rc.1") == "0.9.9-rc.1+2"
    assert CodexBrandedBuilder.stamp_version(str(manifest), "0.9.9.2-rc.1")
    assert '[workspace.package]\nversion = "0.9.9-rc.1+2"\n' in manifest.read_text(encoding="utf-8")

    monkeypatch.setenv("RAGON_VERSION", "2.0.0-rc.1")
    assert CodexBrandedBuilder.ragon_version() == "2.0.0-rc.1"
    monkeypatch.delenv("RAGON_VERSION")
    from dreamference import __version__

    assert CodexBrandedBuilder.ragon_version() == __version__


def test_the_version_lines_show_the_release_not_cargos_stamp():
    # Cargo's `0.9.8+1` is no number a user, the updater or a QA check knows: `--version` goes
    # through the launcher's help rewrite, and each line that prints a version on its own reads
    # the release's number.
    text = {
        Path(p).name: Path(p).read_text(encoding="utf-8") for p in CodexBrandedBuilder.patches()
    }
    branding = text["0001-brand-ragon-name.patch"]
    assert "+            version: ragon_launcher::shown_version(version)," in branding
    assert "ragon_launcher::shown_version(CODEX_CLI_VERSION)" in branding
    assert (
        '+        eprintln!("Ragon v{}\\n--------", option_env!("RAGON_VERSION").unwrap_or(VERSION));'
        in branding
    )
    doctor = text["0034-doctor-windows.patch"]
    assert 'ragon_launcher::shown_version(env!("CARGO_PKG_VERSION"))' in doctor
    help_rs = Path(builder_module.RAGON_CRATE_DIR, "src", "help.rs").read_text(encoding="utf-8")
    assert "command.get_version().map(crate::update::shown_version)" in help_rs


def test_the_build_key_changes_with_the_version(monkeypatch):
    with patch.object(CodexBrandedBuilder, "source_commit", return_value="a" * 40):
        monkeypatch.setenv("RAGON_VERSION", "0.9.1")
        first = CodexBrandedBuilder.build_key()
        monkeypatch.setenv("RAGON_VERSION", "0.9.2")
        assert CodexBrandedBuilder.build_key() != first


def test_the_build_compiles_the_exported_copy_not_the_submodule(tmp_path):
    calls = []

    def fake_call(command, cwd=None, env=None):
        calls.append((command, cwd, env))
        return 1

    with (
        patch.object(builder_module, "BUILD_CACHE_DIR", str(tmp_path)),
        patch.object(CodexBrandedBuilder, "is_current", return_value=False),
        patch.object(CodexBrandedBuilder, "build_key", return_value="k"),
        patch.object(CodexBrandedBuilder, "prepare_source", return_value=True),
        patch.object(
            CodexBrandedBuilder,
            "fetch_rusty_v8",
            return_value={"RUSTY_V8_ARCHIVE": "a", "RUSTY_V8_SRC_BINDING_PATH": "b"},
        ),
        patch.object(DesktopInstaller, "install_rust", return_value=True),
        patch.object(CodexBrandedBuilder, "build_web_tools", return_value=True),
        patch.object(CodexBrandedBuilder, "build_code_index", return_value=True),
        patch.object(CodexBrandedBuilder, "build_docs_index", return_value=True),
        patch.object(CodexBrandedBuilder, "build_web_ui", return_value="/ui/dist"),
        patch.object(builder_module.subprocess, "call", side_effect=fake_call),
    ):
        assert CodexBrandedBuilder.build() is False

    ((command, cwd, env),) = calls
    # `ragon web` embeds the UI built just before (ragon-rs/web/build.rs).
    assert env["RAGON_WEB_UI_DIST"] == "/ui/dist"
    assert cwd == os.fspath(Path(str(tmp_path), "src", "codex-rs"))
    assert not cwd.startswith(CODEX_SUBMODULE_DIR)
    assert env["RUSTY_V8_ARCHIVE"] == "a"
    # A flag, not CARGO_TARGET_DIR, which sccache would hash into every crate's key.
    assert command[command.index("--target-dir") + 1] == os.fspath(Path(str(tmp_path), "target"))
    assert "CARGO_TARGET_DIR" not in env
    # Debug info is dropped at compile time, not stripped after: upstream's profile keeps it.
    assert env["CARGO_PROFILE_RELEASE_DEBUG"] == "none"
    assert env["CARGO_PROFILE_RELEASE_STRIP"] == "debuginfo"
    assert [Path(command[0]).stem, *command[1:3]] == ["cargo", "build", "--release"]
    # Cargo builds `codex`; the builder installs it as `ragon`.
    assert command[command.index("--bin") + 1] == "codex"
    # On Linux the Signal bridge is built in the same run, so its dependencies are the workspace's.
    bins = [command[i + 1] for i, arg in enumerate(command) if arg == "--bin"]
    assert ("ragon-signal" in bins) == builder_module.BUILDS_SIGNAL
    if builder_module.BUILDS_SIGNAL:
        assert command[command.index("ragon-signal") - 1] == "-p"
    # The delegation plugin's server rides the same run, and is installed beside `ragon`.
    assert ("ragon-delegate" in bins) == builder_module.BUILDS_DELEGATE
    if builder_module.BUILDS_DELEGATE:
        assert command[command.index("ragon-delegate") - 1] == "-p"
    # The node monitor rides the same run: every monitor flow runs the installed binary.
    assert ("ragon-node-monitor" in bins) == builder_module.BUILDS_MONITOR
    if builder_module.BUILDS_MONITOR:
        assert command[command.index("ragon-node-monitor") - 1] == "-p"


def test_on_linux_a_build_without_the_delegate_binary_is_not_current(tmp_path, monkeypatch):
    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(tmp_path))
    monkeypatch.setattr(builder_module, "EXE_SUFFIX", "")
    monkeypatch.setattr(builder_module, "BUILDS_RESCUE", False)
    monkeypatch.setattr(builder_module, "BUILDS_SIGNAL", False)
    monkeypatch.setattr(builder_module, "BUILDS_DELEGATE", True)
    monkeypatch.setattr(builder_module, "BUILDS_MONITOR", False)
    monkeypatch.setattr(builder_module, "BUILDS_AUTOMATIONS_RUNNER", False)
    monkeypatch.setattr(builder_module, "BUILDS_AUTOMATIONS_CLI", False)
    monkeypatch.setattr(builder_module, "BUILDS_RESCUE", False)
    monkeypatch.setattr(builder_module, "BUILDS_WATCHDOG", False)
    monkeypatch.setattr(builder_module, "BUILDS_EXPORT", False)
    monkeypatch.setattr(builder_module, "BUILDS_NAME", False)
    monkeypatch.setattr(builder_module, "BUILDS_PROFILE", False)
    monkeypatch.setattr(CodexBrandedBuilder, "build_key", classmethod(lambda cls: "k"))
    (tmp_path / "build-key").write_text("k\n", encoding="utf-8")
    for name in ("ragon", "codex-code-mode-host"):
        path = tmp_path / "bin" / name
        path.parent.mkdir(exist_ok=True)
        path.write_text("#!/bin/sh\n", encoding="utf-8")
        path.chmod(0o755)
    assert CodexBrandedBuilder.is_current() is False
    delegate = tmp_path / "bin" / "ragon-delegate"
    delegate.write_text("#!/bin/sh\n", encoding="utf-8")
    delegate.chmod(0o755)
    assert CodexBrandedBuilder.is_current() is True


def test_on_linux_a_build_without_the_monitor_binary_is_not_current(tmp_path, monkeypatch):
    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(tmp_path))
    monkeypatch.setattr(builder_module, "EXE_SUFFIX", "")
    monkeypatch.setattr(builder_module, "BUILDS_RESCUE", False)
    monkeypatch.setattr(builder_module, "BUILDS_SIGNAL", False)
    monkeypatch.setattr(builder_module, "BUILDS_DELEGATE", False)
    monkeypatch.setattr(builder_module, "BUILDS_MONITOR", True)
    monkeypatch.setattr(builder_module, "BUILDS_AUTOMATIONS_RUNNER", False)
    monkeypatch.setattr(builder_module, "BUILDS_AUTOMATIONS_CLI", False)
    monkeypatch.setattr(builder_module, "BUILDS_RESCUE", False)
    monkeypatch.setattr(builder_module, "BUILDS_WATCHDOG", False)
    monkeypatch.setattr(builder_module, "BUILDS_EXPORT", False)
    monkeypatch.setattr(builder_module, "BUILDS_NAME", False)
    monkeypatch.setattr(builder_module, "BUILDS_PROFILE", False)
    monkeypatch.setattr(CodexBrandedBuilder, "build_key", classmethod(lambda cls: "k"))
    (tmp_path / "build-key").write_text("k\n", encoding="utf-8")
    for name in ("ragon", "codex-code-mode-host"):
        path = tmp_path / "bin" / name
        path.parent.mkdir(exist_ok=True)
        path.write_text("#!/bin/sh\n", encoding="utf-8")
        path.chmod(0o755)
    assert CodexBrandedBuilder.is_current() is False
    monitor = tmp_path / "bin" / "ragon-node-monitor"
    monitor.write_text("#!/bin/sh\n", encoding="utf-8")
    monitor.chmod(0o755)
    assert CodexBrandedBuilder.is_current() is True


@pytest.mark.parametrize("suffix", ["", ".exe"])
def test_a_build_without_the_automations_runner_is_not_current(tmp_path, monkeypatch, suffix):
    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(tmp_path))
    monkeypatch.setattr(builder_module, "EXE_SUFFIX", suffix)
    monkeypatch.setattr(builder_module, "BUILDS_RESCUE", False)
    monkeypatch.setattr(builder_module, "BUILDS_SIGNAL", False)
    monkeypatch.setattr(builder_module, "BUILDS_DELEGATE", False)
    monkeypatch.setattr(builder_module, "BUILDS_MONITOR", False)
    monkeypatch.setattr(builder_module, "BUILDS_AUTOMATIONS_RUNNER", True)
    monkeypatch.setattr(builder_module, "BUILDS_AUTOMATIONS_CLI", False)
    monkeypatch.setattr(builder_module, "BUILDS_RESCUE", False)
    monkeypatch.setattr(builder_module, "BUILDS_WATCHDOG", False)
    monkeypatch.setattr(builder_module, "BUILDS_EXPORT", False)
    monkeypatch.setattr(builder_module, "BUILDS_NAME", False)
    monkeypatch.setattr(builder_module, "BUILDS_PROFILE", False)
    monkeypatch.setattr(CodexBrandedBuilder, "build_key", classmethod(lambda cls: "k"))
    (tmp_path / "build-key").write_text("k\n", encoding="utf-8")
    for name in ("ragon", "codex-code-mode-host"):
        path = tmp_path / "bin" / (name + suffix)
        path.parent.mkdir(exist_ok=True)
        path.write_text("#!/bin/sh\n", encoding="utf-8")
        path.chmod(0o755)
    assert CodexBrandedBuilder.is_current() is False
    runner = tmp_path / "bin" / ("ragon-automation-run-one" + suffix)
    runner.write_text("#!/bin/sh\n", encoding="utf-8")
    runner.chmod(0o755)
    assert CodexBrandedBuilder.is_current() is True


def test_on_linux_a_build_without_the_automations_cli_is_not_current(tmp_path, monkeypatch):
    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(tmp_path))
    monkeypatch.setattr(builder_module, "EXE_SUFFIX", "")
    monkeypatch.setattr(builder_module, "BUILDS_RESCUE", False)
    monkeypatch.setattr(builder_module, "BUILDS_SIGNAL", False)
    monkeypatch.setattr(builder_module, "BUILDS_DELEGATE", False)
    monkeypatch.setattr(builder_module, "BUILDS_MONITOR", False)
    monkeypatch.setattr(builder_module, "BUILDS_AUTOMATIONS_RUNNER", False)
    monkeypatch.setattr(builder_module, "BUILDS_AUTOMATIONS_CLI", True)
    monkeypatch.setattr(builder_module, "BUILDS_RESCUE", False)
    monkeypatch.setattr(builder_module, "BUILDS_WATCHDOG", False)
    monkeypatch.setattr(builder_module, "BUILDS_EXPORT", False)
    monkeypatch.setattr(builder_module, "BUILDS_NAME", False)
    monkeypatch.setattr(builder_module, "BUILDS_PROFILE", False)
    monkeypatch.setattr(CodexBrandedBuilder, "build_key", classmethod(lambda cls: "k"))
    (tmp_path / "build-key").write_text("k\n", encoding="utf-8")
    for name in ("ragon", "codex-code-mode-host"):
        path = tmp_path / "bin" / name
        path.parent.mkdir(exist_ok=True)
        path.write_text("#!/bin/sh\n", encoding="utf-8")
        path.chmod(0o755)
    assert CodexBrandedBuilder.is_current() is False
    cli = tmp_path / "bin" / "ragon-automations"
    cli.write_text("#!/bin/sh\n", encoding="utf-8")
    cli.chmod(0o755)
    assert CodexBrandedBuilder.is_current() is True


def test_the_delegate_binary_is_installed_beside_ragon_and_linked_onto_path():
    script = (Path(__file__).resolve().parent.parent / "install.sh").read_text(encoding="utf-8")
    assert "ragon-signal ragon-delegate" in script
    assert "codex-code-mode-host|ragon-signal|ragon-glm53-pair) ;;" in script
    assert Path(builder_module.DELEGATE_PATH_LINK).as_posix().endswith("/.local/bin/ragon-delegate")


def test_on_linux_a_build_without_the_signal_bridge_is_not_current(tmp_path, monkeypatch):
    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(tmp_path))
    monkeypatch.setattr(builder_module, "EXE_SUFFIX", "")
    monkeypatch.setattr(builder_module, "BUILDS_RESCUE", False)
    monkeypatch.setattr(builder_module, "BUILDS_SIGNAL", True)
    monkeypatch.setattr(builder_module, "BUILDS_DELEGATE", False)
    monkeypatch.setattr(builder_module, "BUILDS_MONITOR", False)
    monkeypatch.setattr(builder_module, "BUILDS_AUTOMATIONS_RUNNER", False)
    monkeypatch.setattr(builder_module, "BUILDS_AUTOMATIONS_CLI", False)
    monkeypatch.setattr(builder_module, "BUILDS_RESCUE", False)
    monkeypatch.setattr(builder_module, "BUILDS_WATCHDOG", False)
    monkeypatch.setattr(builder_module, "BUILDS_EXPORT", False)
    monkeypatch.setattr(builder_module, "BUILDS_NAME", False)
    monkeypatch.setattr(builder_module, "BUILDS_PROFILE", False)
    monkeypatch.setattr(CodexBrandedBuilder, "build_key", classmethod(lambda cls: "k"))
    (tmp_path / "build-key").write_text("k\n", encoding="utf-8")
    for name in ("ragon", "codex-code-mode-host"):
        path = tmp_path / "bin" / name
        path.parent.mkdir(exist_ok=True)
        path.write_text("#!/bin/sh\n", encoding="utf-8")
        path.chmod(0o755)
    assert CodexBrandedBuilder.is_current() is False
    bridge = tmp_path / "bin" / "ragon-signal"
    bridge.write_text("#!/bin/sh\n", encoding="utf-8")
    bridge.chmod(0o755)
    assert CodexBrandedBuilder.is_current() is True


def test_the_runner_never_falls_back_to_an_upstream_codex(tmp_path):
    upstream = tmp_path / "codex"
    upstream.write_text("#!/bin/sh\n", encoding="utf-8")
    upstream.chmod(0o755)
    with (
        patch.object(builder_module, "INSTALL_DIR", str(tmp_path / "not-built")),
        patch.dict(os.environ, {"PATH": str(tmp_path)}),
    ):
        assert CodexInstaller.get_codex_executable() is None


def test_the_runner_resolves_the_branded_executable(tmp_path):
    binary = tmp_path / "bin" / ("ragon" + builder_module.EXE_SUFFIX)
    binary.parent.mkdir()
    binary.write_text("#!/bin/sh\n", encoding="utf-8")
    binary.chmod(0o755)
    with patch.object(builder_module, "INSTALL_DIR", str(tmp_path)):
        assert CodexInstaller.get_codex_executable() == str(binary)


def test_ragon_admin_and_the_web_commands_are_linked_onto_path_for_the_models_shell(
    tmp_path, monkeypatch
):
    # Ragon's prompt tells the model to run `ragon-search` and `ragon-fetch` for web access,
    # but the commands lived only in the repository's virtualenv: every call from inside a session
    # ended in "command not found" (exit 127). conftest points the links into the test home.
    import os

    from dreamference.runner import codex_branded_builder as builder

    venv_bin = tmp_path / "venv" / "bin"
    venv_bin.mkdir(parents=True)
    fake_admin = venv_bin / "ragon-admin"
    fake_admin.write_text("#!/bin/sh\n", encoding="utf-8")
    fake_admin.chmod(0o755)
    monkeypatch.setattr(builder.sys, "executable", str(venv_bin / "python"))

    binary = tmp_path / "ragon"
    binary.write_text("#!/bin/sh\n", encoding="utf-8")
    monkeypatch.setattr(
        builder.CodexBrandedBuilder, "executable_path", classmethod(lambda cls: str(binary))
    )
    monkeypatch.setattr(builder, "IS_WINDOWS", False)
    monkeypatch.setattr(builder, "EXE_SUFFIX", "")
    monkeypatch.setattr(builder, "INSTALL_DIR", str(tmp_path / "install"))
    admin = builder.CodexBrandedBuilder.console_script_path("ragon-admin")
    assert admin == str(fake_admin)

    # A web command is linked only once its binary exists: never a dangling link.
    builder.CodexBrandedBuilder.link_onto_path()
    assert str(Path(builder.PATH_LINK).readlink()).removeprefix("\\\\?\\") == str(binary)
    assert str(Path(builder.ADMIN_PATH_LINK).readlink()).removeprefix("\\\\?\\") == admin
    assert not os.path.lexists(builder.SEARCH_PATH_LINK) and not os.path.lexists(
        builder.FETCH_PATH_LINK
    )

    installed = {}
    for name in ("ragon-search", "ragon-fetch", "ragon-delegate", "ragon-node-monitor"):
        path = tmp_path / "install" / "bin" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("#!/bin/sh\n", encoding="utf-8")
        path.chmod(0o755)
        installed[name] = str(path)
    builder.CodexBrandedBuilder.link_onto_path()
    # The Rust binaries, not a console script of this virtualenv.
    assert (
        str(Path(builder.SEARCH_PATH_LINK).readlink()).removeprefix("\\\\?\\")
        == installed["ragon-search"]
    )
    assert (
        str(Path(builder.FETCH_PATH_LINK).readlink()).removeprefix("\\\\?\\")
        == installed["ragon-fetch"]
    )
    assert (
        str(Path(builder.DELEGATE_PATH_LINK).readlink()).removeprefix("\\\\?\\")
        == installed["ragon-delegate"]
    )
    # `~/.local/bin/ragon-node-monitor` is what the web status and the notices run.
    assert (
        str(Path(builder.MONITOR_PATH_LINK).readlink()).removeprefix("\\\\?\\")
        == installed["ragon-node-monitor"]
    )

    # A real file of that name belongs to someone else and is left alone.
    Path(builder.ADMIN_PATH_LINK).unlink()
    Path(builder.ADMIN_PATH_LINK).open("w", encoding="utf-8").write("mine")  # noqa: SIM115
    builder.CodexBrandedBuilder.link_onto_path()
    assert Path(builder.ADMIN_PATH_LINK).open(encoding="utf-8").read() == "mine"  # noqa: SIM115


def test_ragon_is_not_linked_onto_path_before_it_is_built(tmp_path, monkeypatch):
    # build() runs the crate builds, which link, before the Codex build: a failed or skipped
    # Codex build left ~/.local/bin/ragon pointing at nothing.
    from dreamference.runner import codex_branded_builder as builder

    monkeypatch.setattr(
        builder.CodexBrandedBuilder,
        "executable_path",
        classmethod(lambda cls: str(tmp_path / "install" / "bin" / "ragon")),
    )
    monkeypatch.setattr(builder, "INSTALL_DIR", str(tmp_path / "install"))
    builder.CodexBrandedBuilder.link_onto_path()
    assert not os.path.lexists(builder.PATH_LINK)


def test_codex_branded_builder_link_staging_is_per_process_and_refuses_a_plain_file(
    tmp_path, monkeypatch, capsys
):
    # A link is created through a per-process staging name, so two builders can never remove or
    # rename each other's link; a real file of the link's name is reported and left alone.
    from dreamference.runner import codex_branded_builder as builder

    link = tmp_path / "bin" / "link"
    target = tmp_path / "target"
    target.write_text("#!/bin/sh\n", encoding="utf-8")
    monkeypatch.setattr(builder.os, "getpid", lambda: 4242)
    builder.CodexBrandedBuilder._link(str(target), str(link))
    assert link.is_symlink() and str(Path(link).readlink()).removeprefix("\\\\?\\") == str(target)
    assert not os.path.lexists(str(link) + ".4242.new")

    # A stale staging file of this process's name is cleared before the new link is made.
    staging = link.parent / f"link.{os.getpid()}.new"
    staging.write_text("stale", encoding="utf-8")
    builder.CodexBrandedBuilder._link(str(target), str(link))
    assert str(Path(link).readlink()).removeprefix("\\\\?\\") == str(target)

    # A plain file of the link's name belongs to someone else: it is reported, not replaced.
    plain = tmp_path / "bin" / "plain"
    plain.write_text("mine", encoding="utf-8")
    builder.CodexBrandedBuilder._link(str(target), str(plain))
    assert not plain.is_symlink() and plain.read_text(encoding="utf-8") == "mine"
    assert "leaving it" in capsys.readouterr().out


def test_the_web_commands_build_from_their_own_crate_with_its_lockfile(tmp_path, monkeypatch):
    calls = []

    def fake_call(command, cwd=None, env=None):
        calls.append((command, cwd, env))
        release = tmp_path / "cache" / "target" / "release"
        release.mkdir(parents=True, exist_ok=True)
        for name in builder_module.WEB_BIN_NAMES:
            binary = release / (name + builder_module.EXE_SUFFIX)
            binary.write_text("#!/bin/sh\n", encoding="utf-8")
            binary.chmod(0o755)
        return 0

    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(tmp_path / "install"))
    monkeypatch.setattr(builder_module, "WEB_BUILD_CACHE_DIR", str(tmp_path / "cache"))
    monkeypatch.setattr(DesktopInstaller, "install_rust", classmethod(lambda cls: True))
    monkeypatch.setattr(CodexBrandedBuilder, "link_onto_path", classmethod(lambda cls: None))
    monkeypatch.setattr(builder_module.subprocess, "call", fake_call)

    assert not CodexBrandedBuilder.web_tools_are_current()
    assert CodexBrandedBuilder.build_web_tools() is True
    ((command, cwd, env),) = calls
    assert cwd == builder_module.WEB_CRATE_DIR
    assert [Path(command[0]).stem, *command[1:4]] == ["cargo", "build", "--release", "--locked"]
    assert [command[i + 1] for i, arg in enumerate(command) if arg == "--bin"] == [
        "ragon-search",
        "ragon-fetch",
    ]
    assert command[command.index("--target-dir") + 1] == str(tmp_path / "cache" / "target")
    assert "CARGO_TARGET_DIR" not in env
    for name in builder_module.WEB_BIN_NAMES:
        assert os.access(tmp_path / "install" / "bin" / (name + builder_module.EXE_SUFFIX), os.X_OK)

    # Current now, so a second build compiles nothing.
    assert CodexBrandedBuilder.web_tools_are_current()
    assert CodexBrandedBuilder.build_web_tools() is True
    assert len(calls) == 1


def test_the_web_crate_key_changes_with_its_source(tmp_path):
    crate = tmp_path / "ragon-web-rs"
    (crate / "src").mkdir(parents=True)
    (crate / "src" / "lib.rs").write_text("// one", encoding="utf-8")
    (crate / "target").mkdir()
    first = CodexBrandedBuilder.crate_key(str(crate))
    (crate / "target" / "junk").write_text("build output is not source", encoding="utf-8")
    assert CodexBrandedBuilder.crate_key(str(crate)) == first
    (crate / "src" / "lib.rs").write_text("// two", encoding="utf-8")
    assert CodexBrandedBuilder.crate_key(str(crate)) != first


def test_a_crate_key_changes_with_a_path_dependency_s_source(tmp_path):
    # ragon-web-rs and ragon-docs-rs link the air-gap reader from ragon-rs/airgapped as a path
    # dependency (spec DREAMFERENCE_RAGON_AIRGAPPED.md §6.5): a change there must rebuild them.
    leaf = tmp_path / "ragon-rs" / "airgapped"
    (leaf / "src").mkdir(parents=True)
    (leaf / "Cargo.toml").write_text('[package]\nname = "ragon-airgapped"\n', encoding="utf-8")
    (leaf / "src" / "lib.rs").write_text("// one", encoding="utf-8")
    (leaf / "target").mkdir()
    crate = tmp_path / "ragon-web-rs"
    (crate / "src").mkdir(parents=True)
    (crate / "src" / "lib.rs").write_text("// web", encoding="utf-8")
    (crate / "Cargo.toml").write_text(
        '[package]\nname = "ragon-web"\n\n[dependencies]\nragon-airgapped = { path = "../ragon-rs/airgapped" }\n'
        'serde = "1"\n\n[target.\'cfg(unix)\'.dependencies]\ngone = { path = "../nowhere" }\n',
        encoding="utf-8",
    )
    first = CodexBrandedBuilder.crate_key(str(crate))
    (leaf / "target" / "junk").write_text("build output is not source", encoding="utf-8")
    assert CodexBrandedBuilder.crate_key(str(crate)) == first
    (leaf / "src" / "lib.rs").write_text("// two", encoding="utf-8")
    assert CodexBrandedBuilder.crate_key(str(crate)) != first


def test_the_web_commands_are_built_even_when_codex_is_current(monkeypatch):
    built = []
    monkeypatch.setattr(CodexBrandedBuilder, "is_current", classmethod(lambda cls: True))
    monkeypatch.setattr(CodexBrandedBuilder, "link_onto_path", classmethod(lambda cls: None))
    monkeypatch.setattr(
        CodexBrandedBuilder,
        "build_web_tools",
        classmethod(lambda cls, force=False: built.append(("web", force)) or True),
    )
    monkeypatch.setattr(
        CodexBrandedBuilder,
        "build_code_index",
        classmethod(lambda cls, force=False: built.append(("code", force)) or True),
    )
    monkeypatch.setattr(
        CodexBrandedBuilder,
        "build_docs_index",
        classmethod(lambda cls, force=False: built.append(("docs", force)) or True),
    )
    assert CodexBrandedBuilder.build() is True
    assert built == [("web", False), ("code", False), ("docs", False)]


def test_ragon_code_builds_from_its_own_crate_and_is_linked_onto_path(tmp_path, monkeypatch):
    # The prompt's `# Code navigation` block tells the model to run `ragon-code`; like the web
    # commands it must be on the PATH of the shell ragon gives the model, or every call is exit 127.
    calls = []

    def fake_call(command, cwd=None, env=None):
        calls.append((command, cwd, env))
        release = tmp_path / "cache" / "target" / "release"
        release.mkdir(parents=True, exist_ok=True)
        binary = release / ("ragon-code" + builder_module.EXE_SUFFIX)
        binary.write_text("#!/bin/sh\n", encoding="utf-8")
        binary.chmod(0o755)
        return 0

    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(tmp_path / "install"))
    monkeypatch.setattr(builder_module, "CODE_BUILD_CACHE_DIR", str(tmp_path / "cache"))
    monkeypatch.setattr(DesktopInstaller, "install_rust", classmethod(lambda cls: True))
    monkeypatch.setattr(builder_module.subprocess, "call", fake_call)
    monkeypatch.setattr(
        CodexBrandedBuilder, "executable_path", classmethod(lambda cls: str(tmp_path / "ragon"))
    )

    assert CodexBrandedBuilder.build_code_index() is True
    ((command, cwd, env),) = calls
    assert cwd == builder_module.CODE_CRATE_DIR
    target = str(tmp_path / "cache" / "target")
    assert [Path(command[0]).stem, *command[1:]] == [
        "cargo",
        "build",
        "--release",
        "--locked",
        "--target-dir",
        target,
        "--bin",
        "ragon-code",
    ]
    assert "CARGO_TARGET_DIR" not in env
    installed = tmp_path / "install" / "bin" / ("ragon-code" + builder_module.EXE_SUFFIX)
    assert os.access(installed, os.X_OK)
    if builder_module.IS_WINDOWS:
        assert not os.path.lexists(builder_module.CODE_PATH_LINK)
    else:
        assert str(Path(builder_module.CODE_PATH_LINK).readlink()) == str(installed)
    # Current now: nothing is compiled again.
    assert CodexBrandedBuilder.build_code_index() is True
    assert len(calls) == 1


def test_ragon_docs_builds_from_its_own_crate_installs_its_runtime_and_is_linked(
    tmp_path, monkeypatch
):
    calls, setups = [], []

    def fake_call(command, cwd=None, env=None):
        calls.append((command, cwd, env))
        release = tmp_path / "cache" / "target" / "release"
        release.mkdir(parents=True, exist_ok=True)
        (release / "ragon-docs").write_text("#!/bin/sh\n", encoding="utf-8")
        (release / "ragon-docs").chmod(0o755)
        return 0

    from dreamference.runner.docs_index_setup import DocsIndexSetup

    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(tmp_path / "install"))
    monkeypatch.setattr(builder_module, "DOCS_BUILD_CACHE_DIR", str(tmp_path / "cache"))
    monkeypatch.setattr(DesktopInstaller, "install_rust", classmethod(lambda cls: True))
    monkeypatch.setattr(builder_module.subprocess, "call", fake_call)
    monkeypatch.setattr(
        CodexBrandedBuilder, "executable_path", classmethod(lambda cls: str(tmp_path / "ragon"))
    )
    monkeypatch.setattr(
        DocsIndexSetup, "install", classmethod(lambda cls, machine=None: setups.append(1) or True)
    )

    assert CodexBrandedBuilder.build_docs_index() is True
    ((command, cwd, _env),) = calls
    assert cwd == builder_module.DOCS_CRATE_DIR
    target = str(tmp_path / "cache" / "target")
    assert [Path(command[0]).stem, *command[1:]] == [
        "cargo",
        "build",
        "--release",
        "--locked",
        "--target-dir",
        target,
        "--bin",
        "ragon-docs",
    ]
    installed = tmp_path / "install" / "bin" / "ragon-docs"
    assert str(Path(builder_module.DOCS_PATH_LINK).readlink()) == str(installed)
    assert setups == [1], "the run-time files are installed after the build"
    # A failed download does not fail the build.
    monkeypatch.setattr(DocsIndexSetup, "install", classmethod(lambda cls, machine=None: False))
    assert CodexBrandedBuilder.build_docs_index(force=True) is True


def test_the_docs_index_crate_is_committed_with_its_lockfile():
    assert Path(builder_module.DOCS_CRATE_DIR, "Cargo.lock").is_file()
    assert Path(builder_module.DOCS_CRATE_DIR, "rust-toolchain.toml").is_file()


def test_the_code_index_crate_is_committed_with_its_lockfile():
    assert Path(builder_module.CODE_CRATE_DIR, "Cargo.lock").is_file()
    assert Path(builder_module.CODE_CRATE_DIR, "rust-toolchain.toml").is_file()


def test_the_web_crate_is_committed_with_its_lockfile():
    # `--locked` fails without it, and the release build must resolve exactly what was tested.
    assert Path(builder_module.WEB_CRATE_DIR, "Cargo.lock").is_file()
    assert Path(builder_module.WEB_CRATE_DIR, "Cargo.toml").is_file()


@pytest.mark.parametrize(
    "system, machine, target",
    [
        ("Linux", "aarch64", "aarch64-unknown-linux-gnu"),
        ("Linux", "x86_64", "x86_64-unknown-linux-gnu"),
        # macOS says arm64 where Rust and the prebuilt V8 assets say aarch64.
        ("Darwin", "arm64", "aarch64-apple-darwin"),
        ("Darwin", "x86_64", "x86_64-apple-darwin"),
    ],
)
def test_the_target_names_the_v8_assets_and_release_assets_per_platform(
    monkeypatch, system, machine, target
):
    import platform

    monkeypatch.setattr(platform, "system", lambda: system)
    monkeypatch.setattr(platform, "machine", lambda: machine)
    assert CodexBrandedBuilder.host_target() == target


@pytest.mark.parametrize(
    "machine, target",
    [
        # platform.machine() on Windows; ARM64 on an RTX Spark laptop (WINDOWS_ARM section 16.1).
        ("ARM64", "aarch64-pc-windows-msvc"),
        ("AMD64", "x86_64-pc-windows-msvc"),
        ("x64", "x86_64-pc-windows-msvc"),
    ],
)
def test_a_windows_machine_builds_for_the_msvc_target_and_fetches_v8s_lib(machine, target):
    assert CodexBrandedBuilder.target_for(machine, windows=True) == target
    assert (
        CodexBrandedBuilder.v8_archive_name(target)
        == f"rusty_v8_{builder_module.RUSTY_V8_PROFILE}_{target}.lib.gz"
    )


def test_v8_elsewhere_is_the_static_library_upstream_names_lib_a():
    name = CodexBrandedBuilder.v8_archive_name("aarch64-unknown-linux-gnu")
    assert name == f"librusty_v8_{builder_module.RUSTY_V8_PROFILE}_aarch64-unknown-linux-gnu.a.gz"


def test_a_windows_checkout_keeps_the_patches_and_shell_scripts_as_lf():
    """With core.autocrlf=true a CRLF patch no longer applies to the LF export, and bash reads the CR."""
    rules = (
        (Path(__file__).resolve().parent.parent / ".gitattributes")
        .read_text(encoding="utf-8")
        .splitlines()
    )
    assert "*.patch -text" in rules
    assert "*.sh text eol=lf" in rules


def test_a_windows_checkout_keeps_the_bytes_of_the_signed_file(tmp_path):
    """The signatures of the Signal bridge's tests are over the committed bytes (tracker #1341)."""
    repo = Path(__file__).resolve().parent.parent
    signed = "ragon-rs/signal/testdata/payload.txt"
    for name in (".gitattributes", signed):
        (tmp_path / name).parent.mkdir(parents=True, exist_ok=True)
        (tmp_path / name).write_bytes((repo / name).read_bytes())

    def git(*args):
        # core.autocrlf=true is the default of Git for Windows.
        subprocess.run(["git", "-c", "core.autocrlf=true", *args], cwd=tmp_path, check=True)

    git("init", "--quiet")
    git("add", ".")
    (tmp_path / signed).unlink()
    git("checkout-index", "--all")
    assert (tmp_path / signed).read_bytes() == (repo / signed).read_bytes()


@pytest.mark.skipif(not SUBMODULE_PRESENT, reason="codex submodule not checked out")
def test_the_remaining_codex_names_on_screen_say_ragon(tmp_path):
    # Found by driving the real TUI through every popup/inline slash command, an approval prompt,
    # each subcommand's --help and `exec`: the slash list said "exit Codex" and
    # "choose what Codex is allowed to do", /permissions warned "Codex can edit files outside this
    # workspace", and `ragon exec` labelled the model's replies "codex".
    assert CodexBrandedBuilder.prepare_source(str(tmp_path / "src"))
    rs = tmp_path / "src" / "codex-rs"
    popup = (rs / "tui" / "src" / "bottom_pane" / "command_popup.rs").read_text(encoding="utf-8")
    assert 'item.description().replace("Codex", "Ragon")' in popup
    permissions = (rs / "tui" / "src" / "chatwidget" / "permissions_menu.rs").read_text(
        encoding="utf-8"
    )
    assert "Ragon can edit files outside this workspace" in permissions
    exec_output = (rs / "exec" / "src" / "event_processor_with_human_output.rs").read_text(
        encoding="utf-8"
    )
    assert '"codex".style' not in exec_output and exec_output.count('"ragon".style') == 2
    # The frame drawn while ragon starts up has its own composer, built outside the one patch
    # 0001 renames; found by Codex's own PTY test, which waits for that placeholder.
    startup = (rs / "tui" / "src" / "startup_draft.rs").read_text(encoding="utf-8")
    assert '"Ask Codex to do anything"' not in startup and '"Ask Ragon to do anything"' in startup


def _sccache_on_path(tmp_path):
    """A stand-in sccache in a folder of its own, and an environment whose PATH finds it."""
    folder = tmp_path / "bin"
    sccache = _write_python_standin(folder, "sccache", "import sys\nsys.exit(0)\n")
    found = shutil.which("sccache", path=str(folder)) or str(sccache)
    return found, {"PATH": str(folder)}


@pytest.fixture
def real_compiler_cache(monkeypatch):
    from conftest import REAL_COMPILER_CACHE_ENVIRONMENT

    monkeypatch.setattr(
        CodexBrandedBuilder, "compiler_cache_environment", REAL_COMPILER_CACHE_ENVIRONMENT
    )


def test_builds_compile_through_sccache_when_it_is_installed(
    tmp_path, monkeypatch, real_compiler_cache
):
    sccache, environment = _sccache_on_path(tmp_path)
    started = []
    monkeypatch.setattr(
        CodexBrandedBuilder,
        "sccache_server_ready",
        classmethod(lambda cls, program, env: started.append((program, env)) or True),
    )
    added = CodexBrandedBuilder.compiler_cache_environment(environment)
    assert added["RUSTC_WRAPPER"] == sccache
    assert added["SCCACHE_CACHE_SIZE"] == "40G"
    assert added["SCCACHE_DIR"] == str(Path.home() / ".cache" / "sccache")
    assert added["SCCACHE_IGNORE_SERVER_IO_ERROR"] == "1"
    assert added["CARGO_INCREMENTAL"] == "0"
    # The server starts with the cap and the folder, which it reads only then.
    ((program, env),) = started
    assert program == sccache and env["SCCACHE_CACHE_SIZE"] == "40G"
    # A user's own folder and cap win.
    mine = CodexBrandedBuilder.compiler_cache_environment(
        {**environment, "SCCACHE_DIR": "/elsewhere", "SCCACHE_CACHE_SIZE": "5G"}
    )
    assert (mine["SCCACHE_DIR"], mine["SCCACHE_CACHE_SIZE"]) == ("/elsewhere", "5G")


@pytest.mark.parametrize("value", ["0", "off", "false", "no", "OFF"])
def test_sccache_is_switched_off_by_the_environment(
    tmp_path, monkeypatch, real_compiler_cache, value
):
    _sccache, environment = _sccache_on_path(tmp_path)
    monkeypatch.setattr(
        CodexBrandedBuilder, "sccache_server_ready", classmethod(lambda cls, p, e: True)
    )
    assert (
        CodexBrandedBuilder.compiler_cache_environment(
            {**environment, "DREAMFERENCE_SCCACHE": value}
        )
        == {}
    )


def test_without_sccache_or_with_a_wrapper_already_set_nothing_changes(
    tmp_path, monkeypatch, real_compiler_cache
):
    monkeypatch.setattr(
        CodexBrandedBuilder, "sccache_server_ready", classmethod(lambda cls, p, e: True)
    )
    # A release install or a CI runner: no sccache on PATH, the build as it always was.
    empty = tmp_path / "empty"
    empty.mkdir()
    assert CodexBrandedBuilder.compiler_cache_environment({"PATH": str(empty)}) == {}
    # A wrapper the caller chose is theirs.
    _sccache, environment = _sccache_on_path(tmp_path)
    assert (
        CodexBrandedBuilder.compiler_cache_environment({**environment, "RUSTC_WRAPPER": "mine"})
        == {}
    )


def test_a_server_that_does_not_start_means_a_build_without_the_cache(
    tmp_path, monkeypatch, real_compiler_cache
):
    _sccache, environment = _sccache_on_path(tmp_path)
    monkeypatch.setattr(
        CodexBrandedBuilder, "sccache_server_ready", classmethod(lambda cls, p, e: False)
    )
    assert CodexBrandedBuilder.compiler_cache_environment(environment) == {}


def test_the_server_probe_answers_from_the_exit_status(tmp_path):
    sccache, environment = _sccache_on_path(tmp_path)
    assert CodexBrandedBuilder.sccache_server_ready(sccache, environment) is True
    failing = _write_python_standin(tmp_path, "failing", "import sys\nsys.exit(2)\n")
    assert CodexBrandedBuilder.sccache_server_ready(str(failing), environment) is False
    assert CodexBrandedBuilder.sccache_server_ready(str(tmp_path / "missing"), environment) is False


def test_the_codex_and_crate_builds_take_the_compile_cache(tmp_path, monkeypatch):
    calls = []

    def fake_call(command, cwd=None, env=None):
        calls.append(env)
        return 1

    monkeypatch.setattr(
        CodexBrandedBuilder,
        "compiler_cache_environment",
        classmethod(lambda cls, environment: {"RUSTC_WRAPPER": "/x/sccache"}),
    )
    monkeypatch.setattr(DesktopInstaller, "install_rust", classmethod(lambda cls: True))
    monkeypatch.setattr(builder_module.subprocess, "call", fake_call)
    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(tmp_path / "install"))
    assert (
        CodexBrandedBuilder.build_crate(str(tmp_path), str(tmp_path / "cache"), "stamp", ("x",))
        is False
    )
    with (
        patch.object(builder_module, "BUILD_CACHE_DIR", str(tmp_path)),
        patch.object(CodexBrandedBuilder, "build_key", return_value="k"),
        patch.object(CodexBrandedBuilder, "prepare_source", return_value=True),
        patch.object(CodexBrandedBuilder, "fetch_rusty_v8", return_value={}),
        patch.object(CodexBrandedBuilder, "build_web_ui", return_value="/ui/dist"),
    ):
        assert CodexBrandedBuilder._build_locked() is False
    assert [env["RUSTC_WRAPPER"] for env in calls] == ["/x/sccache", "/x/sccache"]


def _fake_crate(tmp_path, monkeypatch, during_build=None):
    """A one-binary crate whose cargo build is faked; `during_build` runs while it compiles."""
    crate = tmp_path / "crate"
    (crate / "src").mkdir(parents=True)
    (crate / "src" / "main.rs").write_text("fn main() {}\n", encoding="utf-8")

    def fake_call(command, cwd=None, env=None):
        if during_build:
            during_build(crate)
        release = tmp_path / "cache" / "target" / "release"
        release.mkdir(parents=True, exist_ok=True)
        (release / "x").write_text("#!/bin/sh\n", encoding="utf-8")
        (release / "x").chmod(0o755)
        return 0

    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(tmp_path / "install"))
    monkeypatch.setattr(builder_module, "EXE_SUFFIX", "")
    monkeypatch.setattr(DesktopInstaller, "install_rust", classmethod(lambda cls: True))
    monkeypatch.setattr(CodexBrandedBuilder, "link_onto_path", classmethod(lambda cls: None))
    monkeypatch.setattr(builder_module.subprocess, "call", fake_call)
    return crate


def test_a_crate_edited_during_its_build_is_not_stamped_current(tmp_path, monkeypatch):
    # The binary was compiled from the source as it was when cargo started; an edit made while it
    # ran must leave the next run rebuilding, not stamp the old binary with the new key.
    crate = _fake_crate(
        tmp_path,
        monkeypatch,
        lambda crate: (crate / "src" / "main.rs").write_text(
            "fn main() { 1; }\n", encoding="utf-8"
        ),
    )
    assert (
        CodexBrandedBuilder.build_crate(str(crate), str(tmp_path / "cache"), "stamp", ("x",))
        is True
    )
    assert not CodexBrandedBuilder.crate_is_current(str(crate), "stamp", ("x",))


def test_a_crate_install_leaves_another_installs_staging_file_alone(tmp_path, monkeypatch):
    # Crate builds run outside the Codex build's lock: two `ragon-admin` processes installing the
    # same binary must not copy into, or rename away, each other's staging file.
    crate = _fake_crate(tmp_path, monkeypatch)
    bin_dir = tmp_path / "install" / "bin"
    bin_dir.mkdir(parents=True)
    (bin_dir / ".x.new").write_text("another install's copy", encoding="utf-8")
    assert (
        CodexBrandedBuilder.build_crate(str(crate), str(tmp_path / "cache"), "stamp", ("x",))
        is True
    )
    assert (bin_dir / ".x.new").read_text(encoding="utf-8") == "another install's copy"
    assert (bin_dir / "x").read_text(encoding="utf-8") == "#!/bin/sh\n"


def test_a_directory_named_like_a_crate_binary_is_not_current(tmp_path, monkeypatch):
    # The stamped check took any path with the execute bit, a directory included; the unstamped
    # one (binaries_installed) asks for a file.
    crate = _fake_crate(tmp_path, monkeypatch)
    assert (
        CodexBrandedBuilder.build_crate(str(crate), str(tmp_path / "cache"), "stamp", ("x",))
        is True
    )
    binary = tmp_path / "install" / "bin" / "x"
    binary.unlink()
    binary.mkdir()
    assert not CodexBrandedBuilder.crate_is_current(str(crate), "stamp", ("x",))


def test_a_failed_crate_copy_leaves_no_staging_file(tmp_path, monkeypatch):
    # Each install stages under a name of its own, so a copy that failed (a full disk) left one
    # more partial binary in bin/ every time.
    crate = _fake_crate(tmp_path, monkeypatch)

    def full_disk(source, target):
        Path(target).write_text("half a bin", encoding="utf-8")
        raise OSError(28, "No space left on device")

    monkeypatch.setattr(builder_module.shutil, "copy2", full_disk)
    with pytest.raises(OSError):
        CodexBrandedBuilder.build_crate(str(crate), str(tmp_path / "cache"), "stamp", ("x",))
    assert list((tmp_path / "install" / "bin").iterdir()) == []


def test_linking_leaves_another_links_staging_link_alone(tmp_path):
    link = tmp_path / "bin" / "ragon"
    link.parent.mkdir()
    staging = tmp_path / "bin" / "ragon.new"
    staging.symlink_to("/another/process")
    CodexBrandedBuilder._link("/install/ragon", str(link))
    assert link.readlink() == Path("/install/ragon")
    assert staging.readlink() == Path("/another/process")


def test_a_second_build_waits_for_the_lock_and_stops_if_the_first_one_built_ragon(
    tmp_path, monkeypatch
):
    # specs/DREAMFERENCE_RAGON_CODEX.md §2 step 0: the build takes `.build.lock`, and re-checks
    # after waiting, so a build that waited on another finishes at once.
    current = iter([False, True])
    locked = []
    monkeypatch.setattr(builder_module, "BUILD_CACHE_DIR", str(tmp_path / "cache"))
    monkeypatch.setattr(CodexBrandedBuilder, "is_current", classmethod(lambda cls: next(current)))
    monkeypatch.setattr(
        CodexBrandedBuilder,
        "_lock_exclusive",
        classmethod(lambda cls, handle: locked.append(handle.name)),
    )
    monkeypatch.setattr(
        CodexBrandedBuilder, "_build_locked", classmethod(lambda cls: pytest.fail("built twice"))
    )
    assert CodexBrandedBuilder._build_codex() is True
    assert locked == [str(tmp_path / "cache" / ".build.lock")]


@pytest.mark.skipif(os.name == "nt", reason="flock is POSIX")
def test_a_held_build_lock_is_waited_for_and_said_so(tmp_path, monkeypatch, capsys):
    import fcntl

    calls = []

    def flock(handle, operation):
        calls.append(operation)
        if operation & fcntl.LOCK_NB:
            raise BlockingIOError

    monkeypatch.setattr(fcntl, "flock", flock)
    with Path(tmp_path / ".build.lock").open("w", encoding="utf-8") as lock:
        CodexBrandedBuilder._lock_exclusive(lock)
    assert calls == [fcntl.LOCK_EX | fcntl.LOCK_NB, fcntl.LOCK_EX]
    assert "Another ragon build is running" in capsys.readouterr().out


def _stand_in_export(tmp_path, monkeypatch, patch_text):
    """A stand-in submodule, launcher crate and one patch, wired into the builder."""

    def git(*args, cwd):
        subprocess.run(
            ["git", "-c", "user.name=test", "-c", "user.email=test@example.invalid", *args],
            cwd=cwd,
            check=True,
            capture_output=True,
        )

    submodule = tmp_path / "codex"
    (submodule / "codex-rs").mkdir(parents=True)
    (submodule / "codex-rs" / "main.rs").write_text("codex\n", newline="\n", encoding="utf-8")
    git("init", "-q", cwd=submodule)
    git("add", "-A", cwd=submodule)
    git("commit", "-q", "-m", "pin", cwd=submodule)
    commit = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=submodule, capture_output=True, text=True
    ).stdout.strip()
    patch_file = tmp_path / "0001-brand.patch"
    patch_file.write_text(patch_text, newline="\n", encoding="utf-8")
    crate = tmp_path / "ragon-rs"
    (crate / "src").mkdir(parents=True)
    (crate / "src" / "lib.rs").write_text("// launcher\n", encoding="utf-8")
    monkeypatch.setattr(builder_module, "CODEX_SUBMODULE_DIR", str(submodule))
    monkeypatch.setattr(builder_module, "RAGON_CRATE_DIR", str(crate))
    monkeypatch.setattr(CodexBrandedBuilder, "source_commit", classmethod(lambda cls: commit))
    monkeypatch.setattr(CodexBrandedBuilder, "patches", classmethod(lambda cls: [str(patch_file)]))
    monkeypatch.setattr(
        CodexBrandedBuilder, "stamp_version", classmethod(lambda cls, manifest, version: True)
    )
    return crate


def test_the_launcher_is_copied_into_the_export_with_fresh_mtimes(tmp_path, monkeypatch):
    # §2 step 2: a plain copy, so Cargo never takes an edited launcher file as already compiled.
    crate = _stand_in_export(
        tmp_path,
        monkeypatch,
        "diff --git a/codex-rs/main.rs b/codex-rs/main.rs\n"
        "--- a/codex-rs/main.rs\n+++ b/codex-rs/main.rs\n@@ -1 +1 @@\n-codex\n+ragon\n",
    )
    os.utime(crate / "src" / "lib.rs", (1_000_000, 1_000_000))
    assert CodexBrandedBuilder.prepare_source(str(tmp_path / "export"))
    copied = tmp_path / "export" / "codex-rs" / "ragon" / "src" / "lib.rs"
    assert copied.read_text(encoding="utf-8") == "// launcher\n"
    assert copied.stat().st_mtime > 1_000_000


def test_a_patch_that_does_not_fit_stops_the_export_and_names_the_release_tag(
    tmp_path, monkeypatch, capsys
):
    # §2 step 3: each patch is checked before it is applied; one that does not fit names the tag.
    _stand_in_export(
        tmp_path,
        monkeypatch,
        "diff --git a/codex-rs/main.rs b/codex-rs/main.rs\n"
        "--- a/codex-rs/main.rs\n+++ b/codex-rs/main.rs\n@@ -1 +1 @@\n-upstream\n+ragon\n",
    )
    assert CodexBrandedBuilder.prepare_source(str(tmp_path / "export")) is False
    out = capsys.readouterr().out
    assert "0001-brand.patch does not apply" in out
    assert builder_module.CODEX_RELEASE_TAG in out
    assert (tmp_path / "export" / "codex-rs" / "main.rs").read_text(encoding="utf-8") == "codex\n"


V8_TARGET = "x86_64-unknown-linux-gnu"
V8_CHECKSUMS = f"rusty_v8_{builder_module.RUSTY_V8_PROFILE}_{V8_TARGET}.sha256"
V8_ARCHIVE = f"librusty_v8_{builder_module.RUSTY_V8_PROFILE}_{V8_TARGET}.a.gz"
V8_BINDING = f"src_binding_{builder_module.RUSTY_V8_PROFILE}_{V8_TARGET}.rs"


def _digest(data: bytes) -> str:
    import hashlib

    return hashlib.sha256(data).hexdigest()


def _v8_release(tmp_path, monkeypatch, served=None, manifest_returncode=0, manifest=None):
    """A stand-in export, submodule manifest and release server for `fetch_rusty_v8`.

    `served` maps a file name to the bytes the release serves; by default every file matches its
    pinned digest. Returns the export directory, the manifest paths `git show` was asked for, and
    the names that were downloaded.
    """
    honest = {V8_ARCHIVE: b"v8 archive", V8_BINDING: b"// v8 bindings"}
    # Upstream writes some checksum files with CRLF and a `*` (binary mode) before the name.
    honest[V8_CHECKSUMS] = (
        f"{_digest(honest[V8_ARCHIVE])} *{V8_ARCHIVE}\r\n{_digest(honest[V8_BINDING])}  {V8_BINDING}\r\n"
    ).encode()
    files = {**honest, **(served or {})}
    if manifest is None:
        manifest = (
            f"{'0' * 64}  rusty_v8_{builder_module.RUSTY_V8_PROFILE}_aarch64-apple-darwin.sha256\n"
            f"{_digest(honest[V8_CHECKSUMS])}  {V8_CHECKSUMS}\n"
        )
    export = tmp_path / "export"
    (export / "codex-rs").mkdir(parents=True)
    (export / "codex-rs" / "Cargo.toml").write_text(
        '[workspace.dependencies]\nrusty_v8 = "=9.9.9"\nv8 = "=146.4.0"\n', encoding="utf-8"
    )
    shown, downloaded = [], []

    def run(command, **kwargs):
        shown.append(command[-1])
        return subprocess.CompletedProcess(command, manifest_returncode, stdout=manifest, stderr="")

    def download(cls, url, path):
        name = url.rsplit("/", 1)[-1]
        downloaded.append(name)
        assert url == f"{builder_module.RUSTY_V8_RELEASE_URL.format(version='146.4.0')}/{name}"
        if name not in files:
            raise OSError(f"404 {name}")
        Path(path).write_bytes(files[name])

    monkeypatch.setattr(builder_module, "BUILD_CACHE_DIR", str(tmp_path / "cache"))
    monkeypatch.setattr(CodexBrandedBuilder, "host_target", classmethod(lambda cls: V8_TARGET))
    monkeypatch.setattr(CodexBrandedBuilder, "download", classmethod(download))
    monkeypatch.setattr(builder_module.subprocess, "run", run)
    return str(export), shown, downloaded


def test_the_prebuilt_v8_is_verified_through_the_manifest_the_submodule_pins(tmp_path, monkeypatch):
    # The chain of trust: the manifest committed in the submodule pins the per-target checksum
    # file, and that file pins the archive and its bindings. Each lands in a per-version cache.
    export, shown, downloaded = _v8_release(tmp_path, monkeypatch)
    env = CodexBrandedBuilder.fetch_rusty_v8(export)
    assert shown == ["HEAD:third_party/v8/rusty_v8_146_4_0_release_manifests.sha256"]
    assert downloaded == [V8_CHECKSUMS, V8_ARCHIVE, V8_BINDING]
    cache = tmp_path / "cache" / "rusty_v8" / "146.4.0"
    assert env == {
        "RUSTY_V8_ARCHIVE": str(cache / V8_ARCHIVE),
        "RUSTY_V8_SRC_BINDING_PATH": str(cache / V8_BINDING),
    }
    assert Path(env["RUSTY_V8_ARCHIVE"]).read_bytes() == b"v8 archive"
    assert Path(env["RUSTY_V8_SRC_BINDING_PATH"]).read_bytes() == b"// v8 bindings"


@pytest.mark.parametrize(
    "returncode, listed",
    [(128, True), (0, False)],
    ids=["git-show-failed", "target-not-pinned"],
)
def test_no_v8_is_fetched_without_a_pinned_checksum_for_this_target(
    tmp_path, monkeypatch, returncode, listed
):
    manifest = f"{'1' * 64}  {V8_CHECKSUMS}\n" if listed else f"{'1' * 64}  other.sha256\n"
    export, _, downloaded = _v8_release(
        tmp_path, monkeypatch, manifest_returncode=returncode, manifest=manifest
    )
    assert CodexBrandedBuilder.fetch_rusty_v8(export) is None
    assert downloaded == []


@pytest.mark.parametrize("tampered", [V8_CHECKSUMS, V8_ARCHIVE, V8_BINDING])
def test_a_v8_file_that_does_not_match_its_pin_is_discarded(tmp_path, monkeypatch, tampered):
    # A swapped checksum file vouches for a swapped archive; neither may reach Cargo or the cache.
    evil = b"not v8"
    served = {tampered: evil}
    if tampered == V8_CHECKSUMS:
        served = {
            V8_ARCHIVE: evil,
            V8_CHECKSUMS: f"{_digest(evil)}  {V8_ARCHIVE}\n{_digest(b'// v8 bindings')}  {V8_BINDING}\n".encode(),
        }
    export, _, downloaded = _v8_release(tmp_path, monkeypatch, served=served)
    assert CodexBrandedBuilder.fetch_rusty_v8(export) is None
    assert tampered in downloaded
    assert not (tmp_path / "cache" / "rusty_v8" / "146.4.0" / tampered).exists()


def test_a_cached_v8_file_is_reused_only_while_it_still_matches(tmp_path, monkeypatch):
    export, _, downloaded = _v8_release(tmp_path, monkeypatch)
    first = CodexBrandedBuilder.fetch_rusty_v8(export)
    assert CodexBrandedBuilder.fetch_rusty_v8(export) == first
    assert downloaded == [V8_CHECKSUMS, V8_ARCHIVE, V8_BINDING]

    # A cached archive changed on disk is fetched again, never handed to Cargo as it is.
    Path(first["RUSTY_V8_ARCHIVE"]).write_bytes(b"changed on disk")
    assert CodexBrandedBuilder.fetch_rusty_v8(export) == first
    assert downloaded[3:] == [V8_ARCHIVE]
    assert Path(first["RUSTY_V8_ARCHIVE"]).read_bytes() == b"v8 archive"


def test_a_failed_v8_download_stops_the_fetch(tmp_path, monkeypatch):
    def offline(cls, url, path):
        raise TimeoutError("timed out")

    export, _, _ = _v8_release(tmp_path, monkeypatch)
    monkeypatch.setattr(CodexBrandedBuilder, "download", classmethod(offline))
    assert CodexBrandedBuilder.fetch_rusty_v8(export) is None


def test_a_missing_v8_pin_in_the_export_stops_the_fetch(tmp_path, monkeypatch, capsys):
    export, shown, downloaded = _v8_release(tmp_path, monkeypatch)
    (Path(export) / "codex-rs" / "Cargo.toml").write_text(
        "[workspace.dependencies]\n", encoding="utf-8"
    )
    assert CodexBrandedBuilder.fetch_rusty_v8(export) is None
    assert shown == []
    assert downloaded == []
    assert "Could not find the v8 version pinned" in capsys.readouterr().out


@pytest.mark.parametrize("missing", [V8_ARCHIVE, V8_BINDING])
def test_a_checksum_file_that_omits_a_v8_file_stops_the_fetch(tmp_path, monkeypatch, missing):
    kept = V8_BINDING if missing == V8_ARCHIVE else V8_ARCHIVE
    checksums = f"{'2' * 64}  {kept}\n".encode()
    export, _, downloaded = _v8_release(
        tmp_path,
        monkeypatch,
        served={V8_CHECKSUMS: checksums},
        manifest=f"{_digest(checksums)}  {V8_CHECKSUMS}\n",
    )
    assert CodexBrandedBuilder.fetch_rusty_v8(export) is None
    assert downloaded == [V8_CHECKSUMS]


def test_the_build_key_changes_with_the_lockfile_and_the_profile_overrides(tmp_path, monkeypatch):
    lockfile = tmp_path / "Cargo.lock"
    lockfile.write_text("one", encoding="utf-8")
    monkeypatch.setattr(builder_module, "CODEX_LOCKFILE", str(lockfile))
    monkeypatch.setattr(CodexBrandedBuilder, "source_commit", classmethod(lambda cls: "a" * 40))
    first = CodexBrandedBuilder.build_key()
    lockfile.write_text("two", encoding="utf-8")
    second = CodexBrandedBuilder.build_key()
    assert second != first
    monkeypatch.setitem(
        builder_module.RELEASE_PROFILE_OVERRIDES, "CARGO_PROFILE_RELEASE_LTO", "fat"
    )
    assert CodexBrandedBuilder.build_key() != second


def test_the_build_key_changes_when_a_launcher_file_is_renamed(tmp_path, monkeypatch):
    # A module's path is part of the crate as much as its text is.
    crate = tmp_path / "ragon-rs"
    (crate / "src").mkdir(parents=True)
    (crate / "src" / "a.rs").write_text("// same", encoding="utf-8")
    monkeypatch.setattr(builder_module, "RAGON_CRATE_DIR", str(crate))
    monkeypatch.setattr(CodexBrandedBuilder, "source_commit", classmethod(lambda cls: "a" * 40))
    first = CodexBrandedBuilder.build_key()
    (crate / "src" / "a.rs").rename(crate / "src" / "b.rs")
    assert CodexBrandedBuilder.build_key() != first


def _installed_ragon(tmp_path, monkeypatch, key="k"):
    """`ragon` and its code-mode host installed under a stamp for `key`, nothing else required."""
    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(tmp_path))
    monkeypatch.setattr(builder_module, "BUILDS_RESCUE", False)
    monkeypatch.setattr(builder_module, "BUILDS_SIGNAL", False)
    monkeypatch.setattr(builder_module, "BUILDS_DELEGATE", False)
    monkeypatch.setattr(builder_module, "BUILDS_MONITOR", False)
    monkeypatch.setattr(builder_module, "BUILDS_AUTOMATIONS_RUNNER", False)
    monkeypatch.setattr(builder_module, "BUILDS_AUTOMATIONS_CLI", False)
    monkeypatch.setattr(builder_module, "BUILDS_RESCUE", False)
    monkeypatch.setattr(builder_module, "BUILDS_WATCHDOG", False)
    monkeypatch.setattr(builder_module, "BUILDS_EXPORT", False)
    monkeypatch.setattr(builder_module, "BUILDS_NAME", False)
    monkeypatch.setattr(builder_module, "BUILDS_PROFILE", False)
    monkeypatch.setattr(CodexBrandedBuilder, "build_key", classmethod(lambda cls: key))
    (tmp_path / "build-key").write_text("k\n", encoding="utf-8")
    for name in ("ragon", "codex-code-mode-host"):
        path = tmp_path / "bin" / (name + builder_module.EXE_SUFFIX)
        path.parent.mkdir(exist_ok=True)
        path.write_text("#!/bin/sh\n", encoding="utf-8")
        path.chmod(0o755)
    return tmp_path / "bin" / ("codex-code-mode-host" + builder_module.EXE_SUFFIX)


def test_ragon_is_current_only_under_a_stamp_for_its_inputs(tmp_path, monkeypatch):
    _installed_ragon(tmp_path, monkeypatch)
    assert CodexBrandedBuilder.is_current() is True
    (tmp_path / "build-key").write_text("built from older patches\n", encoding="utf-8")
    assert CodexBrandedBuilder.is_current() is False
    (tmp_path / "build-key").unlink()
    assert CodexBrandedBuilder.is_current() is False


@pytest.mark.parametrize("damage", ["missing", "not-executable"])
def test_ragon_without_a_runnable_code_mode_host_is_not_current(tmp_path, monkeypatch, damage):
    if damage == "not-executable" and builder_module.IS_WINDOWS:
        pytest.skip("Windows NTFS has no POSIX execute permission bit")
    host = _installed_ragon(tmp_path, monkeypatch)
    if damage == "missing":
        host.unlink()
    else:
        host.chmod(0o644)
    assert CodexBrandedBuilder.is_current() is False


def test_a_release_install_is_current_only_with_both_binaries_runnable(tmp_path, monkeypatch):
    # Without a checkout there is no stamp to compare, so the installed binaries are all there is.
    monkeypatch.setattr(CodexBrandedBuilder, "has_source", classmethod(lambda cls: False))
    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(tmp_path))
    assert CodexBrandedBuilder.is_current() is False
    (tmp_path / "bin").mkdir()
    for name in ("ragon", "codex-code-mode-host"):
        binary = tmp_path / "bin" / (name + builder_module.EXE_SUFFIX)
        binary.write_text("#!/bin/sh\n", encoding="utf-8")
        binary.chmod(0o755)
        assert CodexBrandedBuilder.is_current() is (name == "codex-code-mode-host")
    if not builder_module.IS_WINDOWS:
        (tmp_path / "bin" / "codex-code-mode-host").chmod(0o644)
        assert CodexBrandedBuilder.is_current() is False


def test_a_checkout_needs_both_the_patch_series_and_the_launcher_crate(tmp_path, monkeypatch):
    monkeypatch.setattr(builder_module, "CODEX_PATCH_DIR", str(tmp_path / "patches"))
    monkeypatch.setattr(builder_module, "RAGON_CRATE_DIR", str(tmp_path / "ragon-rs"))
    (tmp_path / "patches").mkdir()
    assert CodexBrandedBuilder.has_source() is False
    (tmp_path / "ragon-rs").mkdir()
    assert CodexBrandedBuilder.has_source() is True
    (tmp_path / "patches").rmdir()
    assert CodexBrandedBuilder.has_source() is False


@pytest.mark.parametrize(
    "returncode, codex_rs", [(0, False), (128, True)], ids=["no-codex-rs", "no-commit"]
)
def test_the_submodule_is_checked_out_only_with_a_commit_and_codex_rs(
    tmp_path, monkeypatch, returncode, codex_rs
):
    if codex_rs:
        (tmp_path / "codex-rs").mkdir()
    monkeypatch.setattr(builder_module, "CODEX_SUBMODULE_DIR", str(tmp_path))
    monkeypatch.setattr(
        builder_module.subprocess,
        "run",
        lambda command, **kwargs: subprocess.CompletedProcess(
            command, returncode, "a" * 40 + "\n", ""
        ),
    )
    assert CodexBrandedBuilder.source_commit() is None
    assert CodexBrandedBuilder.build_key() is None


def test_without_the_submodule_nothing_is_exported(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(CodexBrandedBuilder, "source_commit", classmethod(lambda cls: None))
    assert CodexBrandedBuilder.prepare_source(str(tmp_path / "export")) is False
    assert "git submodule update --init codex" in capsys.readouterr().out
    assert not (tmp_path / "export").exists()


@pytest.mark.parametrize("failure", ["git-archive", "unpack"])
def test_a_failed_export_is_not_built(stand_in_codex, tmp_path, monkeypatch, failure):
    # Either half failing leaves a partial tree; with no patches to trip over, only the check stops it.
    def extract(cls, stream, destination):
        stream.read()
        return failure == "git-archive"

    if failure == "git-archive":
        monkeypatch.setattr(CodexBrandedBuilder, "source_commit", classmethod(lambda cls: "f" * 40))
    monkeypatch.setattr(CodexBrandedBuilder, "extract_archive", classmethod(extract))
    monkeypatch.setattr(CodexBrandedBuilder, "patches", classmethod(lambda cls: []))
    assert CodexBrandedBuilder.prepare_source(str(tmp_path / "export")) is False


def test_the_launchers_own_build_output_is_not_exported(stand_in_codex, tmp_path):
    (tmp_path / "ragon-rs" / "target" / "release").mkdir(parents=True)
    (tmp_path / "ragon-rs" / "target" / "release" / "ragon").write_text(
        "a stale binary", encoding="utf-8"
    )
    (tmp_path / "ragon-rs" / "Cargo.toml").write_text("[package]\n", encoding="utf-8")
    assert CodexBrandedBuilder.prepare_source(str(tmp_path / "export"))
    launcher = tmp_path / "export" / builder_module.RAGON_CRATE_DEST
    assert (launcher / "Cargo.toml").is_file()
    assert not (launcher / "target").exists()


def test_a_patch_that_checks_clean_but_fails_to_apply_stops_the_export(
    stand_in_codex, tmp_path, monkeypatch
):
    def git_apply(cls, source_dir, *args):
        return subprocess.CompletedProcess(["git", "apply", *args], 0 if "--check" in args else 1)

    monkeypatch.setattr(CodexBrandedBuilder, "git_apply", classmethod(git_apply))
    with pytest.raises(subprocess.CalledProcessError):
        CodexBrandedBuilder.prepare_source(str(tmp_path / "export"))


def test_an_export_whose_version_cannot_be_stamped_is_not_built(
    stand_in_codex, tmp_path, monkeypatch
):
    monkeypatch.setattr(
        CodexBrandedBuilder, "stamp_version", classmethod(lambda cls, manifest, version: False)
    )
    assert CodexBrandedBuilder.prepare_source(str(tmp_path / "export")) is False


def test_git_apply_drops_an_inherited_repository_and_stops_at_the_export(tmp_path, monkeypatch):
    # A hook or a `git` alias that exported GIT_DIR would point every patch at another repository.
    seen = {}

    def run(command, cwd=None, env=None, check=False):
        seen.update(command=command, cwd=cwd, env=env)
        return subprocess.CompletedProcess(command, 0)

    monkeypatch.setenv("GIT_DIR", str(tmp_path / "other" / ".git"))
    monkeypatch.setenv("GIT_WORK_TREE", str(tmp_path / "other"))
    monkeypatch.setattr(builder_module.subprocess, "run", run)
    export = tmp_path / "work" / "export"
    export.mkdir(parents=True)
    CodexBrandedBuilder.git_apply(str(export), "--check", "0001.patch")
    assert seen["command"] == ["git", "apply", "--check", "0001.patch"]
    assert seen["cwd"] == str(export)
    assert "GIT_DIR" not in seen["env"] and "GIT_WORK_TREE" not in seen["env"]
    assert seen["env"]["GIT_CEILING_DIRECTORIES"] == str((tmp_path / "work").resolve())


@pytest.mark.parametrize("version", ["0.9", "1", '0.9.1"\nbuild = "evil.rs', "0.9.1 "])
def test_only_a_full_cargo_version_is_stamped(tmp_path, version):
    # The version is written into the manifest as it is, so anything after it would be TOML too.
    manifest = tmp_path / "Cargo.toml"
    manifest.write_text('[workspace.package]\nversion = "0.158.0"\n', encoding="utf-8")
    assert CodexBrandedBuilder.stamp_version(str(manifest), version) is False
    assert manifest.read_text(encoding="utf-8") == '[workspace.package]\nversion = "0.158.0"\n'


def test_the_version_is_stamped_only_inside_workspace_package(tmp_path):
    manifest = tmp_path / "Cargo.toml"
    text = '[workspace.package]\nedition = "2024"\n\n[package]\nname = "x"\nversion = "0.0.1"\n'
    manifest.write_text(text, encoding="utf-8")
    assert CodexBrandedBuilder.stamp_version(str(manifest), "0.9.1") is False
    assert manifest.read_text(encoding="utf-8") == text

    # Keys that end in "version" stay as they are.
    manifest.write_text(
        '[workspace.package]\nrust-version = "1.85"\nversion = "0.158.0"\n', encoding="utf-8"
    )
    assert CodexBrandedBuilder.stamp_version(str(manifest), "0.9.1") is True
    assert (
        manifest.read_text(encoding="utf-8")
        == '[workspace.package]\nrust-version = "1.85"\nversion = "0.9.1"\n'
    )


def _tar(*members):
    import io
    import tarfile

    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w") as archive:
        for name, target in members:
            info = tarfile.TarInfo(name)
            if target is None:
                info.size = 4
                archive.addfile(info, io.BytesIO(b"text"))
            else:
                info.type, info.linkname = tarfile.SYMTYPE, target
                archive.addfile(info)
    buffer.seek(0)
    return buffer


@pytest.mark.parametrize("windows", [False, True])
def test_the_export_keeps_its_symbolic_links_except_on_windows(tmp_path, monkeypatch, windows):
    monkeypatch.setattr(builder_module, "IS_WINDOWS", windows)
    stream = _tar(("codex-rs/LICENSE.txt", None), ("codex-rs/LICENSE", "LICENSE.txt"))
    assert CodexBrandedBuilder.extract_archive(stream, str(tmp_path)) is True
    assert (tmp_path / "codex-rs" / "LICENSE.txt").read_text(encoding="utf-8") == "text"
    assert (tmp_path / "codex-rs" / "LICENSE").is_symlink() is not windows


def test_an_export_that_cannot_be_written_is_reported_not_raised(tmp_path, capsys):
    (tmp_path / "codex-rs").write_text("a file where the tree's directory goes", encoding="utf-8")
    assert (
        CodexBrandedBuilder.extract_archive(_tar(("codex-rs/main.rs", None)), str(tmp_path))
        is False
    )
    assert "Could not unpack the exported source" in capsys.readouterr().out


def _codex_build(tmp_path, monkeypatch, **steps):
    """`_build_locked` with every step before and around cargo replaced; `steps` override one.

    Returns the cargo calls and the number of times the links were refreshed.
    """
    calls, linked = [], []
    release = tmp_path / "cache" / "target" / "release"

    def cargo(command, cwd=None, env=None):
        calls.append((command, env))
        release.mkdir(parents=True, exist_ok=True)
        for name in [command[i + 1] for i, arg in enumerate(command) if arg == "--bin"]:
            (release / name).write_text(f"built {name}", encoding="utf-8")
            (release / name).chmod(0o755)
        return 0

    defaults = {
        "install_rust": True,
        "build_key": "k",
        "prepare_source": True,
        "fetch_rusty_v8": {"RUSTY_V8_ARCHIVE": "a", "RUSTY_V8_SRC_BINDING_PATH": "b"},
        "build_web_ui": "/ui/dist",
    }
    result = {**defaults, **steps}
    monkeypatch.setattr(builder_module, "BUILD_CACHE_DIR", str(tmp_path / "cache"))
    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(tmp_path / "install"))
    monkeypatch.setattr(builder_module, "BUILDS_RESCUE", False)
    monkeypatch.setattr(builder_module, "BUILDS_SIGNAL", True)
    monkeypatch.setattr(builder_module, "BUILDS_DELEGATE", True)
    monkeypatch.setattr(builder_module, "BUILDS_MONITOR", True)
    monkeypatch.setattr(builder_module, "BUILDS_AUTOMATIONS_RUNNER", True)
    monkeypatch.setattr(builder_module, "BUILDS_AUTOMATIONS_CLI", True)
    monkeypatch.setattr(builder_module, "IS_WINDOWS", False)
    monkeypatch.setattr(builder_module, "EXE_SUFFIX", "")
    monkeypatch.setenv("CARGO_TARGET_DIR", str(tmp_path / "elsewhere"))
    monkeypatch.setattr(
        DesktopInstaller,
        "install_rust",
        classmethod(lambda cls: result["install_rust"]),
    )
    monkeypatch.setattr(
        CodexBrandedBuilder, "build_key", classmethod(lambda cls: result["build_key"])
    )
    for name in ("prepare_source", "fetch_rusty_v8"):
        monkeypatch.setattr(
            CodexBrandedBuilder, name, classmethod(lambda cls, source_dir, name=name: result[name])
        )
    monkeypatch.setattr(
        CodexBrandedBuilder, "build_web_ui", classmethod(lambda cls: result["build_web_ui"])
    )
    monkeypatch.setattr(
        CodexBrandedBuilder, "compiler_cache_environment", classmethod(lambda cls, env: {})
    )
    monkeypatch.setattr(
        CodexBrandedBuilder, "link_onto_path", classmethod(lambda cls: linked.append(1))
    )
    monkeypatch.setattr(builder_module.subprocess, "call", cargo)
    return calls, linked


def test_codex_build_includes_ragon_profile():
    command: list[str] = []
    installed: list[tuple[str, str]] = []
    CodexBrandedBuilder._add_extra_binaries(command, installed, {})
    assert ("ragon-profile", "ragon-profile") in installed
    assert ["-p", "ragon-profile", "--bin", "ragon-profile"] in [
        command[index : index + 4] for index in range(len(command) - 3)
    ]


def test_codex_export_includes_ragon_profile(tmp_path):
    workspace = tmp_path / "codex-rs" / "Cargo.toml"
    profile = workspace.parent / "ragon" / "profile" / "Cargo.toml"
    profile.parent.mkdir(parents=True)
    profile.touch()
    workspace.write_text("[workspace]\nmembers = [\n]\n", encoding="utf-8")

    CodexBrandedBuilder._include_exported_leaf_members(str(tmp_path))

    assert "ragon/profile" in tomllib.loads(workspace.read_text())["workspace"]["members"]


def _a_shell_set_up_for_the_upstream_tests(monkeypatch):
    for name in ("RAGON_UPSTREAM_TESTS", "CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS"):
        monkeypatch.setenv(name, "true")


def _names_left_for_cargo(env):
    return sorted({"RAGON_UPSTREAM_TESTS", "CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS"} & set(env))


def test_a_codex_build_leaves_out_the_test_settings_of_the_shell(tmp_path, monkeypatch):
    _a_shell_set_up_for_the_upstream_tests(monkeypatch)
    calls, _ = _codex_build(tmp_path, monkeypatch)
    assert CodexBrandedBuilder._build_locked() is True
    assert [_names_left_for_cargo(env) for _, env in calls] == [[], [], []]


def test_a_crate_build_leaves_out_the_test_settings_of_the_shell(tmp_path, monkeypatch):
    _a_shell_set_up_for_the_upstream_tests(monkeypatch)
    left = []

    def cargo(command, cwd=None, env=None):
        left.append(_names_left_for_cargo(env))
        return 1

    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(tmp_path / "install"))
    monkeypatch.setattr(builder_module, "WEB_BUILD_CACHE_DIR", str(tmp_path / "cache"))
    monkeypatch.setattr(DesktopInstaller, "install_rust", classmethod(lambda cls: True))
    monkeypatch.setattr(builder_module.subprocess, "call", cargo)
    assert CodexBrandedBuilder.build_web_tools() is False
    assert left == [[]]


def test_a_codex_build_installs_every_binary_under_its_name_and_stamps_the_key(
    tmp_path, monkeypatch
):
    calls, linked = _codex_build(tmp_path, monkeypatch)
    assert CodexBrandedBuilder._build_locked() is True
    ((command, env), (runner_command, runner_env), (cli_command, cli_env)) = calls
    # The lock pins the third-party crates, but stamp_version rewrites the workspace's own entries.
    assert "--locked" not in command
    assert command[command.index("codex-code-mode-host") - 1] == "-p"
    assert "CARGO_TARGET_DIR" not in env
    assert runner_command[runner_command.index("--bin") + 1] == "ragon-automation-run-one"
    assert runner_env["AGREED_INTERFACE"] == "ragon-rs-automations@1"
    assert runner_env["AGREED_INTERFACE_IMPL"] == "real"
    assert runner_env["RAGON_AUTOMATIONS_REAL_SRC"].endswith(
        str(Path("codex-rs") / "ragon" / "automations" / "src")
    )
    assert cli_command[cli_command.index("--bin") + 1] == "ragon-automations"
    assert cli_env["AGREED_INTERFACE"] == "ragon-rs-automations@1"
    assert cli_env["AGREED_INTERFACE_IMPL"] == "real"
    assert cli_env["RAGON_AUTOMATIONS_REAL_SRC"].endswith(
        str(Path("codex-rs") / "ragon" / "automations" / "src")
    )
    bin_dir = tmp_path / "install" / "bin"
    # Cargo's `codex` is installed as `ragon`; nothing named codex is put on the machine.
    assert (bin_dir / "ragon").read_text(encoding="utf-8") == "built codex"
    assert not (bin_dir / "codex").exists()
    for name in (
        "codex-code-mode-host",
        "ragon-signal",
        "ragon-delegate",
        "ragon-node-monitor",
        "ragon-automation-run-one",
        "ragon-automations",
        "ragon-profile",
    ):
        assert (bin_dir / name).read_text(encoding="utf-8") == f"built {name}"
        assert os.access(bin_dir / name, os.X_OK)
    assert (tmp_path / "install" / "build-key").read_text(encoding="utf-8") == "k\n"
    assert linked == [1]
    assert CodexBrandedBuilder.is_current() is True


@pytest.mark.parametrize(
    "step, value",
    [
        ("install_rust", False),
        ("build_key", None),
        ("prepare_source", False),
        ("fetch_rusty_v8", None),
    ],
)
def test_a_codex_build_stops_before_cargo_when_a_step_fails(tmp_path, monkeypatch, step, value):
    calls, linked = _codex_build(tmp_path, monkeypatch, **{step: value})
    assert CodexBrandedBuilder._build_locked() is False
    assert calls == [] and linked == []
    assert not (tmp_path / "install" / "build-key").exists()


def test_a_codex_install_replaces_ragon_rather_than_writing_into_it(tmp_path, monkeypatch):
    # A running session executes the old file; writing over it in place fails with ETXTBSY or
    # hands that session a half-written binary.
    _codex_build(tmp_path, monkeypatch)
    bin_dir = tmp_path / "install" / "bin"
    bin_dir.mkdir(parents=True)
    (bin_dir / "ragon").write_text("the running ragon", encoding="utf-8")
    os.link(bin_dir / "ragon", tmp_path / "running")
    assert CodexBrandedBuilder._build_locked() is True
    assert (bin_dir / "ragon").read_text(encoding="utf-8") == "built codex"
    assert (tmp_path / "running").read_text(encoding="utf-8") == "the running ragon"
    assert not [p.name for p in bin_dir.iterdir() if p.name.endswith(".new")]


def test_force_rebuilds_ragon_even_when_it_is_current(tmp_path, monkeypatch):
    built = []
    monkeypatch.setattr(builder_module, "BUILD_CACHE_DIR", str(tmp_path / "cache"))
    monkeypatch.setattr(CodexBrandedBuilder, "is_current", classmethod(lambda cls: True))
    monkeypatch.setattr(
        CodexBrandedBuilder, "_lock_exclusive", classmethod(lambda cls, handle: None)
    )
    monkeypatch.setattr(
        CodexBrandedBuilder, "_build_locked", classmethod(lambda cls: built.append(1) or True)
    )
    monkeypatch.setattr(
        CodexBrandedBuilder, "link_onto_path", classmethod(lambda cls: built.append("link"))
    )
    assert CodexBrandedBuilder._build_codex(force=True) is True
    assert built == [1]
    # Without force a current build is not redone, but its links are still refreshed.
    assert CodexBrandedBuilder._build_codex() is True
    assert built == [1, "link"]


def test_force_reaches_every_build_and_any_failure_fails_the_whole(monkeypatch):
    seen, failing = [], set()
    for name in ("_build_codex", "build_web_tools", "build_code_index", "build_docs_index"):
        monkeypatch.setattr(
            CodexBrandedBuilder,
            name,
            classmethod(
                lambda cls, force=False, name=name: (
                    seen.append((name, force)) or name not in failing
                )
            ),
        )
    assert CodexBrandedBuilder.build(force=True) is True
    assert sorted(seen) == [
        ("_build_codex", True),
        ("build_code_index", True),
        ("build_docs_index", True),
        ("build_web_tools", True),
    ]
    for name in ("_build_codex", "build_web_tools", "build_code_index", "build_docs_index"):
        failing = {name}
        seen.clear()
        assert CodexBrandedBuilder.build() is False
        # A failing step does not keep the others from running.
        assert len(seen) == 4


def test_force_rebuilds_a_current_crate_and_without_it_the_links_are_refreshed(
    tmp_path, monkeypatch
):
    crate = _fake_crate(tmp_path, monkeypatch)
    cargo, linked = builder_module.subprocess.call, []
    calls = []
    monkeypatch.setattr(
        builder_module.subprocess, "call", lambda *a, **k: calls.append(1) or cargo(*a, **k)
    )
    monkeypatch.setattr(
        CodexBrandedBuilder, "link_onto_path", classmethod(lambda cls: linked.append(1))
    )

    def build(force=False):
        return CodexBrandedBuilder.build_crate(
            str(crate), str(tmp_path / "cache"), "stamp", ("x",), force=force
        )

    assert build() is True and len(calls) == 1
    linked.clear()
    assert build() is True and len(calls) == 1
    assert linked == [1]
    assert build(force=True) is True and len(calls) == 2


def test_a_crate_is_not_built_without_rust(tmp_path, monkeypatch):
    crate = _fake_crate(tmp_path, monkeypatch)
    monkeypatch.setattr(DesktopInstaller, "install_rust", classmethod(lambda cls: False))
    monkeypatch.setattr(builder_module.subprocess, "call", lambda *a, **k: pytest.fail("cargo ran"))
    assert (
        CodexBrandedBuilder.build_crate(str(crate), str(tmp_path / "cache"), "stamp", ("x",))
        is False
    )


def test_without_its_crate_a_crate_binary_is_current_only_if_installed(tmp_path, monkeypatch):
    # A release install has the binaries but not the crate to build them from.
    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(tmp_path))
    missing = str(tmp_path / "no-crate")
    assert CodexBrandedBuilder.crate_is_current(missing, "stamp", ("x",)) is False
    (tmp_path / "bin").mkdir()
    binary = tmp_path / "bin" / ("x" + builder_module.EXE_SUFFIX)
    binary.write_text("#!/bin/sh\n", encoding="utf-8")
    binary.chmod(0o755)
    assert CodexBrandedBuilder.crate_is_current(missing, "stamp", ("x",)) is True


@pytest.mark.skipif(not sys.platform.startswith("linux"), reason="ragon-docs is built on Linux")
def test_a_failed_docs_index_build_fails_and_downloads_nothing(monkeypatch):
    from dreamference.runner import docs_index_setup

    monkeypatch.setattr(
        CodexBrandedBuilder, "build_crate", classmethod(lambda cls, *args, force=False: False)
    )
    monkeypatch.setattr(
        docs_index_setup.DocsIndexSetup,
        "install",
        classmethod(lambda cls, machine=None: pytest.fail("installed")),
    )
    assert CodexBrandedBuilder.build_docs_index() is False


def test_codex_branded_builder_build_docs_index_succeeds_without_building_off_linux(monkeypatch):
    # Off Linux there is nothing to build: no cargo, no run-time download, just True.
    monkeypatch.setattr(sys, "platform", "darwin")
    monkeypatch.setattr(
        CodexBrandedBuilder, "build_crate", classmethod(lambda cls, *args, **kwargs: False)
    )
    from dreamference.runner import docs_index_setup

    monkeypatch.setattr(
        docs_index_setup.DocsIndexSetup,
        "install",
        classmethod(lambda cls, machine=None: pytest.fail("installed")),
    )
    assert CodexBrandedBuilder.build_docs_index() is True


def test_linking_again_moves_an_existing_link_to_the_new_target(tmp_path):
    link = tmp_path / "bin" / "ragon"
    link.parent.mkdir()
    link.symlink_to("/old/install/ragon")
    CodexBrandedBuilder._link("/new/install/ragon", str(link))
    assert link.readlink() == Path("/new/install/ragon")


def test_a_staging_link_left_by_a_crashed_link_of_this_process_is_replaced(tmp_path):
    link = tmp_path / "bin" / "ragon"
    link.parent.mkdir()
    Path(f"{link}.{os.getpid()}.new").symlink_to("/left/behind")
    CodexBrandedBuilder._link("/install/ragon", str(link))
    assert link.readlink() == Path("/install/ragon")
    assert not os.path.lexists(f"{link}.{os.getpid()}.new")


def test_only_a_runnable_console_script_is_linked(tmp_path, monkeypatch):
    # A link to a script this virtualenv does not have would be a dangling ragon-admin.
    monkeypatch.setattr(
        builder_module.sys, "executable", str(tmp_path / ("python" + builder_module.EXE_SUFFIX))
    )
    assert CodexBrandedBuilder.console_script_path("ragon-admin") is None
    bare = tmp_path / "ragon-admin"
    bare.write_text("#!/bin/sh\n", encoding="utf-8")
    assert CodexBrandedBuilder.console_script_path("ragon-admin") is None
    script = tmp_path / ("ragon-admin" + builder_module.EXE_SUFFIX)
    if script != bare:
        script.write_text("#!/bin/sh\n", encoding="utf-8")
    script.chmod(0o755)
    assert CodexBrandedBuilder.console_script_path("ragon-admin") == str(script)


def test_the_runner_does_not_resolve_a_branded_file_it_cannot_run(tmp_path):
    binary = tmp_path / "bin" / "ragon"
    binary.parent.mkdir()
    binary.write_text("#!/bin/sh\n", encoding="utf-8")
    with patch.object(builder_module, "INSTALL_DIR", str(tmp_path)):
        assert CodexInstaller.get_codex_executable() is None


@pytest.mark.parametrize("ragon_current, web_current", [(True, False), (False, True)])
def test_ragon_is_installed_only_with_both_ragon_and_the_web_tools_current(
    monkeypatch, ragon_current, web_current
):
    monkeypatch.setattr(CodexBrandedBuilder, "is_current", classmethod(lambda cls: ragon_current))
    monkeypatch.setattr(
        CodexBrandedBuilder, "web_tools_are_current", classmethod(lambda cls: web_current)
    )
    assert CodexInstaller.is_installed() is False


def test_an_installed_ragon_is_not_built_again(monkeypatch):
    monkeypatch.setattr(CodexInstaller, "is_installed", classmethod(lambda cls: True))
    monkeypatch.setattr(
        CodexBrandedBuilder, "build", classmethod(lambda cls, force=False: pytest.fail("built"))
    )
    assert CodexInstaller.install_if_missing() is True


def test_a_release_install_refreshes_its_links_when_asked_to_build(monkeypatch):
    linked = []
    monkeypatch.setattr(CodexBrandedBuilder, "has_source", classmethod(lambda cls: False))
    monkeypatch.setattr(CodexBrandedBuilder, "is_current", classmethod(lambda cls: True))
    monkeypatch.setattr(
        CodexBrandedBuilder, "link_onto_path", classmethod(lambda cls: linked.append(True))
    )
    assert CodexBrandedBuilder.build() is True
    assert linked == [True]


def test_a_missing_ragon_is_built_and_its_build_decides(monkeypatch):
    monkeypatch.setattr(CodexInstaller, "is_installed", classmethod(lambda cls: False))
    monkeypatch.setattr(CodexBrandedBuilder, "build", classmethod(lambda cls, force=False: False))
    assert CodexInstaller.install_if_missing() is False


def test_without_a_patch_directory_there_is_no_patch_series(tmp_path):
    with patch.object(builder_module, "CODEX_PATCH_DIR", str(tmp_path / "no-patches")):
        assert CodexBrandedBuilder.patches() == []


def test_the_export_names_its_extraction_filter_so_python_cannot_change_it(tmp_path):
    # Without one, Python 3.12 warns and Python 3.14 switches to the stricter "data" filter.
    import warnings

    with warnings.catch_warnings():
        warnings.simplefilter("error", DeprecationWarning)
        archive = _tar(("codex-rs/main.rs", None), ("codex-rs/LICENSE", "main.rs"))
        assert CodexBrandedBuilder.extract_archive(archive, str(tmp_path)) is True


@pytest.mark.parametrize(
    "target, sets_flag",
    [("x86_64-pc-windows-msvc", True), ("aarch64-pc-windows-msvc", False)],
)
def test_a_windows_build_adds_the_sandbox_helpers_and_the_sqlite_flag_on_x86_64(
    tmp_path, monkeypatch, target, sets_flag
):
    # The platform is mocked: nothing here touches the real machine.
    calls, _ = _codex_build(tmp_path, monkeypatch)
    monkeypatch.setattr(builder_module, "IS_WINDOWS", True)
    monkeypatch.setattr(CodexBrandedBuilder, "host_target", classmethod(lambda cls: target))
    monkeypatch.setattr(builder_module, "BUILDS_AUTOMATIONS_RUNNER", False)
    assert CodexBrandedBuilder._build_locked() is True
    ((command, env),) = calls
    assert command[command.index(builder_module.WINDOWS_SANDBOX_PACKAGE) - 1] == "-p"
    for helper in builder_module.WINDOWS_SANDBOX_HELPERS:
        assert command[command.index(helper) - 1] == "--bin"
    assert (env.get("LIBSQLITE3_FLAGS") == "SQLITE_DISABLE_INTRINSIC") is sets_flag


def test_a_loopback_http_base_address_is_a_valid_backend_origin_and_nothing_else_is():
    # A node's own machine uses `http://localhost:8000` (the launcher writes it as
    # `chatgpt_base_url`); once the first account exists Codex's account read takes the workspace
    # routing path and refused every http origin (0.9.9: "workspace backend must use an HTTPS
    # origin"). Patch 0046 lets loopback through in the two places that check the scheme, and the
    # account read accepts it only for the configured base address, never for an origin a server
    # names.
    patch = next(
        Path(p) for p in CodexBrandedBuilder.patches() if Path(p).name.startswith("0046-")
    ).read_text(encoding="utf-8")
    added = [
        line[1:]
        for line in patch.splitlines()
        if line.startswith("+") and not line.startswith("+++")
    ]
    removed = [
        line[1:]
        for line in patch.splitlines()
        if line.startswith("-") and not line.startswith("---")
    ]
    assert "        (None, None) => effective_origin(effective_base_url)?," in added
    assert "        (None, None) => parse_backend_url(effective_base_url)?.origin()," in removed
    # Loopback only: the name `localhost`, 127.0.0.0/8 and ::1 through std's own check.
    assert sum("is_loopback()" in line for line in added) == 4
    assert sum('eq_ignore_ascii_case("localhost")' in line for line in added) == 2
    # The check every other address meets is not loosened: parse_backend_url keeps its https test
    # (the patch does not touch it), and no line accepts a host by any other rule.
    assert not any('url.scheme() != "https"' in line for line in removed + added)
    assert not any(" is_unspecified" in line or "private" in line for line in added)
    assert not any('starts_with("http' in line for line in added)
    # The Codex test of the same behaviour rides along (`ragon-admin codex test`).
    tests = Path(
        builder_module.REPO_ROOT, "codex-tests", "patches", "0008-tests-loopback-http-origin.patch"
    )
    text = tests.read_text(encoding="utf-8")
    assert "a_non_loopback_http_effective_base_url_is_still_refused" in text
    assert "a_discovered_or_required_http_origin_is_refused_even_on_loopback" in text


def test_the_automations_export_excludes_the_standalone_ragon_crates_from_the_workspace(tmp_path):
    manifest = tmp_path / "codex-rs" / "Cargo.toml"
    manifest.parent.mkdir(parents=True)
    manifest.write_text("[workspace]\nmembers = []\n", encoding="utf-8")

    CodexBrandedBuilder._export_automations_contract(str(tmp_path))

    text = manifest.read_text(encoding="utf-8")
    assert text.count("exclude = ") == 1
    for crate in (
        "ragon/automations",
        "ragon/automations-sched",
        "ragon/airgapped",
        "ragon/desk",
        "ragon/safegit",
    ):
        assert f'"{crate}"' in text


def test_the_export_has_one_workspace_root(stand_in_codex):
    # desk and safegit carry their own `[workspace]` table for standalone builds; in the export
    # that made several workspace roots and cargo refused every build.
    crate = Path(builder_module.RAGON_CRATE_DIR)
    for name in ("desk", "safegit", "other"):
        (crate / name).mkdir()
        (crate / name / "Cargo.toml").write_text(
            f'# note\n[workspace]\n\n[package]\nname = "{name}"\n', encoding="utf-8"
        )
    export = stand_in_codex / "export"
    assert CodexBrandedBuilder.prepare_source(str(export))
    ragon = export / "codex-rs" / "ragon"
    for name in ("desk", "safegit"):
        text = (ragon / name / "Cargo.toml").read_text(encoding="utf-8")
        assert "[workspace]" not in text
        assert f'name = "{name}"' in text
    assert "[workspace]" in (ragon / "other" / "Cargo.toml").read_text(encoding="utf-8")


def test_a_standalone_rustc_works_without_a_rustup_home(tmp_path, monkeypatch):
    # rustup is installed elsewhere and has no home; the compiler on PATH does not need it.
    bin_dir = tmp_path / "bin"
    _write_python_standin(bin_dir, "rustup", "raise SystemExit(1)\n")
    _write_python_standin(bin_dir, "rustc", "print('rustc 1.0.0')\n")
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")
    monkeypatch.setenv("RUSTUP_HOME", str(tmp_path / "no-such-home"))
    assert _rustc_works()
    assert not (tmp_path / "no-such-home").exists()


def _snapshots_that_tell_codex(workspace: Path) -> list[str]:
    """The TUI's expected screens that still name Codex in the approval's refusal."""
    workspace = Path(CodexBrandedBuilder._long_path(str(workspace)))
    matches = []
    for directory, _, filenames in os.walk(workspace / "tui"):
        for filename in filenames:
            if not filename.endswith(".snap"):
                continue
            snapshot = Path(directory) / filename
            if "tell Codex what to do" in snapshot.read_text(encoding="utf-8"):
                matches.append(str(snapshot.relative_to(workspace)))
    return matches


@pytest.mark.skipif(not SUBMODULE_PRESENT, reason="codex submodule not checked out")
@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in sandbox-exec is a shell script")
@pytest.mark.skipif(not RUSTC_WORKS, reason="no Rust compiler")
def test_ragon_sandbox_starts_nothing_where_macos_cannot_guard_the_terminal(tmp_path):
    # Tracker #1037: macOS 12.3 has no TIOCSTI in its sandbox language. Without that rule a command could
    # type into the user's shell, so `ragon sandbox` says so and starts nothing there. Codex's own lines
    # up to the start of the command are built here, against stand-ins for an old and a new `sandbox-exec`.
    export = tmp_path / "src"
    assert CodexBrandedBuilder.prepare_source(str(export))
    source = (export / "codex-rs" / "cli" / "src" / "debug_sandbox.rs").read_text(encoding="utf-8")
    start = source.index("            match args.as_mut_slice() {")
    end = source.index("            spawn_debug_sandbox_child(", start)
    block = source[start:end].replace("anyhow::bail!", "panic!")
    rule = export / "codex-rs" / "ragon" / "src" / "seatbelt_rule.rs"
    standin = tmp_path / "sandbox-exec"
    module = ""
    if rule.exists():
        text = rule.read_text(encoding="utf-8")
        assert text.count('"/usr/bin/sandbox-exec"') == 1
        copied = tmp_path / "seatbelt_rule.rs"
        copied.write_text(text.replace("/usr/bin/sandbox-exec", str(standin)), encoding="utf-8")
        module = f'#[path = "{copied}"] pub mod seatbelt_rule;'
    # As macOS 12.3 writes it: the name stands on the next line, after a tab.
    old = "printf 'sandbox-exec: <input string>:139:33: unbound variable:\\n\\tTIOCSTI\\n\\n' >&2; exit 65"
    answers = {"old": old, "new": "exit 0", "other": "echo 'sandbox_apply: denied' >&2; exit 71"}
    main = tmp_path / "main.rs"
    main.write_text(
        f"pub mod ragon_launcher {{ {module} }}\n"
        "fn main() -> Result<(), Box<dyn std::error::Error>> {\n"
        'let mut args = vec!["-p".to_string(), "(version 1)".to_string()];\n'
        f'{block}\nprintln!("started with {{}}", args[1]); Ok(()) }}\n',
        encoding="utf-8",
    )
    program = tmp_path / "profile"
    built = subprocess.run(
        ["rustc", "--edition", "2024", "-A", "warnings", str(main), "-o", str(program)],
        capture_output=True,
        text=True,
        env=os.environ | {"RUSTUP_HOME": RUSTUP_HOME} if Path(RUSTUP_HOME).is_dir() else None,
    )
    assert built.returncode == 0, built.stderr
    shown = {}
    for name, body in answers.items():
        standin.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
        standin.chmod(0o755)
        shown[name] = subprocess.run([str(program)], capture_output=True, text=True, check=False)
    denied = "started with (version 1)\n(deny file-ioctl (ioctl-command TIOCSTI))"
    assert shown["new"].stdout.strip() == denied
    assert shown["other"].stdout.strip() == denied, "an unclear answer keeps the rule"
    assert shown["old"].stdout == "", "the command would start with nothing to guard the terminal"
    assert shown["old"].returncode != 0
    assert "terminal" in shown["old"].stderr, "the reason is said"
    assert not shown["new"].stderr and not shown["other"].stderr


@pytest.mark.skipif(not SUBMODULE_PRESENT, reason="codex submodule not checked out")
def test_missing_bubblewrap_gives_no_bundled_copy_warning_and_approval_names_ragon(
    tmp_path, monkeypatch
):
    # Tracker #1359: without bubblewrap on Linux, Codex's startup check claimed a bundled
    # bubblewrap was used while Ragon's own session note truthfully said Ragon ships no copy and
    # named `sudo apt install bubblewrap`; the approval prompt also named Codex instead of Ragon.
    from dreamference.runner.codex_test_runner import CodexTestRunner

    if Path(RUSTUP_HOME).is_dir():
        monkeypatch.setenv("RUSTUP_HOME", RUSTUP_HOME)
    export = tmp_path / "src"
    assert CodexBrandedBuilder.prepare_source(str(export))

    if sys.platform == "linux" and RUSTC_WORKS:
        bwrap_src = (export / "codex-rs" / "sandboxing" / "src" / "bwrap.rs").read_text(
            encoding="utf-8"
        )
        userns_src = (export / "codex-rs" / "ragon" / "src" / "userns.rs").read_text(
            encoding="utf-8"
        )
        bwrap_prod = bwrap_src[: bwrap_src.index("\n#[cfg(test)]")].replace(
            "use codex_protocol::", "use crate::codex_protocol::"
        )
        userns_prod = userns_src[: userns_src.index("\n#[cfg(test)]")]
        (tmp_path / "bwrap_real.rs").write_text(
            "use crate::{libc, which};\n" + bwrap_prod, encoding="utf-8"
        )
        (tmp_path / "userns_real.rs").write_text(
            userns_prod + "\nuse crate::ragon_safegit;\n", encoding="utf-8"
        )
        lookup = Path("ragon", "safegit", "src", "programs.rs")
        (tmp_path / "ragon_safegit").mkdir()
        shutil.copy(export / "codex-rs" / lookup, tmp_path / "ragon_safegit" / "programs.rs")
        harness = tmp_path / "sandbox_notice_probe.rs"
        harness.write_text(
            """
pub mod codex_protocol {
    pub mod models {
        pub struct PermissionProfile;
        impl PermissionProfile {
            pub fn to_runtime_permissions(&self) -> ((), ()) {
                ((), ())
            }
        }
    }
}
pub mod policy_transforms {
    pub fn should_require_platform_sandbox(_fs: &(), _net: (), _managed: bool) -> bool {
        true
    }
}
pub mod libc {
    pub const F_GETFL: i32 = 3;
    pub const F_SETFL: i32 = 4;
    pub const O_NONBLOCK: i32 = 0o4000;
    unsafe extern "C" {
        pub fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }
}
pub mod which {
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    pub fn which_in_all(
        name: &str,
        paths: Option<OsString>,
        _cwd: &Path,
    ) -> Result<std::vec::IntoIter<PathBuf>, ()> {
        let found: Vec<PathBuf> = paths
            .map(|joined| {
                std::env::split_paths(&joined)
                    .map(|dir| dir.join(name))
                    .filter(|cand| {
                        cand.is_file()
                            && cand
                                .metadata()
                                .is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(found.into_iter())
    }
}
pub mod airgapped {
    pub const ENV_VAR: &str = "DREAMFERENCE_AIRGAPPED";
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Level {
        Off,
        On,
    }
}
#[allow(dead_code)]
#[path = "bwrap_real.rs"]
mod bwrap;
#[allow(dead_code)]
pub mod ragon_safegit {
    pub mod programs;
}
#[allow(dead_code)]
#[path = "userns_real.rs"]
mod userns;

fn main() {
    let profile = codex_protocol::models::PermissionProfile;
    let upstream_warning = bwrap::system_bwrap_warning(&profile);
    let ragon_lines = userns::startup_lines_now(false);
    println!("UPSTREAM={upstream_warning:?}");
    for line in &ragon_lines {
        println!("RAGON={line}");
    }
}
""",
            encoding="utf-8",
        )
        binary = tmp_path / "sandbox_notice_probe"
        build = subprocess.run(
            ["rustc", "--edition", "2024", str(harness), "-o", str(binary)],
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        assert build.returncode == 0, build.stderr[-2000:]

        empty_bin = tmp_path / "empty-bin"
        empty_bin.mkdir()
        clean_env = {
            key: value
            for key, value in os.environ.items()
            if key not in ("CODEX_THREAD_ID", "CODEX_SANDBOX", "RAGON_UPSTREAM_TESTS")
        }
        clean_env["PATH"] = str(empty_bin)
        run = subprocess.run(
            [str(binary)],
            cwd=str(tmp_path),
            env=clean_env,
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        assert run.returncode == 0, run.stderr[-2000:]
        assert "UPSTREAM=None" in run.stdout, run.stdout
        assert "bundled bubblewrap" not in run.stdout
        assert (
            "ragon's sandbox cannot start on this machine: bubblewrap is not installed."
            in run.stdout
        )
        assert "Ragon ships no copy" in run.stdout
        assert "sudo apt install bubblewrap" in run.stdout

        # Upstream Codex test runs (`RAGON_UPSTREAM_TESTS=1`) keep the probe helper active so
        # `exec-server` skips its bubblewrap tests on hosts without bubblewrap.
        upstream_test_env = {**clean_env, "RAGON_UPSTREAM_TESTS": "1"}
        upstream_run = subprocess.run(
            [str(binary)],
            cwd=str(tmp_path),
            env=upstream_test_env,
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        assert upstream_run.returncode == 0, upstream_run.stderr[-2000:]
        assert "UPSTREAM=Some(" in upstream_run.stdout

    approval = (
        export / "codex-rs" / "tui" / "src" / "bottom_pane" / "approval_overlay.rs"
    ).read_text(encoding="utf-8")
    for fn_name in ("fn exec_options(", "fn patch_options("):
        body = approval[approval.index(fn_name) :]
        body = body[: body.index("\n}\n")]
        assert '"No, and tell Ragon what to do differently"' in body, fn_name
        assert '"No, and tell Codex what to do differently"' not in body, fn_name

    assert CodexTestRunner.apply_test_overlay(str(export))
    assert _snapshots_that_tell_codex(export / "codex-rs") == []


def test_the_snapshot_scan_reads_long_windows_paths(tmp_path, monkeypatch):
    workspace = tmp_path.resolve() / ("export-" + "x" * 170) / "codex-rs"
    old = _long_snapshot(workspace, "No, and tell Codex what to do differently", name="old")
    _long_snapshot(workspace, "No, and tell Ragon what to do differently", name="new")
    with windows_without_long_paths(monkeypatch):
        assert _snapshots_that_tell_codex(workspace) == [str(old)]


def test_the_docs_name_the_copy_a_move_keeps_as_the_crate_makes_it():
    root = Path(__file__).resolve().parents[1]
    crate = (root / "ragon-rs/same-file/src/lib.rs").read_text(encoding="utf-8")
    assert 'format!(".ragon-{}-{count}", std::process::id())' in crate
    text = (root / "docs/dev/codex-build.md").read_text(encoding="utf-8")
    move = next(line for line in text.splitlines() if "`0066-move-to-the-same-file`" in line)
    assert "keep a copy beside the file (`.ragon-<pid>-<count>`)" in move


def test_cargo_is_resolved_on_the_build_environments_path(monkeypatch, tmp_path):
    """A rustup installed during this run is on the build's PATH only, not on the parent's."""
    from dreamference.chat import desktop_runner

    cargo_bin = tmp_path / "cargo-bin"
    cargo_bin.mkdir()
    cargo = cargo_bin / ("cargo.exe" if os.name == "nt" else "cargo")
    cargo.write_text("#!/bin/sh\n", encoding="utf-8")
    cargo.chmod(0o755)
    empty = tmp_path / "empty"
    empty.mkdir()
    monkeypatch.setenv("PATH", str(empty))
    monkeypatch.setattr(desktop_runner, "CARGO_BIN", str(cargo_bin))
    monkeypatch.setattr(DesktopInstaller, "install_rust", classmethod(lambda cls: True))
    monkeypatch.setattr(CodexBrandedBuilder, "crate_key", classmethod(lambda cls, crate: "key"))
    started = []
    monkeypatch.setattr(
        builder_module.subprocess, "call", lambda command, **kwargs: started.append(command) or 1
    )
    built = CodexBrandedBuilder.build_crate(
        str(tmp_path), str(tmp_path / "cache"), "stamp", ("a-command",), force=True
    )
    assert built is False
    assert os.path.normcase(started[0][0]) == os.path.normcase(str(cargo))
