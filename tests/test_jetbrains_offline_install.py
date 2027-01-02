import importlib.util
import os
import signal
import stat
import subprocess
import sys
import zipfile
from pathlib import Path, PureWindowsPath
from unittest.mock import Mock

import pytest
from test_jetbrains_packaging import ROOT, make_zip

OLD_AGE = 2 * 60 * 60
REAL_RUN = subprocess.run
INSTALLER_COMMAND = "python3 scripts/jetbrains_offline_install.py plugin.zip"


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
    # The signer's answer is not read; a process list shows a computer without another installer.
    monkeypatch.setattr(installer.subprocess, "run", Mock(return_value=process_list()))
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


def process_list(*processes):
    """Answer like the system's process list: process, parent and command line."""
    return subprocess.CompletedProcess([], 0, stdout="\n".join(["1 0 /sbin/init", *processes]))


def old_marker(plugins, *, age=0):
    """Create the empty directory that installers without a lease file use as their lock."""
    marker = plugins / ".ragon-install.lock"
    marker.mkdir()
    created = marker.stat().st_mtime - age
    os.utime(marker, (created, created))
    return marker


def use_old_layout(plugins, version):
    """Keep a backup as "previous" in its stage, like installers without a lease file."""
    (obsolete,) = (
        path.parent
        for path in plugins.glob(".ragon-install-*/**/version.txt")
        if path.read_text() == version
    )
    (stage,) = plugins.glob(".ragon-install-*")
    obsolete.rename(stage / "previous")


def failing_delete(real_rmtree):
    """Fail to delete anything in the installer's stages, and delete the rest."""

    def rmtree(path, *args, **kwargs):
        if ".ragon-install-" not in str(path):
            real_rmtree(path, *args, **kwargs)
        elif not kwargs.get("ignore_errors"):
            raise OSError("fixture: the backup cannot be deleted")

    return rmtree


def failing_rename(blocked):
    """Fail the renames that "blocked" names, and do the rest."""
    real_rename = Path.rename

    def rename(self, target):
        if blocked(self, Path(target)):
            raise OSError("fixture: interrupted rename")
        return real_rename(self, target)

    return rename


def install_entries(plugins):
    return [path for path in plugins.iterdir() if path.name != ".ragon-install.lease"]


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


@pytest.mark.parametrize(
    "name",
    ["ragon/../escape", "ragon\\escape", "ragon/Lib/Other.jar", "ragon/aux .jar", "ragon/COM¹.txt"],
)
def test_unsafe_or_conflicting_paths_are_refused(installer, bundle, name):
    plugin, _, _, plugins = bundle
    with zipfile.ZipFile(plugin, "a") as archive:
        member = zipfile.ZipInfo("name")
        member.filename = name  # Windows would write its own separator as "/"
        archive.writestr(member, b"data")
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
    assert install_entries(plugins) == [plugins / "ragon"]


def test_fresh_install_accepts_gradle_archive_root(installer, bundle):
    plugin, _, _, plugins = bundle
    make_zip(plugin, top="plugin")
    assert run_install(installer, bundle) == 0
    assert install_entries(plugins) == [plugins / "ragon"]
    assert (plugins / "ragon/lib/plugin.jar").is_file()


