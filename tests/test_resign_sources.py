"""Re-signing a published release's checksums: the `resign` job of resign-sources.yml, run for real.

The job's own `run:` scripts run in order with bash, ssh-keygen, awk and sha256sum on a made-up
release folder signed with a throwaway key. Only `gh` is replaced: it copies files to and from that
folder.
"""

import hashlib
import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "resign-sources.yml"
TAG, VERSION = "v1.2.3", "1.2.3"
SDIST = f"dreamference-{VERSION}.tar.gz"
WHEEL = f"dreamference-{VERSION}-py3-none-any.whl"
BINARY = "ragon-x86_64-unknown-linux-gnu.gz"
# A release from before the digest gets one; a later one must not keep the digest of the old list.
DIGEST = {"SHA256SUMS.digest", "SHA256SUMS.digest.sig"}
CHANGED = {SDIST, WHEEL, "SHA256SUMS", "SHA256SUMS.sig"} | DIGEST
FAKE_GH = """#!/bin/bash
set -e
verb=$2
shift 3
if [[ $verb == download ]]; then cp "$PUBLISHED"/* .; exit; fi
while [[ $# -gt 0 ]]; do
  case $1 in --clobber) shift ;; --repo) shift 2 ;; *) cp "$1" "$PUBLISHED"/; shift ;; esac
done
"""

pytestmark = pytest.mark.skipif(
    not all(shutil.which(tool) for tool in ("bash", "ssh-keygen", "sha256sum", "awk")),
    reason="needs bash, ssh-keygen, sha256sum and awk",
)


def new_key(path: Path) -> Path:
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(path)], check=True)
    return path


def shell() -> str:
    """The bash the steps run in; on Windows the one that keeps the caller's PATH order."""
    found = shutil.which("bash")
    assert found is not None
    if sys.platform == "win32":  # Git's outer bash.exe puts its own tools before the caller's
        inner = Path(found).parent.parent / "usr" / "bin" / "bash.exe"
        return str(inner) if inner.is_file() else found
    return "bash"


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


class Release:
    """A workspace as the job sees it, and the published release `gh` serves."""

    def __init__(self, root: Path) -> None:
        self.root = root
        self.key = new_key(root / "release-key")
        self.published = root / "published"
        self.workspace = root / "workspace"
        for folder in ("published", "bin", "workspace/dist", "workspace/source/ragon-rs"):
            (root / folder).mkdir(parents=True)
        # What the job checks out, and nothing else of the repository.
        checkout = yaml.safe_load(WORKFLOW.read_text())["jobs"]["resign"]["steps"][0]["with"]
        for name in checkout["sparse-checkout"].split():
            (self.workspace / "source" / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / name, self.workspace / "source" / name)
        public = self.key.with_suffix(".pub").read_text()
        (self.workspace / "source/ragon-rs/release-signing.pub").write_text("# key\n" + public)
        for name in (BINARY, "install.sh", SDIST, WHEEL):
            (self.published / name).write_text(f"published {name}\n", newline="\n")
        # As a release from 0.9.12 on: the program is in its target's list alone.
        target_list = self.published / BINARY.replace(".gz", ".sha256sums")
        target_list.write_text(f"{digest(self.published / BINARY)}  {BINARY}\n", newline="\n")
        for name in (SDIST, WHEEL):
            (self.workspace / "dist" / name).write_text(f"rebuilt {name}\n", newline="\n")
        sums = "".join(
            f"{digest(p)}  {p.name}\n" for p in sorted(self.published.iterdir()) if p.name != BINARY
        )
        (self.published / "SHA256SUMS").write_text(sums, newline="\n")  # sha256sum reads no CRLF
        self.sign(self.key)
        (root / "bin/gh").write_text(FAKE_GH)
        (root / "bin/gh").chmod(0o755)

    def sign(self, key: Path) -> None:
        (self.published / "SHA256SUMS.sig").unlink(missing_ok=True)
        subprocess.run(
            ["ssh-keygen", "-q", "-Y", "sign", "-f", str(key), "-n", "ragon-release", "SHA256SUMS"],
            cwd=self.published,
            check=True,
        )

    def snapshot(self) -> dict[str, bytes]:
        return {path.name: path.read_bytes() for path in self.published.iterdir()}

    def resign(self, secret: Path) -> tuple[bool, str]:
        """Run the job's `run:` steps until one fails: (all passed, the output)."""
        steps = yaml.safe_load(WORKFLOW.read_text())["jobs"]["resign"]["steps"]
        caller_path = os.environ.get("PATH", "")
        env = {
            "PATH": os.pathsep.join((str(self.root / "bin"), caller_path, "/usr/bin", "/bin")),
            "HOME": str(self.root),
            "TMPDIR": str(self.root),
            "PUBLISHED": str(self.published),
            "TAG": TAG,
            "VERSION": VERSION,
            "GITHUB_REPOSITORY": "owner/repo",
            "RELEASE_SIGNING_KEY": secret.read_text().rstrip("\n"),
        }
        output = ""
        for step in steps:
            if "run" not in step:
                continue
            done = subprocess.run(
                [shell(), "-e", "-c", step["run"]],
                cwd=self.workspace,
                env=env,
                capture_output=True,
                text=True,
                check=False,
                timeout=60,
            )
            output += done.stdout + done.stderr
            if done.returncode != 0:
                return False, output
        return True, output


