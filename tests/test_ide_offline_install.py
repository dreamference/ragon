"""scripts/ide_offline_install.py (row IX6, IE-6): stand-in release, stand-in editors, no network."""

import hashlib
import importlib.util
import json
import socket
import sys
import zipfile
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
spec = importlib.util.spec_from_file_location(
    "ide_offline_install", ROOT / "scripts/ide_offline_install.py"
)
oi = importlib.util.module_from_spec(spec)
sys.modules["ide_offline_install"] = oi
spec.loader.exec_module(oi)
sys.path.insert(0, str(ROOT / "tests"))
from test_jetbrains_packaging import make_zip  # noqa: E402


@pytest.fixture(autouse=True)
def no_network(monkeypatch):
    def boom(*a, **k):
        raise AssertionError("the offline install touched the network")

    monkeypatch.setattr(socket, "socket", boom)
    monkeypatch.setattr(socket, "create_connection", boom)


def make_vsix(path: Path, version="0.9.11", publisher="dreamference", name="ragon") -> Path:
    with zipfile.ZipFile(path, "w") as z:
        z.writestr("extension.vsixmanifest", "<PackageManifest/>")
        z.writestr(
            "extension/package.json",
            json.dumps({"name": name, "publisher": publisher, "version": version}),
        )
    return path


def make_release(d: Path, vsix_version="0.9.11", zip_version="0.9.11", sums=True) -> Path:
    d.mkdir()
    v = make_vsix(d / f"ragon-{vsix_version}.vsix", vsix_version)
    z = make_zip(d / f"ragon-jetbrains-{zip_version}.zip", version=zip_version)
    if sums:
        (d / "SHA256SUMS").write_text(
            "".join(f"{hashlib.sha256(f.read_bytes()).hexdigest()}  {f.name}\n" for f in (v, z))
        )
    return d


def test_a_good_release_verifies(tmp_path):
    r = oi.verify_release(make_release(tmp_path / "rel"))
    assert r.version == "0.9.11" and r.vsix.name.endswith(".vsix")


@pytest.mark.parametrize(
    "case",
    [
        "no_sums",
        "tampered_vsix",
        "tampered_zip",
        "version_split",
        "wrong_extension",
        "missing_line",
    ],
)
def test_a_bad_release_is_refused_before_anything_installs(tmp_path, case):
    d = tmp_path / "rel"
    if case == "no_sums":
        make_release(d, sums=False)
    elif case == "version_split":
        make_release(d, zip_version="0.9.12")
    else:
        make_release(d)
    if case == "tampered_vsix":
        (d / "ragon-0.9.11.vsix").write_bytes((d / "ragon-0.9.11.vsix").read_bytes() + b"x")
    if case == "tampered_zip":
        (d / "ragon-jetbrains-0.9.11.zip").write_bytes(b"x")
    if case == "wrong_extension":
        make_vsix(d / "ragon-0.9.11.vsix", publisher="other")
        (d / "SHA256SUMS").write_text(
            "".join(
                f"{hashlib.sha256(f.read_bytes()).hexdigest()}  {f.name}\n"
                for f in d.iterdir()
                if f.suffix in (".vsix", ".zip")
            )
        )
    if case == "missing_line":
        (d / "SHA256SUMS").write_text((d / "SHA256SUMS").read_text().splitlines()[0] + "\n")
    calls = []
    ed = oi.Editor("vscode", "code", "/x/code")
    with pytest.raises(oi.InstallError):
        oi.install(d, [ed], lambda q: True, run=lambda c: calls.append(c) or 0)
    assert calls == []


def test_find_editors_sees_vscode_clis_and_jetbrains_dirs(tmp_path):
    home = tmp_path / "h"
    (home / ".local/share/JetBrains/IntelliJIdea2025.3").mkdir(parents=True)
    (home / ".local/share/JetBrains/consent").mkdir()
    (home / ".local/share/JetBrains/PyCharm2025.2").mkdir()
    eds = oi.find_editors(
        {}, lambda c: f"/bin/{c}" if c in ("code", "codium") else None, home, "linux"
    )
    assert [(e.kind, e.name) for e in eds] == [
        ("vscode", "code"),
        ("vscode", "codium"),
        ("jetbrains", "IntelliJIdea2025.3"),
        ("jetbrains", "PyCharm2025.2"),
    ]
    assert eds[2].target == str(home / ".local/share/JetBrains/IntelliJIdea2025.3/plugins")