@pytest.mark.parametrize("existing", [False, True], ids=["fresh", "replacement"])
@pytest.mark.parametrize("foreign_jar", ["large", "unreadable"])
def test_install_tolerates_unrelated_jars(installer, bundle, monkeypatch, existing, foreign_jar):
    plugin, _, _, plugins = bundle
    if existing:
        make_zip(plugin, version="0.9.10", top="plugin")
        with zipfile.ZipFile(plugin) as archive:
            archive.extractall(plugins)
    make_zip(plugin, top="plugin")
    with zipfile.ZipFile(plugin) as archive:
        expected = archive.read("plugin/lib/plugin.jar")

    jar = plugins / "foreign/lib/foreign.jar"
    jar.parent.mkdir(parents=True)
    if foreign_jar == "large":
        limit = plugin.stat().st_size
        monkeypatch.setattr(installer, "MAX_ARCHIVE", limit)
        with zipfile.ZipFile(jar, "w") as archive:
            archive.writestr(installer.DESCRIPTOR, "<idea-plugin><id>foreign</id></idea-plugin>")
            archive.writestr("payload.bin", b" " * limit)
        assert jar.stat().st_size > limit
    else:
        jar.write_bytes(b"")
    original = jar.read_bytes()

    assert run_install(installer, bundle) == 0
    destination = plugins / ("plugin" if existing else "ragon")
    assert set(install_entries(plugins)) == {destination, plugins / "foreign"}
    assert (destination / "lib/plugin.jar").read_bytes() == expected
    assert jar.read_bytes() == original


def test_refusal_names_plugin_with_oversized_descriptor(installer, bundle, monkeypatch, capsys):
    _, _, _, plugins = bundle
    jar = plugins / "foreign/lib/foreign.jar"
    jar.parent.mkdir(parents=True)
    monkeypatch.setattr(installer, "MAX_SMALL_FILE", 1024)
    with zipfile.ZipFile(jar, "w") as archive:
        archive.writestr(installer.DESCRIPTOR, b" " * 1025)

    assert run_install(installer, bundle) == 1
    assert "cannot inspect installed plugin 'foreign': oversized plugin descriptor" in (
        capsys.readouterr().err
    )
    assert install_entries(plugins) == [plugins / "foreign"]


def test_install_does_not_require_pathlib_is_reserved(installer, bundle, monkeypatch):
    unavailable = Mock(side_effect=AttributeError("is_reserved"))
    monkeypatch.setattr(PureWindowsPath, "is_reserved", unavailable, raising=False)
    assert run_install(installer, bundle) == 0
    unavailable.assert_not_called()


@pytest.mark.parametrize("version", ["0.9.10", "0.9.11", "0.9.12"])
def test_replaces_ide_installed_copy(installer, bundle, version, capsys):
    plugin, _, _, plugins = bundle
    make_zip(plugin, version=version, top="plugin", extra={"plugin/old.txt": "old install"})
    with zipfile.ZipFile(plugin) as archive:
        archive.extractall(plugins)
    make_zip(plugin, top="plugin")
    with zipfile.ZipFile(plugin) as archive:
        expected = archive.read("plugin/lib/plugin.jar")

    assert run_install(installer, bundle) == 0
    assert install_entries(plugins) == [plugins / "plugin"]
    assert not (plugins / "plugin/old.txt").exists()
    assert (plugins / "plugin/lib/plugin.jar").read_bytes() == expected
    assert f"Installed Ragon 0.9.11 to {plugins / 'plugin'}" in capsys.readouterr().out


def test_refuses_standalone_ragon_jar(installer, bundle, capsys):
    plugin, _, _, plugins = bundle
    jar = plugins / "standalone.jar"
    with zipfile.ZipFile(plugin) as archive:
        original = archive.read("ragon/lib/plugin.jar")
    jar.write_bytes(original)

    assert run_install(installer, bundle) == 1
    assert jar.name in capsys.readouterr().err
    assert install_entries(plugins) == [jar]
    assert jar.read_bytes() == original


def test_refuses_linked_ragon_directory(installer, bundle, capsys):
    plugin, _, _, plugins = bundle
    with zipfile.ZipFile(plugin) as archive:
        archive.extractall(plugin.parent)
    original = plugin.parent / "ragon"
    link = plugins / "linked-plugin"
    link.symlink_to(original, target_is_directory=True)

    assert run_install(installer, bundle) == 1
    assert link.name in capsys.readouterr().err
    assert install_entries(plugins) == [link]
    assert link.is_symlink() and link.samefile(original)
    assert (original / "lib/plugin.jar").is_file()


