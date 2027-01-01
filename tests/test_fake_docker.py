"""Regression tests for the Windows FakeDocker subprocess adapter."""

import subprocess

from tests.fake_docker import FakeDocker, _through_python


def test_windows_adapter_sends_tuple_commands_to_fake_docker(tmp_path, monkeypatch):
    docker = FakeDocker.install(tmp_path / "docker", monkeypatch)

    def launch(argv):
        assert argv[0] != "docker", "tuple argv bypassed the fake Docker script"
        return subprocess.run(argv, capture_output=True, check=True)

    run = _through_python(launch, docker.root / "bin" / "docker")
    run(("docker", "ps"))
    assert docker.argv() == [["ps"]]
