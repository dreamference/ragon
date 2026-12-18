"""Tests for the four-tier configuration path resolver.

Covers every branch of ``ConfigPathResolver.resolve_path``, the ``user_path`` accessor and the
``is_repository_file`` classification of the path a resolver returned.
"""

from pathlib import Path

from dreamference.config import config_path_resolver
from dreamference.config.config_path_resolver import ConfigPathResolver


def test_the_module_constants_are_relative_and_user_level():
    assert Path("dreamference.toml") == config_path_resolver.LOCAL_DREAMFERENCE_CONFIG_PATH
    assert not config_path_resolver.LOCAL_DREAMFERENCE_CONFIG_PATH.is_absolute()
    assert (Path.home() / ".config" / "dreamference" / "config.toml") == (
        config_path_resolver.GLOBAL_DREAMFERENCE_CONFIG_PATH
    )


def test_resolve_path_uses_an_explicit_path_over_everything(tmp_path, monkeypatch):
    named = tmp_path / "named.toml"
    monkeypatch.chdir(tmp_path)
    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", str(named))
    (tmp_path / "dreamference.toml").write_text("")
    assert (
        ConfigPathResolver.resolve_path("explicit.toml") == (tmp_path / "explicit.toml").resolve()
    )


def test_resolve_path_uses_the_environment_variable_next(tmp_path, monkeypatch):
    named = tmp_path / "named.toml"
    monkeypatch.chdir(tmp_path)
    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", str(named))
    (tmp_path / "dreamference.toml").write_text("")
    assert ConfigPathResolver.resolve_path() == named.resolve()


def test_resolve_path_prefers_a_local_toml_then_a_local_json(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(
        config_path_resolver, "GLOBAL_DREAMFERENCE_CONFIG_PATH", tmp_path / "global.toml"
    )
    (tmp_path / "dreamference.json").write_text("{}")
    assert ConfigPathResolver.resolve_path() == (tmp_path / "dreamference.json").resolve()
    (tmp_path / "dreamference.toml").write_text("")
    assert ConfigPathResolver.resolve_path() == (tmp_path / "dreamference.toml").resolve()


def test_resolve_path_falls_back_to_the_user_file_then_to_the_local_toml(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    user_level = tmp_path / "user" / "config.toml"
    monkeypatch.setattr(config_path_resolver, "GLOBAL_DREAMFERENCE_CONFIG_PATH", user_level)
    assert ConfigPathResolver.resolve_path() == (tmp_path / "dreamference.toml").resolve()
    user_level.parent.mkdir()
    user_level.write_text("")
    assert ConfigPathResolver.resolve_path() == user_level.resolve()


def test_user_path_is_the_user_level_configuration_file(tmp_path, monkeypatch):
    user_level = tmp_path / "user" / "config.toml"
    monkeypatch.setattr(config_path_resolver, "GLOBAL_DREAMFERENCE_CONFIG_PATH", user_level)
    assert ConfigPathResolver.user_path() == user_level


def test_is_repository_file_only_for_the_unchosen_working_folder(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    user_level = tmp_path / "user" / "config.toml"
    monkeypatch.setattr(config_path_resolver, "GLOBAL_DREAMFERENCE_CONFIG_PATH", user_level)
    user_level.parent.mkdir()
    user_level.write_text("")
    # No local file: the resolver falls back to the user's file, which is not a repository file.
    assert not ConfigPathResolver.is_repository_file(ConfigPathResolver.resolve_path())
    # Still the user's file: present files do not change who owns the path.
    assert not ConfigPathResolver.is_repository_file(ConfigPathResolver.resolve_path())
    local_toml = tmp_path / "dreamference.toml"
    local_json = tmp_path / "dreamference.json"
    local_toml.write_text("")
    assert ConfigPathResolver.is_repository_file(ConfigPathResolver.resolve_path())
    local_toml.unlink()
    local_json.write_text("{}")
    assert ConfigPathResolver.is_repository_file(ConfigPathResolver.resolve_path())
    local_json.unlink()
    assert not ConfigPathResolver.is_repository_file(ConfigPathResolver.resolve_path())


def test_is_repository_file_is_false_when_a_path_was_named(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    named = tmp_path / "named.toml"
    monkeypatch.setenv("DREAMFERENCE_CONFIG_PATH", str(named))
    assert not ConfigPathResolver.is_repository_file(named.resolve())
    assert not ConfigPathResolver.is_repository_file(ConfigPathResolver.resolve_path("a.toml"))
