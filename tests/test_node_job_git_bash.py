"""A node job's set-up and test commands start a real bash on Windows (#3873)."""

from dreamference.git_bash import GitBash


def test_a_bare_bash_becomes_gits_and_another_command_stays(monkeypatch):
    monkeypatch.setattr(GitBash, "executable", classmethod(lambda cls: "/git/bin/bash"))
    assert GitBash.command(["bash", "-c", "exit 4"]) == ["/git/bin/bash", "-c", "exit 4"]
    assert GitBash.command(["python3", "-c", "bash"]) == ["python3", "-c", "bash"]
    assert GitBash.command([]) == []