@pytest.mark.parametrize("digest_before", [False, True])
def test_only_the_sources_and_their_two_lines_change_and_the_new_signature_holds(
    tmp_path, digest_before
):
    release = Release(tmp_path)
    if digest_before:
        for name in DIGEST:
            (release.published / name).write_text("of the old list\n", newline="\n")
    before = release.snapshot()

    passed, output = release.resign(release.key)

    assert passed, output
    after = release.snapshot()
    assert set(after) == set(before) | DIGEST
    assert {name for name in after if after[name] != before.get(name)} == CHANGED
    list_digest = hashlib.sha256(after["SHA256SUMS"]).hexdigest()
    assert after["SHA256SUMS.digest"] == f"{list_digest}  SHA256SUMS\n".encode()
    for name in (SDIST, WHEEL):
        assert after[name] == f"rebuilt {name}\n".encode()
    old, new = (s["SHA256SUMS"].decode().splitlines() for s in (before, after))
    assert [line for line in old if line not in new] == [
        line for line in old if line.split()[1] in (SDIST, WHEEL)
    ]
    assert sorted(line.split()[1] for line in new) == sorted(line.split()[1] for line in old)
    # The new attestation names every file of the release, the program its target alone lists too.
    attested = (release.workspace / "attested.sha256").read_text().splitlines()
    assert sorted(line.replace(" *", "  ") for line in attested) == sorted(
        f"{hashlib.sha256(data).hexdigest()}  {name}" for name, data in after.items()
    )
    for command, stdin in (
        (["sha256sum", "-c", "--strict", "SHA256SUMS"], b""),
        (
            [
                *["ssh-keygen", "-Y", "verify", "-f", str(release.workspace / "trusted")],
                *["-I", "ragon-release", "-n", "ragon-release", "-s", "SHA256SUMS.sig"],
            ],
            after["SHA256SUMS"],
        ),
        (
            [
                *["ssh-keygen", "-Y", "verify", "-f", str(release.workspace / "trusted")],
                *["-I", "ragon-release", "-n", "ragon-release-digest"],
                *["-s", "SHA256SUMS.digest.sig"],
            ],
            after["SHA256SUMS.digest"],
        ),
    ):
        if sys.platform == "win32":  # Windows' own ssh-keygen can wait on a piped input for ever
            command = [str(Path(shell()).parent / command[0]), *command[1:]]
        subprocess.run(
            command,
            cwd=release.published,
            input=stdin,
            check=True,
            capture_output=True,
            timeout=60,
        )


def test_a_signing_secret_that_is_not_the_release_key_publishes_nothing(tmp_path):
    release = Release(tmp_path)
    before = release.snapshot()

    passed, output = release.resign(new_key(tmp_path / "other-key"))

    assert not passed, output
    assert release.snapshot() == before


@pytest.mark.parametrize("tampered", ["signature", "asset"])
def test_a_release_that_does_not_verify_as_published_is_left_alone(tmp_path, tampered):
    release = Release(tmp_path)
    if tampered == "signature":
        release.sign(new_key(tmp_path / "other-key"))
    else:
        (release.published / BINARY).write_text("not what was signed\n")
    before = release.snapshot()

    passed, output = release.resign(release.key)

    assert not passed, output
    assert release.snapshot() == before


def test_resign_uses_tools_from_caller_path_while_keeping_fake_gh_first(tmp_path, monkeypatch):
    real_sha256sum = shutil.which("sha256sum")
    assert real_sha256sum is not None
    extra_bin = tmp_path / "extra-bin"
    extra_bin.mkdir()
    marker = tmp_path / "sha256sum-called"
    wrapper = extra_bin / "sha256sum"
    wrapper.write_text(
        f'#!/bin/sh\n: > "{marker}"\nexec "{real_sha256sum}" "$@"\n',
        encoding="utf-8",
        newline="\n",
    )
    wrapper.chmod(0o755)
    decoy_gh = extra_bin / "gh"
    decoy_gh.write_text("#!/bin/sh\nexit 97\n", encoding="utf-8")
    decoy_gh.chmod(0o755)

    root = tmp_path / "rel"
    root.mkdir()
    release = Release(root)
    monkeypatch.setenv("PATH", f"{extra_bin}{os.pathsep}{os.environ.get('PATH', '')}")
    passed, output = release.resign(release.key)

    assert passed, output
    assert marker.is_file()
