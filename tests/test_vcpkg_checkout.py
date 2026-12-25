"""The Windows voice step's cached vcpkg checkout recovers from a stopped run (#2254)."""

import shutil
import stat
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts" / "windows" / "vcpkg_checkout.py"
WORKFLOW = ROOT / ".github" / "workflows" / "rel11-windows-sidecars.yml"


def git(repo: Path, *args: str) -> str:
    """Run git in a test repository.

    Args:
        repo (Path): The repository.
        *args (str): The git arguments.

    Returns:
        str: What git printed, stripped.
    """
    who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"]
    return subprocess.run(
        ["git", "-C", str(repo), *who, *args], check=True, capture_output=True, text=True
    ).stdout.strip()


def remove_tree(folder: Path) -> None:
    """Remove a folder with git's objects in it, which are read-only and so stay on Windows."""
    for path in folder.rglob("*"):
        path.chmod(path.stat().st_mode | stat.S_IWRITE)
    shutil.rmtree(folder)


class Cache:
    """A small local source repository and the runner's cache folder beside it."""

    def __init__(self, base: Path) -> None:
        """Make the source: the baseline commit and one commit after it.

        Args:
            base (Path): An empty folder.
        """
        self.source = base / "source"
        self.source.mkdir()
        git(self.source, "init", "-q")
        for name in ("bootstrap", "ports"):
            (self.source / name).write_text(f"{name}\n")
        git(self.source, "add", ".")
        git(self.source, "commit", "-qm", "baseline")
        self.baseline = git(self.source, "rev-parse", "HEAD")
        (self.source / "ports").write_text("newer\n")
        git(self.source, "commit", "-qam", "newer")
        self.folder = base / "voice-inputs" / "vcpkg"
        self.folder.parent.mkdir()
        self.neighbour = self.folder.parent / "ggml-small.bin"
        self.neighbour.write_text("model\n")

    def run(self) -> None:
        """Run the step's script once and check the checkout it leaves."""
        done = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "--dir",
                str(self.folder),
                "--url",
                str(self.source),
                "--baseline",
                self.baseline,
            ],
            capture_output=True,
            text=True,
        )
        assert done.returncode == 0, done.stderr
        assert git(self.folder, "rev-parse", "HEAD") == self.baseline
        assert git(self.folder, "status", "--porcelain", "--untracked-files=no") == ""
        assert (self.folder / "ports").read_text() == "ports\n"
        assert self.neighbour.read_text() == "model\n"

    def healthy(self) -> Path:
        """Make a good checkout with an untracked mark that only a new clone would lose.

        Returns:
            Path: The mark.
        """
        self.run()
        mark = self.folder / "downloaded"
        mark.write_text("kept\n")
        return mark


@pytest.fixture
def cache(tmp_path: Path) -> Cache:
    """A source repository and an empty cache folder.

    Args:
        tmp_path (Path): The test's folder.

    Returns:
        Cache: The pair.
    """
    return Cache(tmp_path)


def test_a_healthy_checkout_is_not_cloned_again(cache: Cache) -> None:
    mark = cache.healthy()
    cache.run()
    assert mark.read_text() == "kept\n"


def test_a_wrong_revision_is_put_back_without_a_new_clone(cache: Cache) -> None:
    mark = cache.healthy()
    git(cache.folder, "checkout", "-q", "--detach", "origin/HEAD")
    cache.run()
    assert mark.read_text() == "kept\n"


def test_a_clone_stopped_before_its_checkout_ended_is_completed(cache: Cache) -> None:
    cache.healthy()
    (cache.folder / ".git" / "index").unlink()
    (cache.folder / "ports").unlink()
    cache.run()


def test_a_half_written_file_is_restored_without_a_new_clone(cache: Cache) -> None:
    mark = cache.healthy()
    (cache.folder / "ports").write_text("po")
    cache.run()
    assert mark.read_text() == "kept\n"


def test_a_clone_stopped_before_its_objects_arrived_is_made_again(cache: Cache) -> None:
    cache.healthy()
    remove_tree(cache.folder / ".git" / "objects")
    cache.run()


def test_a_clone_stopped_before_git_wrote_its_folder_is_made_again(cache: Cache) -> None:
    cache.healthy()
    remove_tree(cache.folder / ".git")
    cache.run()


def test_a_left_index_lock_does_not_stop_later_runs(cache: Cache) -> None:
    cache.healthy()
    (cache.folder / ".git" / "index.lock").write_text("")
    cache.run()


def test_the_voice_step_calls_the_script() -> None:
    step = WORKFLOW.read_text().split("- name: Voice inputs")[1].split("- name:")[0]
    assert "python scripts/windows/vcpkg_checkout.py --dir $vcpkg --baseline $baseline" in step
    assert "git clone" not in step