@pytest.mark.parametrize(
    "layout", ["META-INF/plugin.xml", "classes/META-INF/plugin.xml", "lib/plugin.zip"]
)
def test_replaces_ragon_in_other_ide_supported_layouts(installer, bundle, layout):
    _, _, _, plugins = bundle
    old = plugins / "unpacked"
    descriptor = old / layout
    descriptor.parent.mkdir(parents=True)
    xml = "<idea-plugin><id>ai.dreamference.ragon</id></idea-plugin>"
    if descriptor.suffix == ".zip":
        with zipfile.ZipFile(descriptor, "w") as archive:
            archive.writestr("META-INF/plugin.xml", xml)
    else:
        descriptor.write_text(xml)

    assert run_install(installer, bundle) == 0
    assert install_entries(plugins) == [old]
    assert not descriptor.exists()
    assert (old / "lib/plugin.jar").is_file()


def test_refuses_multiple_existing_ragon_copies(installer, bundle, capsys):
    plugin, _, _, plugins = bundle
    copies = ("ragon", "plugin")
    for top in copies:
        make_zip(plugin, top=top, extra={f"{top}/old.txt": top})
        with zipfile.ZipFile(plugin) as archive:
            archive.extractall(plugins)

    assert run_install(installer, bundle) == 1
    error = capsys.readouterr().err
    assert "multiple Ragon plugins found: plugin, ragon" in error
    assert {path.name for path in install_entries(plugins)} == set(copies)
    for top in copies:
        assert (plugins / top / "old.txt").read_text() == top


@pytest.mark.parametrize("top", ["ragon", "plugin"])
def test_replacement_restores_previous_version_on_rename_error(installer, bundle, monkeypatch, top):
    plugin, _, _, plugins = bundle
    make_zip(plugin, top=top)
    with zipfile.ZipFile(plugin) as archive:
        archive.extractall(plugins)
    jar = plugins / top / "lib/plugin.jar"
    original = jar.read_bytes()
    make_zip(plugin, version="0.9.12", top=top)
    real_rename = Path.rename

    def fail_install(self, target):
        if self.parent.name == "incoming":
            raise OSError("fixture: cannot replace plugin")
        return real_rename(self, target)

    with monkeypatch.context() as patch:
        patch.setattr(Path, "rename", fail_install)
        assert run_install(installer, bundle) == 1
    assert jar.read_bytes() == original
    assert install_entries(plugins) == [plugins / top]
    assert run_install(installer, bundle) == 0
    assert jar.read_bytes() != original


def test_a_lock_left_by_a_killed_run_does_not_block_the_next(installer, bundle):
    _, _, _, plugins = bundle
    old_marker(plugins)

    assert run_install(installer, bundle) == 0
    assert (plugins / "ragon/lib/plugin.jar").is_file()
    assert not (plugins / ".ragon-install.lock").exists()


@pytest.mark.parametrize(
    ("top", "default_occupied"),
    [
        ("ragon", False),
        ("previous-ragon", False),
        ("previous-ragon", True),
    ],
)
def test_retry_restores_the_stranded_plugin_before_replacing_it(
    installer, bundle, monkeypatch, top, default_occupied
):
    plugin, _, _, plugins = bundle
    make_zip(plugin, top=top, extra={f"{top}/old.txt": "previous version"})
    with zipfile.ZipFile(plugin) as archive:
        archive.extractall(plugins)
    destination = plugins / top
    unrelated = plugins / "ragon/unrelated.txt"
    if default_occupied:
        unrelated.parent.mkdir()
        unrelated.write_text("another plugin")
    make_zip(plugin, version="0.9.12")
    real_rename = Path.rename

    def interrupt_install(self, target):
        if self.parent.name in {"incoming", "rollback"}:
            raise OSError("fixture: installation and immediate rollback were interrupted")
        return real_rename(self, target)

    with monkeypatch.context() as patch:
        patch.setattr(Path, "rename", interrupt_install)
        assert run_install(installer, bundle) == 1
    assert not destination.exists()

    def fail_install(self, target):
        if self.parent.name == "incoming":
            raise OSError("fixture: replacement failed again")
        return real_rename(self, target)

    with monkeypatch.context() as patch:
        patch.setattr(Path, "rename", fail_install)
        assert run_install(installer, bundle) == 1
    assert (destination / "old.txt").is_file()

    assert run_install(installer, bundle) == 0
    assert (destination / "lib/plugin.jar").is_file()
    assert not (destination / "old.txt").exists()
    occupied = {unrelated.parent} if default_occupied else set()
    # The interrupted run's stage stays behind without a backup.
    installed = {path for path in install_entries(plugins) if not path.name.startswith(".")}
    assert installed == {destination} | occupied
    assert unrelated.is_file() == default_occupied


