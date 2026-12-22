import importlib.util
import stat
import subprocess
import zipfile
from pathlib import Path
from unittest.mock import Mock

import pytest
from test_jetbrains_packaging import ROOT, make_zip


@pytest.fixture
def installer(tmp_path, monkeypatch):
    spec = importlib.util.spec_from_file_location(
        "jetbrains_offline_install", ROOT / "scripts/jetbrains_offline_install.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    monkeypatch.setenv("CODEX_HOME", str(tmp_path))
    return module


@pytest.fixture
def bundle(installer, tmp_path, monkeypatch):
    (tmp_path / "config.toml").write_text("[features]\njetbrains_plugin = true\n")
    plugin = make_zip(tmp_path / "ragon-jetbrains-0.9.11.zip")
    signer = tmp_path / "signer.jar"
    signer.write_bytes(b"fixture signer")
    certificate = tmp_path / "trusted.pem"
    certificate.write_bytes(b"fixture public certificate")
    plugins = tmp_path / "plugins"
    plugins.mkdir()
    lock = tmp_path / "signer.lock"
    lock.write_text(f"SIGNER_SHA256={installer.sha256_of(signer)}\n")
    monkeypatch.setattr(installer, "SIGNER_LOCK", lock)
    monkeypatch.setattr(installer.shutil, "which", lambda name: "/fixture/java")
    monkeypatch.setattr(installer.subprocess, "run", Mock())
    return plugin, signer, certificate, plugins


def run_install(installer, bundle, *, sha256=None):
    plugin, signer, certificate, plugins = bundle
    return installer.main(
        [
            str(plugin),
            "--sha256",
            sha256 or installer.sha256_of(plugin),
            "--signer",
            str(signer),
            "--certificate",
            str(certificate),
            "--plugins-dir",
            str(plugins),
        ]
    )


@pytest.mark.parametrize("config", [None, "[features]\njetbrains_plugin = false\n"])
def test_default_and_explicit_off_refuse_before_verification(installer, bundle, tmp_path, config):
    path = tmp_path / "config.toml"
    if config is None:
        path.unlink()
    else:
        path.write_text(config)
    assert run_install(installer, bundle) == 1
    installer.subprocess.run.assert_not_called()
    assert list(bundle[-1].iterdir()) == []


def test_on_installs_from_private_verified_snapshot(installer, bundle, monkeypatch):
    plugin, signer, cert, plugins = bundle
    data = plugin.read_bytes()

    def verify(argv, **kwargs):
        java, jar_flag, staged_jar, command, input_flag, staged_zip, cert_flag, staged_cert = argv
        assert (java, jar_flag, command, input_flag, cert_flag) == (
            "/fixture/java",
            "-jar",
            "verify",
            "-in",
            "-cert",
        )
        assert Path(staged_zip).read_bytes() == data
        assert Path(staged_zip) != plugin
        assert Path(staged_jar).read_bytes() == signer.read_bytes()
        assert Path(staged_cert).read_bytes() == cert.read_bytes()
        assert "JAVA_TOOL_OPTIONS" not in kwargs["env"]
        assert kwargs["check"] is True
        plugin.write_bytes(b"changed after snapshot")

    monkeypatch.setenv("JAVA_TOOL_OPTIONS", "-javaagent:untrusted.jar")
    installer.subprocess.run.side_effect = verify
    assert run_install(installer, bundle) == 0
    assert {path.name for path in (plugins / "ragon/lib").iterdir()} == {"plugin.jar", "core.jar"}
    installer.subprocess.run.assert_called_once()


@pytest.mark.parametrize(
    ("defect", "message"),
    [
        ("hash", "does not match the expected SHA-256"),
        ("signature", "signature did not verify"),
        ("signer", "signer JAR does not match the repository pin"),
    ],
)
def test_verification_failures_leave_plugins_untouched(installer, bundle, defect, message, capsys):
    plugin, signer, _, plugins = bundle
    digest = installer.sha256_of(plugin)
    if defect == "hash":
        make_zip(plugin, version="0.9.10")
    elif defect == "signature":
        installer.subprocess.run.side_effect = subprocess.CalledProcessError(1, ["java"])
    else:
        signer.write_bytes(b"not the pinned signer")
    assert run_install(installer, bundle, sha256=digest) == 1
    assert message in capsys.readouterr().err
    assert list(plugins.iterdir()) == []
    assert installer.subprocess.run.call_count == (1 if defect == "signature" else 0)


@pytest.mark.parametrize("name", ["ragon/../escape", "ragon\\escape", "ragon/Lib/Other.jar"])
def test_unsafe_or_conflicting_paths_are_refused(installer, bundle, name):
    plugin, _, _, plugins = bundle
    with zipfile.ZipFile(plugin, "a") as archive:
        archive.writestr(name, b"data")
    assert run_install(installer, bundle) == 1
    assert list(plugins.iterdir()) == []


def test_signed_archive_cannot_install_a_symlink(installer, bundle):
    plugin, _, _, plugins = bundle
    with zipfile.ZipFile(plugin, "a") as archive:
        link = zipfile.ZipInfo("ragon/link")
        link.create_system = 3
        link.external_attr = (stat.S_IFLNK | 0o777) << 16
        archive.writestr(link, "elsewhere")
    assert run_install(installer, bundle) == 1
    assert list(plugins.iterdir()) == []


def test_replacement_preserves_foreign_plugin(installer, bundle):
    plugin, _, _, plugins = bundle
    foreign = make_zip(plugin.parent / "foreign.zip", ident="ai.other.plugin")
    with zipfile.ZipFile(foreign) as archive:
        archive.extractall(plugins)
    jar = plugins / "ragon/lib/plugin.jar"
    original = jar.read_bytes()
    assert run_install(installer, bundle) == 1
    assert jar.read_bytes() == original
    assert list(plugins.iterdir()) == [plugins / "ragon"]


def test_replacement_restores_previous_version_on_rename_error(installer, bundle, monkeypatch):
    plugin, _, _, plugins = bundle
    assert run_install(installer, bundle) == 0
    jar = plugins / "ragon/lib/plugin.jar"
    original = jar.read_bytes()
    make_zip(plugin, version="0.9.12")
    real_rename = Path.rename

    def fail_install(self, target):
        if self.parent.name == "incoming":
            raise OSError("fixture: cannot replace plugin")
        return real_rename(self, target)

    with monkeypatch.context() as patch:
        patch.setattr(Path, "rename", fail_install)
        assert run_install(installer, bundle) == 1
    assert jar.read_bytes() == original
    assert list(plugins.iterdir()) == [plugins / "ragon"]
    assert run_install(installer, bundle) == 0
    assert jar.read_bytes() != original
