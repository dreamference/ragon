"""The node watcher's crate (specs/DREAMFERENCE_MONITORING.md §8, Phase 1).

Its behaviour is tested in Rust (`ragon-rs/node-monitor/`, `cargo test` in a copy of the folder, all
probes over a fake `Host`); nothing here touches the machine.
"""

import re
import tomllib
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
CRATE = REPO / "ragon-rs" / "node-monitor"


def test_the_crate_is_named_as_decision_o1_says():
    manifest = tomllib.loads((CRATE / "Cargo.toml").read_text(encoding="utf-8"))
    assert manifest["package"]["name"] == "ragon-node-monitor"
    assert manifest["bin"][0]["name"] == "ragon-node-monitor"


def test_the_binary_is_in_the_branded_build_list_and_the_release():
    # The binary ships: every caller runs `ragon-node-monitor`, so a release without it fails them all.
    launcher = tomllib.loads((REPO / "ragon-rs" / "Cargo.toml").read_text(encoding="utf-8"))
    assert "ragon-node-monitor" not in launcher["dependencies"]
    builder = (REPO / "dreamference" / "runner" / "codex_branded_builder.py").read_text(
        encoding="utf-8"
    )
    assert "(BUILDS_MONITOR, MONITOR_PACKAGE, MONITOR_BIN_NAME)" in builder
    assert 'MONITOR_PACKAGE: Final[str] = "ragon-node-monitor"' in builder
    release = (REPO / ".github" / "workflows" / "release-build.yml").read_text(encoding="utf-8")
    assert '"$bin/ragon-node-monitor"' in release
    assert '"ragon-node-monitor-$target.gz"' in release
    installer = (REPO / "install.sh").read_text(encoding="utf-8")
    assert "ragon-delegate ragon-node-monitor " in installer
    update = (REPO / "ragon-rs" / "src" / "update.rs").read_text(encoding="utf-8")
    assert "MONITOR_COMMAND," in update
    # The expected asset list and the non-Linux skip name it too (a shorter list does not compile).
    assert '"ragon-node-monitor-aarch64-unknown-linux-gnu.gz".to_string()' in update
    assert "[String; 14]" in update
    assert re.search(r'\| MONITOR_COMMAND[^=]*=> os == "linux"', update)


def test_the_crate_has_no_http_client_or_async_runtime():
    manifest = (CRATE / "Cargo.toml").read_text(encoding="utf-8")
    for name in ("reqwest", "tokio", "hyper", "ureq"):
        assert f"\n{name} =" not in manifest, name


def test_the_binary_names_no_host_but_loopback():
    # §8.5: HTTP goes through `Host::http_get(port, ...)`, which has no way to name another host.
    source = "\n".join(p.read_text(encoding="utf-8") for p in (CRATE / "src").glob("*.rs"))
    assert "Ipv4Addr::LOCALHOST" in source
    assert not re.search(r"\b\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3}\b", source.replace("127.0.0.1", ""))
    assert "http://" not in source and "https://" not in source
    assert "UdpSocket" not in source and "TcpListener" not in source


def test_the_crates_versions_are_the_codex_workspaces():
    deps = tomllib.loads((CRATE / "Cargo.toml").read_text(encoding="utf-8"))["dependencies"]
    assert deps.pop("ragon-monitor") == {"path": "../monitor"}
    assert deps.pop("ragon-log") == {"path": "../log"}
    assert deps.pop("ragon-node-locator") == {"path": "../node-locator"}
    assert deps.pop("ragon-safegit") == {"path": "../safegit"}
    assert deps.pop("ragon-telemetry-store") == {"path": "../telemetry-store"}
    workspace = REPO / "codex" / "codex-rs" / "Cargo.toml"
    if not workspace.exists():  # the submodule is not checked out
        return
    pinned = workspace.read_text(encoding="utf-8")
    for name, spec in deps.items():
        if name == "rusqlite":  # not a Codex crate; the next test ties it to Codex's libsqlite3-sys
            continue
        version = spec if isinstance(spec, str) else spec["version"]
        found = re.search(rf'^{name} = (?:"([^"]+)"|\{{ version = "([^"]+)")', pinned, re.M)
        assert found, name
        assert (found.group(1) or found.group(2)).lstrip("=") == version.lstrip("="), name


def test_rusqlite_links_the_one_sqlite_the_codex_lock_holds():
    # libsqlite3-sys links `sqlite3`, so a graph may hold one version of it. codex-state locks
    # 0.37 (through sqlx-sqlite), so the store's rusqlite must be a release built on that same one:
    # a second libsqlite3-sys in the lock broke the 0.9.3 build at resolution.
    lock = tomllib.loads((REPO / "codex-patches" / "Cargo.lock").read_text(encoding="utf-8"))[
        "package"
    ]
    sqlite = [p["version"] for p in lock if p["name"] == "libsqlite3-sys"]
    rusqlite = [p for p in lock if p["name"] == "rusqlite"]
    assert len(sqlite) == 1 and len(rusqlite) == 1, (sqlite, [p["version"] for p in rusqlite])
    assert "libsqlite3-sys" in rusqlite[0]["dependencies"]
    wanted = tomllib.loads((CRATE / "Cargo.toml").read_text(encoding="utf-8"))["dependencies"][
        "rusqlite"
    ]
    assert rusqlite[0]["version"].startswith(wanted["version"] + ".")


def test_every_unit_the_monitor_watches_is_a_unit_the_product_writes():
    # §3.8 asks for the reverse test too (every product unit is listed); that one waits for the
    # unit table to be complete (Phase 2 adds the system units and ragon-signal@).
    watched = re.findall(
        r'"(ragon-[\w@-]+\.(?:service|timer))"',
        (CRATE / "src" / "units.rs").read_text(encoding="utf-8"),
    )
    assert watched
    written = "\n".join(
        p.read_text(errors="replace", encoding="utf-8")
        for root in ("dreamference", "ragon-rs", "ragon-web-rs", "scripts")
        for p in (REPO / root).rglob("*")
        if p.suffix in (".py", ".rs", ".sh") and "node-monitor" not in p.parts and p.is_file()
    )
    for unit in watched:
        assert unit.rsplit(".", 1)[0] in written, unit