def test_a_live_installer_keeps_the_lock(installer, bundle):
    _, _, _, plugins = bundle
    with installer.installation_stage(plugins):
        assert run_install(installer, bundle) == 1
        assert not (plugins / "ragon").exists()
    assert run_install(installer, bundle) == 0


def test_restores_a_backup_from_the_old_installer_layout(installer, bundle):
    plugin, _, _, plugins = bundle
    stage = plugins / ".ragon-install-interrupted"
    stage.mkdir(mode=0o700)
    make_zip(plugin, extra={"ragon/old.txt": "previous version"})
    with zipfile.ZipFile(plugin) as archive:
        archive.extractall(stage)
    (stage / "ragon").rename(stage / "previous")
    old_marker(plugins)

    assert run_install(installer, bundle) == 0
    assert (plugins / "ragon/lib/plugin.jar").is_file()
    assert not (stage / "previous").exists()


@pytest.mark.skipif(not hasattr(signal, "SIGSTOP"), reason="needs a suspended process")
@pytest.mark.parametrize(
    "age",
    [0, OLD_AGE],
)
def test_a_live_old_installer_keeps_its_marker(installer, bundle, tmp_path, capsys, age):
    """A real suspended process with the installer's name, found in the system's own list."""
    _, _, _, plugins = bundle
    marker = old_marker(plugins, age=age)
    script = tmp_path / "older release/jetbrains_offline_install.py"
    script.parent.mkdir()
    script.write_text("import time\ntime.sleep(600)\n")
    quiet = installer.subprocess.run.return_value

    def run(command, **kwargs):
        return REAL_RUN(command, **kwargs) if command[0] == "ps" else quiet

    installer.subprocess.run.side_effect = run
    with subprocess.Popen([sys.executable, str(script)]) as older:
        try:
            older.send_signal(signal.SIGSTOP)
            assert run_install(installer, bundle) == 1
        finally:
            older.kill()
    assert "delete '.ragon-install.lock'" in capsys.readouterr().err
    assert install_entries(plugins) == [marker]
    marker.rmdir()  # The old installer's own release: its marker must still be there and empty.
    installer.subprocess.run.side_effect = None
    assert run_install(installer, bundle) == 0


@pytest.mark.parametrize(
    "answer",
    [
        FileNotFoundError("ps"),
        subprocess.TimeoutExpired("ps", 60),
        subprocess.CompletedProcess([], 0, stdout=""),
        subprocess.CompletedProcess([], 0, stdout="1 0 /sbin/init\nnot a process"),
        process_list(f"70 1 {INSTALLER_COMMAND}"),
        process_list(r'70 1 python.exe "C:\older release\jetbrains_offline_install.py" plugin.zip'),
    ],
)
def test_an_old_marker_stays_when_its_installer_may_run(installer, bundle, answer, capsys):
    _, _, _, plugins = bundle
    marker = old_marker(plugins, age=OLD_AGE)

    def run(command, **kwargs):
        if command[0] == "/fixture/java":
            return None
        if isinstance(answer, Exception):
            raise answer
        return answer

    installer.subprocess.run.side_effect = run
    assert run_install(installer, bundle) == 1
    assert "delete '.ragon-install.lock'" in capsys.readouterr().err
    assert install_entries(plugins) == [marker]


