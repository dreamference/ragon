"""`ragon-admin init` and a config file that holds the access token (tracker #3833).

The file is its owner's alone from before the token is in it, its copy too, and a file that
belongs to another account is left as it is.
"""

from __future__ import annotations

import json
import os
import stat
from pathlib import Path

import pytest

from dreamference.config import config_file_storage_manager as storage_module
from dreamference.config import config_generator as generator_module
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.config_generator import generate_default_init_config

posix_modes = pytest.mark.skipif(os.name == "nt", reason="POSIX permission bits")

VALUE = "test-value"
OTHERS = stat.S_IRWXG | stat.S_IRWXO


def _mode(path) -> int:
    return stat.S_IMODE(path.stat().st_mode)


@pytest.fixture
def open_umask():
    previous = os.umask(0o022)
    yield
    os.umask(previous)


@pytest.fixture
def rights_at_write(monkeypatch):
    """The rights of the file the settings are being written into, as they are written."""
    seen = []
    real = json.dump

    def dump(data, handle, **kwargs):
        seen.append(stat.S_IMODE(os.fstat(handle.fileno()).st_mode))
        real(data, handle, **kwargs)

    monkeypatch.setattr(storage_module.json, "dump", dump)
    return seen


def _wide(path, data) -> None:
    path.write_text(json.dumps(data))
    path.chmod(0o644)


@posix_modes
@pytest.mark.parametrize("existing", [True, False])
def test_the_token_is_never_in_a_file_others_can_read(
    tmp_path, open_umask, rights_at_write, existing
):
    path = tmp_path / "named.json"
    if existing:
        _wide(path, {"agent_runner": "codex"})
    generate_default_init_config(path, {"hf_token": VALUE})
    assert rights_at_write == [0o600]
    assert _mode(path) == 0o600
    assert json.loads(path.read_text())["hf_token"] == VALUE


@posix_modes
def test_a_file_that_already_holds_the_token_is_narrowed(tmp_path, open_umask):
    path = tmp_path / "named.json"
    _wide(path, {"hf_token": VALUE})
    generate_default_init_config(path, {"hf_token": VALUE})
    assert _mode(path) == 0o600


@posix_modes
def test_the_copy_of_a_file_that_holds_the_token_is_its_owners_alone(tmp_path, open_umask):
    path = tmp_path / "named.json"
    _wide(path, {"hf_token": VALUE})
    generate_default_init_config(path, {"hf_token": "another"})
    assert _mode(path) == 0o600
    assert _mode(tmp_path / "named.json.bak") & OTHERS == 0


@posix_modes
def test_a_file_without_a_token_keeps_its_rights(tmp_path, open_umask):
    path = tmp_path / "named.json"
    _wide(path, {"agent_runner": "codex"})
    generate_default_init_config(path, {"agent_runner": "other-runner"})
    assert _mode(path) == 0o644


@posix_modes
@pytest.mark.parametrize("given", [{"hf_token": "another"}, {"agent_runner": "other-runner"}])
def test_a_token_file_of_another_account_is_refused(tmp_path, monkeypatch, given):
    path = tmp_path / "named.json"
    _wide(path, {"hf_token": VALUE})
    before = path.read_bytes()
    mine = os.geteuid()
    monkeypatch.setattr(os, "geteuid", lambda: mine + 1)
    with pytest.raises(ValueError, match="belongs to another account"):
        generate_default_init_config(path, given)
    assert path.read_bytes() == before
    assert _mode(path) == 0o644
    assert [p.name for p in tmp_path.iterdir()] == ["named.json"]


@pytest.fixture
def rights_at_creation(monkeypatch):
    """The rights of each file the settings or their copy are created with, by its name."""
    seen = {}
    real = os.open

    def opened(path, flags, *args, **kwargs):
        descriptor = real(path, flags, *args, **kwargs)
        if flags & os.O_CREAT and "named.json" in str(path):
            seen[Path(path).name] = stat.S_IMODE(os.fstat(descriptor).st_mode)
        return descriptor

    monkeypatch.setattr(os, "open", opened)
    return seen


@posix_modes
def test_a_token_another_init_adds_before_the_write_is_never_open(
    tmp_path, monkeypatch, open_umask, rights_at_creation, rights_at_write
):
    path = tmp_path / "named.json"
    _wide(path, {"agent_runner": "codex"})
    real = ConfigFileStorageManager.save_config_dict

    def save(*args, **kwargs):
        # The other `init` ends between this one's first look at the file and its write.
        path.write_text(json.dumps({"agent_runner": "codex", "hf_token": VALUE}))
        return real(*args, **kwargs)

    monkeypatch.setattr(ConfigFileStorageManager, "save_config_dict", save)
    generate_default_init_config(path, {"agent_runner": "other-runner"})
    assert json.loads(path.read_text()) == {"agent_runner": "other-runner", "hf_token": VALUE}
    staged = [mode for name, mode in rights_at_creation.items() if name.endswith(".tmp")]
    assert staged == [0o600]
    assert rights_at_write == [0o600]
    assert _mode(path) == 0o600


@posix_modes
def test_the_copy_of_a_token_another_init_adds_is_its_owners_alone(
    tmp_path, monkeypatch, open_umask, rights_at_creation
):
    path = tmp_path / "named.json"
    _wide(path, {"agent_runner": "codex"})
    real = generator_module._copy_beside

    def copy(*args, **kwargs):
        path.write_text(json.dumps({"agent_runner": "codex", "hf_token": VALUE}))
        return real(*args, **kwargs)

    monkeypatch.setattr(generator_module, "_copy_beside", copy)
    generate_default_init_config(path, {"agent_runner": "other-runner"})
    copied = tmp_path / "named.json.bak"
    assert VALUE in copied.read_text()
    assert rights_at_creation["named.json.bak"] == 0o600
    assert _mode(copied) == 0o600
    assert _mode(path) == 0o600


@posix_modes
@pytest.mark.parametrize("existing", [True, False])
def test_any_save_of_the_token_is_its_owners_alone(
    tmp_path, open_umask, rights_at_creation, rights_at_write, existing
):
    path = tmp_path / "named.json"
    if existing:
        _wide(path, {"hf_token": VALUE})
    data = {"agent_runner": "other-runner"} if existing else {"hf_token": VALUE}
    ConfigFileStorageManager.save_config_dict(path, data)
    assert list(rights_at_creation.values()) == [0o600]
    assert rights_at_write == [0o600]
    assert _mode(path) == 0o600


@posix_modes
def test_a_save_does_not_take_a_token_file_from_its_owner(tmp_path, monkeypatch, open_umask):
    path = tmp_path / "named.json"
    _wide(path, {"hf_token": VALUE})
    before = path.read_bytes()
    owner = path.stat()
    monkeypatch.setattr(os, "geteuid", lambda: owner.st_uid + 1)
    with pytest.raises(ValueError, match="belongs to another account"):
        ConfigFileStorageManager.save_config_dict(path, {"agent_runner": "other-runner"})
    assert path.read_bytes() == before
    assert [p.name for p in tmp_path.iterdir()] == ["named.json"]

    # Under sudo the file stays its owner's.
    given = []
    monkeypatch.setattr(os, "geteuid", lambda: 0)
    monkeypatch.setattr(os, "getuid", lambda: 0)
    monkeypatch.setattr(os, "fchown", lambda _fd, uid, gid: given.append((uid, gid)))
    ConfigFileStorageManager.save_config_dict(path, {"agent_runner": "other-runner"})
    assert given == [(owner.st_uid, owner.st_gid)]
    assert _mode(path) == 0o600