def test_find_editors_uses_the_windows_and_mac_locations(tmp_path):
    (tmp_path / "ad/JetBrains/GoLand2025.3").mkdir(parents=True)
    w = oi.find_editors({"APPDATA": str(tmp_path / "ad")}, lambda c: None, tmp_path, "win32")
    assert [e.name for e in w] == ["GoLand2025.3"]
    (tmp_path / "Library/Application Support/JetBrains/WebStorm2025.3").mkdir(parents=True)
    m = oi.find_editors({}, lambda c: None, tmp_path, "darwin")
    assert [e.name for e in m] == ["WebStorm2025.3"]


def test_install_asks_each_editor_and_a_no_installs_nothing_there(tmp_path):
    d = make_release(tmp_path / "rel")
    plugins = tmp_path / "jb/plugins"
    calls, asked = [], []
    eds = [
        oi.Editor("vscode", "code", "/x/code"),
        oi.Editor("jetbrains", "IdeaIC2025.3", str(plugins)),
    ]

    def ask(q):
        asked.append(q)
        return "code" not in q

    out = []
    done = oi.install(d, eds, ask, run=lambda c: calls.append(c) or 0, out=out.append)
    assert done == ["IdeaIC2025.3"] and calls == [] and len(asked) == 2
    assert (plugins / "ragon/lib/plugin.jar").is_file()
    assert "skipped code" in out


def test_vscode_install_runs_the_cli_on_the_shipped_vsix(tmp_path):
    d = make_release(tmp_path / "rel")
    calls = []
    oi.install(
        d,
        [oi.Editor("vscode", "code", "/x/code")],
        lambda q: True,
        run=lambda c: calls.append(c) or 0,
    )
    assert calls == [["/x/code", "--install-extension", str(d / "ragon-0.9.11.vsix"), "--force"]]


def test_a_failing_cli_is_reported_and_does_not_count_as_installed(tmp_path):
    d = make_release(tmp_path / "rel")
    out = []
    done = oi.install(
        d, [oi.Editor("vscode", "code", "/x/code")], lambda q: True, run=lambda c: 3, out=out.append
    )
    assert done == [] and "exited 3" in out[0]


def test_jetbrains_install_replaces_an_older_copy(tmp_path):
    d = make_release(tmp_path / "rel")
    plugins = tmp_path / "plugins"
    (plugins / "ragon/lib").mkdir(parents=True)
    (plugins / "ragon/lib/old.jar").write_bytes(b"old")
    oi.install(d, [oi.Editor("jetbrains", "P", str(plugins))], lambda q: True)
    assert not (plugins / "ragon/lib/old.jar").exists()
    assert (plugins / "ragon/lib/plugin.jar").is_file()
    assert [p.name for p in plugins.iterdir()] == ["ragon"]


def test_cli_install_without_a_tty_and_without_yes_installs_nothing(tmp_path, monkeypatch, capsys):
    d = make_release(tmp_path / "rel")
    plugins = tmp_path / "plugins"
    monkeypatch.setattr(oi, "find_editors", lambda: [oi.Editor("jetbrains", "P", str(plugins))])
    monkeypatch.setattr(sys.stdin, "isatty", lambda: False)
    oi.main(["install", str(d)])
    assert not plugins.exists()
    assert oi.main(["install", str(d), "--yes"]) == 0
    assert (plugins / "ragon").is_dir()


def test_cli_reports_a_bad_release_with_exit_2(tmp_path, capsys):
    assert oi.main(["verify", str(tmp_path / "nope")]) == 2
    assert "not a directory" in capsys.readouterr().err