def test_an_old_marker_with_a_process_list_without_pid_one(installer, bundle, capsys):
    _, _, _, plugins = bundle
    marker = old_marker(plugins, age=OLD_AGE)
    installer.subprocess.run.return_value = subprocess.CompletedProcess(
        [], 0, stdout="70 1 a list without the first process"
    )

    if os.name == "nt":
        assert run_install(installer, bundle) == 0
        assert not marker.exists()
    else:
        assert run_install(installer, bundle) == 1
        assert "delete '.ragon-install.lock'" in capsys.readouterr().err
        assert install_entries(plugins) == [marker]


def test_an_old_marker_that_changes_hands_during_the_check_stays(installer, bundle):
    _, _, _, plugins = bundle
    marker = old_marker(plugins, age=OLD_AGE)

    def run(command, **kwargs):
        if command[0] != "/fixture/java":
            marker.rmdir()
            marker.mkdir()
        return process_list()

    installer.subprocess.run.side_effect = run
    assert run_install(installer, bundle) == 1
    assert install_entries(plugins) == [marker]


def test_this_run_and_the_shell_that_started_it_do_not_count_as_older(installer, bundle):
    _, _, _, plugins = bundle
    old_marker(plugins)
    installer.subprocess.run.return_value = process_list(
        f"70 1 bash -c {INSTALLER_COMMAND}",
        f"{os.getpid()} 70 {INSTALLER_COMMAND}",
        "80 1 pytest tests/test_jetbrains_offline_install.py",
    )
    assert run_install(installer, bundle) == 0


def test_windows_uses_its_own_process_list(installer, monkeypatch):
    monkeypatch.setattr(installer, "WINDOWS", os.name)
    answer = subprocess.CompletedProcess([], 0, stdout=f"4 0 \r\n70 4 {INSTALLER_COMMAND}\r\n")
    run = Mock(return_value=answer)
    monkeypatch.setattr(installer.subprocess, "run", run)
    assert installer.another_installer_runs()
    assert run.call_args.args[0][0] == "powershell"


@pytest.mark.parametrize(
    ("platform", "command"),
    [
        ("nt", r'python.exe "C:\IDE tools\JetBrains_Offline_Install.PY" plugin.zip'),
        ("posix", "python3 scripts/JETBRAINS_OFFLINE_INSTALL.py plugin.zip"),
    ],
    ids=["windows", "posix"],
)
def test_a_live_legacy_installer_with_a_case_variant_keeps_its_marker(
    installer, bundle, monkeypatch, platform, command
):
    _, _, _, plugins = bundle
    marker = old_marker(plugins)
    monkeypatch.setattr(installer, "WINDOWS", os.name if platform == "nt" else "nt")
    installer.subprocess.run.return_value = process_list(f"{os.getpid() + 1} 1 {command}")

    with pytest.raises(installer.PackagingError, match="an older installer may still be running"):
        installer.remove_old_marker(marker)

    assert marker.is_dir()


def test_windows_does_not_take_its_own_process_check_for_an_installer(
    installer, bundle, monkeypatch
):
    """Windows lists the check itself too, as a child of this run with its whole command line."""
    _, _, _, plugins = bundle
    marker = old_marker(plugins)
    monkeypatch.setattr(installer, "WINDOWS", os.name)

    def run(command, **kwargs):
        check = subprocess.list2cmdline(command)
        return process_list(
            f"{os.getpid()} 1 {INSTALLER_COMMAND}", f"{os.getpid() + 1} {os.getpid()} {check}"
        )

    installer.subprocess.run.side_effect = run
    installer.remove_old_marker(marker)
    assert not marker.exists()


