"""Unit tests for four-tier configuration path resolution and environment overrides."""

from pathlib import Path

import pytest

from dreamference.config import config_path_resolver
from dreamference.config.config_path_resolver import ConfigPathResolver


@pytest.fixture(autouse=True)
def _clear_config_path_env(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("DREAMFERENCE_CONFIG_PATH", raising=False)


def test_module_constants_define_relative_local_and_home_global_paths() -> None:
    assert Path("dreamference.toml") == config_path_resolver.LOCAL_DREAMFERENCE_CONFIG_PATH
    assert not config_path_resolver.LOCAL_DREAMFERENCE_CONFIG_PATH.is_absolute()
    expected_global = Path.home() / ".config" / "dreamference" / "config.toml"
    assert expected_global == config_path_resolver.GLOBAL_DREAMFERENCE_CONFIG_PATH


def test_resolve_path_prefers_explicit_custom_path_over_all_tiers(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(tmp_path)
    user_cfg = tmp_path / "user" / "config.toml"
    user_cfg.parent.mkdir()
    user_cfg.write_text("")
    monkeypatch.setattr(config_path_resolver, "GLOBAL_DREAMFERENCE_CONFIG_PATH", user_cfg)
    (tmp_path / "dreamference.toml").write_text("")
    (tmp_path / "dreamference.json").write_text("{}")
    env_cfg = tmp_path / "from_env.toml"
    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", str(env_cfg))

    assert (
        ConfigPathResolver.resolve_path("custom/explicit.toml")
        == (tmp_path / "custom" / "explicit.toml").resolve()
    )
    abs_target = tmp_path / "abs.toml"
    assert ConfigPathResolver.resolve_path(str(abs_target)) == abs_target.resolve()
    assert ConfigPathResolver.resolve_path("") == env_cfg.resolve()


def test_resolve_path_uses_env_override_over_local_and_global_files(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(tmp_path)
    user_cfg = tmp_path / "user" / "config.toml"
    user_cfg.parent.mkdir()
    user_cfg.write_text("")
    monkeypatch.setattr(config_path_resolver, "GLOBAL_DREAMFERENCE_CONFIG_PATH", user_cfg)
    (tmp_path / "dreamference.toml").write_text("")
    (tmp_path / "dreamference.json").write_text("{}")

    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", "sub/env.toml")
    assert ConfigPathResolver.resolve_path() == (tmp_path / "sub" / "env.toml").resolve()

    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", "")
    assert ConfigPathResolver.resolve_path() == (tmp_path / "dreamference.toml").resolve()


def test_resolve_path_falls_through_local_toml_local_json_global_and_default(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(tmp_path)
    user_cfg = tmp_path / "user" / "config.toml"
    monkeypatch.setattr(config_path_resolver, "GLOBAL_DREAMFERENCE_CONFIG_PATH", user_cfg)

    assert ConfigPathResolver.resolve_path() == (tmp_path / "dreamference.toml").resolve()

    user_cfg.parent.mkdir()
    user_cfg.write_text("")
    assert ConfigPathResolver.resolve_path() == user_cfg.resolve()

    (tmp_path / "dreamference.json").write_text("{}")
    assert ConfigPathResolver.resolve_path() == (tmp_path / "dreamference.json").resolve()

    (tmp_path / "dreamference.toml").write_text("")
    assert ConfigPathResolver.resolve_path() == (tmp_path / "dreamference.toml").resolve()


def test_user_path_returns_global_configuration_path(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    user_cfg = tmp_path / "user" / "config.toml"
    monkeypatch.setattr(config_path_resolver, "GLOBAL_DREAMFERENCE_CONFIG_PATH", user_cfg)
    assert ConfigPathResolver.user_path() == user_cfg


def test_is_repository_file_distinguishes_working_folder_from_user_file(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(tmp_path)
    user_cfg = tmp_path / "user" / "config.toml"
    monkeypatch.setattr(config_path_resolver, "GLOBAL_DREAMFERENCE_CONFIG_PATH", user_cfg)

    assert ConfigPathResolver.is_repository_file(ConfigPathResolver.resolve_path())

    user_cfg.parent.mkdir()
    user_cfg.write_text("")
    assert not ConfigPathResolver.is_repository_file(ConfigPathResolver.resolve_path())
    assert not ConfigPathResolver.is_repository_file(Path("user/config.toml"))

    local_json = tmp_path / "dreamference.json"
    local_json.write_text("{}")
    assert ConfigPathResolver.is_repository_file(ConfigPathResolver.resolve_path())

    local_toml = tmp_path / "dreamference.toml"
    local_toml.write_text("")
    assert ConfigPathResolver.is_repository_file(ConfigPathResolver.resolve_path())


def test_is_repository_file_is_false_when_custom_path_is_given(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(
        config_path_resolver, "GLOBAL_DREAMFERENCE_CONFIG_PATH", tmp_path / "user" / "config.toml"
    )
    (tmp_path / "dreamference.toml").write_text("")

    resolved = ConfigPathResolver.resolve_path("a.toml")
    assert not ConfigPathResolver.is_repository_file(resolved, "a.toml")
    assert not ConfigPathResolver.is_repository_file(
        ConfigPathResolver.resolve_path("dreamference.toml"), custom_path="dreamference.toml"
    )
    assert ConfigPathResolver.is_repository_file(
        ConfigPathResolver.resolve_path(""), custom_path=""
    )


def test_is_repository_file_is_false_when_env_override_is_set(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(
        config_path_resolver, "GLOBAL_DREAMFERENCE_CONFIG_PATH", tmp_path / "user" / "config.toml"
    )
    local_toml = tmp_path / "dreamference.toml"
    local_toml.write_text("")

    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", str(local_toml))
    assert not ConfigPathResolver.is_repository_file(ConfigPathResolver.resolve_path())

    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", "")
    assert ConfigPathResolver.is_repository_file(ConfigPathResolver.resolve_path())