@pytest.mark.parametrize("step", ["touch", "rmdir"])
def test_a_kill_while_the_marker_changes_leaves_none_of_the_old_kind(
    installer, bundle, monkeypatch, step
):
    _, _, _, plugins = bundle
    marker = plugins / ".ragon-install.lock"

    def killed(self, *args, **kwargs):
        raise OSError("fixture: killed at this step")

    with monkeypatch.context() as patch:
        patch.setattr(Path, step, killed)
        run_install(installer, bundle)
    assert not marker.is_dir()
    assert run_install(installer, bundle) == 0
    assert not marker.exists()


def test_an_old_installer_cannot_enter_or_release_a_live_installation(installer, bundle):
    _, _, _, plugins = bundle
    marker = plugins / ".ragon-install.lock"
    with installer.installation_stage(plugins):
        with pytest.raises(FileExistsError):
            marker.mkdir()
        with pytest.raises(OSError):
            marker.rmdir()
    assert install_entries(plugins) == []


def test_a_marker_of_a_killed_new_installer_is_taken_over_at_once(installer, bundle, monkeypatch):
    _, _, _, plugins = bundle
    marker = plugins / ".ragon-install.lock"
    real_rmdir = Path.rmdir

    def killed(self):
        if self.name == marker.name:
            raise OSError("fixture: killed before the release")
        return real_rmdir(self)

    def killed_unlink(self, missing_ok=False):
        raise OSError("fixture: killed before the release")

    with monkeypatch.context() as patch:
        patch.setattr(Path, "rmdir", killed)
        patch.setattr(Path, "unlink", killed_unlink)
        assert run_install(installer, bundle) == 1
    assert marker.exists()

    assert run_install(installer, bundle) == 0
    assert not marker.exists()


@pytest.mark.parametrize("name", ["foreign", "lease-owner"])
def test_a_marker_with_foreign_content_is_refused(installer, bundle, tmp_path, name, capsys):
    _, _, _, plugins = bundle
    marker = old_marker(plugins)
    (marker / name).symlink_to(tmp_path / "elsewhere")
    os.utime(marker, (0, 0))

    assert run_install(installer, bundle) == 1
    assert "unsafe installation lock directory" in capsys.readouterr().err
    assert (marker / name).is_symlink()
    assert not (tmp_path / "elsewhere").exists()


@pytest.mark.parametrize("delete_always_fails", [False, True])
@pytest.mark.parametrize("old_layout", [False, True])
def test_a_second_interruption_restores_the_newest_plugin(
    installer, bundle, monkeypatch, delete_always_fails, old_layout
):
    plugin, _, _, plugins = bundle
    destination = plugins / "ragon"

    def release(version):
        make_zip(plugin, version=version, extra={"ragon/version.txt": version})

    fail_delete = failing_delete(installer.shutil.rmtree)
    interrupt = failing_rename(
        lambda source, target: target.name == "ragon" and target.parent.name != "rollback"
    )
    fail_incoming = failing_rename(lambda source, target: source.parent.name == "incoming")

    release("0.9.11")
    assert run_install(installer, bundle) == 0
    release("0.9.12")
    with monkeypatch.context() as patch:
        patch.setattr(installer.shutil, "rmtree", fail_delete)
        assert run_install(installer, bundle) == 1
    assert (destination / "version.txt").read_text() == "0.9.12"
    if old_layout:
        use_old_layout(plugins, "0.9.11")

    release("0.9.13")
    with monkeypatch.context() as patch:
        if delete_always_fails:
            patch.setattr(installer.shutil, "rmtree", fail_delete)
        patch.setattr(Path, "rename", interrupt)
        assert run_install(installer, bundle) == 1
    assert not destination.exists()

    with monkeypatch.context() as patch:
        patch.setattr(Path, "rename", fail_incoming)
        assert run_install(installer, bundle) == 1
    assert (destination / "version.txt").read_text() == "0.9.12"
    assert run_install(installer, bundle) == 0
    assert (destination / "version.txt").read_text() == "0.9.13"
