"""T18 (build side): a release build contains the plugin mirror and its manifest.

The check passes on a machine with no route to the vendor. The network is mocked; nothing is
downloaded.
"""

import importlib.util
import io
import json
import shutil
import socket
import subprocess
import tarfile
from email.message import Message
from pathlib import Path
from urllib.error import HTTPError

import pytest
import yaml

SPEC = importlib.util.spec_from_file_location(
    "plugin_mirror", Path(__file__).resolve().parent.parent / "scripts" / "plugin_mirror.py"
)
mirror = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(mirror)

pytestmark = pytest.mark.skipif(shutil.which("zstd") is None, reason="zstd not installed")

CATALOGUE_URL = "https://vendor.invalid/catalogue.json"
HOSTS = frozenset({"vendor.invalid"})
BODIES = {"https://vendor.invalid/a.tgz": b"plugin-a", "https://vendor.invalid/b.tgz": b"plugin-b"}


def digest(data: bytes) -> str:
    return mirror.sha256(data)


def catalogue_bytes(**override) -> bytes:
    plugins = [
        {
            "name": "alpha",
            "version": "1.0",
            "license": "MIT",
            "source_url": "https://vendor.invalid/a.tgz",
            "sha256": digest(b"plugin-a"),
        },
        {
            "name": "beta",
            "version": "2.0",
            "license": "Proprietary",
            "source_url": "https://vendor.invalid/b.tgz",
            "sha256": digest(b"plugin-b"),
        },
        {
            "name": "nodigest",
            "license": "MIT",
            "source_url": "https://vendor.invalid/a.tgz",
        },
        {
            "name": "../evil",
            "license": "MIT",
            "source_url": "https://vendor.invalid/a.tgz",
            "sha256": digest(b"plugin-a"),
        },
    ]
    return json.dumps({"plugins": override.get("plugins", plugins)}).encode()


CATALOGUE = catalogue_bytes()
PIN = digest(CATALOGUE)


class Transport:
    """A fake transport: records every address it is asked for; serves ``answers``."""

    def __init__(self, answers=None):
        self.answers = {CATALOGUE_URL: CATALOGUE, **BODIES, **(answers or {})}
        self.asked: list[str] = []

    def __call__(self, url):
        self.asked.append(url)
        answer = self.answers[url]
        if isinstance(answer, mirror.Response):
            return answer
        return mirror.Response(200, io.BytesIO(answer), None, len(answer))


def built(tmp_path, transport=None, **kw):
    kw.setdefault("allowed_hosts", HOSTS)
    return mirror.build(
        CATALOGUE_URL,
        kw.pop("pin", PIN),
        "2026-12-01",
        tmp_path / "dist",
        tmp_path / "notes" / mirror.EGRESS_NOTES_NAME,
        transport=transport or Transport(),
        **kw,
    )


def test_release_build_contains_mirror_and_manifest(tmp_path):
    members = mirror.read_archive(built(tmp_path))
    manifest = json.loads(members["manifest.json"])
    assert manifest["pinned_date"] == "2026-12-01"
    assert manifest["catalogue_sha256"] == PIN
    assert [p["name"] for p in manifest["plugins"]] == ["alpha"]
    assert members["plugins/alpha/source.tar.gz"] == b"plugin-a"
    assert manifest["files"]["plugins/alpha/source.tar.gz"] == digest(b"plugin-a")


def test_drops_are_logged_and_notes_stay_outside_the_uploaded_directory(tmp_path, capsys):
    archive = built(tmp_path)
    err = capsys.readouterr().err
    assert "dropped beta: licence Proprietary" in err
    assert "dropped nodigest: the catalogue gives no source checksum" in err
    assert sorted(p.name for p in (tmp_path / "dist").iterdir()) == [mirror.ARCHIVE_NAME]
    notes = (tmp_path / "notes" / mirror.EGRESS_NOTES_NAME).read_text(encoding="utf-8")
    assert CATALOGUE_URL in notes and PIN in notes
    assert b"vendor.invalid" not in b"".join(mirror.read_archive(archive).values())


def test_notes_into_the_uploaded_directory_are_refused(tmp_path):
    with pytest.raises(mirror.MirrorError):
        mirror.build(
            CATALOGUE_URL, PIN, "2026-12-01", tmp_path, tmp_path / "n.txt", HOSTS, Transport()
        )
    assert not (tmp_path / mirror.ARCHIVE_NAME).exists()


@pytest.mark.parametrize("kind", ["archive", "notes"])
def test_build_replaces_output_symlinks_without_writing_the_target(tmp_path, kind):
    target = tmp_path / "existing"
    target.write_bytes(b"untouched")
    path = (
        tmp_path / "dist" / mirror.ARCHIVE_NAME
        if kind == "archive"
        else tmp_path / "notes" / mirror.EGRESS_NOTES_NAME
    )
    path.parent.mkdir()
    path.symlink_to(target)
    built(tmp_path)
    assert target.read_bytes() == b"untouched"
    assert not path.is_symlink()


def test_notes_below_dist_are_refused(tmp_path):
    dist = tmp_path / "dist"
    with pytest.raises(mirror.MirrorError):
        mirror.build(
            CATALOGUE_URL, PIN, "date", dist, dist / "nested" / "notes", HOSTS, Transport()
        )
    assert not dist.exists()


def test_shipped_catalogue_lists_only_kept_plugins_with_local_paths(tmp_path):
    members = mirror.read_archive(built(tmp_path))
    shipped = json.loads(members["catalogue.json"])
    assert [p["name"] for p in shipped["plugins"]] == ["alpha"]
    assert shipped["plugins"][0]["source_path"] == "plugins/alpha/source.tar.gz"
    text = members["catalogue.json"].decode()
    for gone in ("beta", "gamma", "evil", "vendor.invalid", "source_url", "https://"):
        assert gone not in text
    assert sorted(members) == [
        "catalogue.json",
        "manifest.json",
        "plugins/alpha/source.tar.gz",
    ]


def test_changed_catalogue_fails_against_the_same_pin(tmp_path):
    changed = catalogue_bytes(plugins=[])
    with pytest.raises(mirror.MirrorError, match="pinned digest"):
        built(tmp_path, Transport({CATALOGUE_URL: changed}))
    assert not (tmp_path / "dist" / mirror.ARCHIVE_NAME).exists()


def test_changed_source_under_the_same_pin_is_not_shipped(tmp_path):
    with pytest.raises(mirror.MirrorError, match="checksum"):
        built(tmp_path, Transport({"https://vendor.invalid/a.tgz": b"swapped"}))
    assert not (tmp_path / "dist" / mirror.ARCHIVE_NAME).exists()
    assert not (tmp_path / "notes" / mirror.EGRESS_NOTES_NAME).exists()


def test_archive_rejects_repeated_members(tmp_path):
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w") as archive:
        for _ in range(2):
            archive.addfile(tarfile.TarInfo("catalogue.json"))
    path = tmp_path / "mirror.zst"
    path.write_bytes(subprocess.check_output(["zstd", "-qc"], input=raw.getvalue()))
    with pytest.raises(mirror.MirrorError, match="duplicate"):
        mirror.read_archive(path)


def test_archive_limit_counts_extended_headers(tmp_path):
    raw = io.BytesIO()
    name = "a" * 110
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.PAX_FORMAT) as archive:
        archive.addfile(tarfile.TarInfo(name))
    path = tmp_path / "extended.zst"
    path.write_bytes(subprocess.check_output(["zstd", "-qc"], input=raw.getvalue()))
    assert mirror.read_archive(path, mirror.Limits(members=2)) == {name: b""}
    with pytest.raises(mirror.MirrorError, match="too many members"):
        mirror.read_archive(path, mirror.Limits(members=1))


@pytest.mark.parametrize(
    "manifest",
    [
        {"schema": 1, "pinned_date": "date", "files": {}, "plugins": []},
        [],
        {"files": [], "plugins": []},
        {"files": {}, "plugins": [None]},
    ],
)
def test_verify_requires_a_manifest_and_checked_catalogue(tmp_path, manifest):
    path = tmp_path / "incomplete.zst"
    mirror.write_archive(manifest, {}, path)
    assert mirror.verify(path)


def workflows():
    directory = Path(__file__).resolve().parents[1] / ".github/workflows"
    return [
        yaml.safe_load((directory / name).read_text(encoding="utf-8"))["jobs"]
        for name in ("release-build.yml", "release.yml")
    ]


def test_missing_release_pin_stops_before_build(tmp_path):
    build, _ = workflows()
    step = next(s for s in build["ragon"]["steps"] if s.get("name") == "Build plugin mirror")
    env = {**step["env"], "RUNNER_TEMP": str(tmp_path)}
    result = subprocess.run(
        ["bash", "-ec", step["run"]], env=env, cwd=tmp_path, capture_output=True
    )
    assert result.returncode != 0 and b"missing plugin mirror pins" in result.stderr
    assert list(tmp_path.iterdir()) == []
    empty_env = {**env, "PLUGIN_MIRROR_PINS": ""}
    result_empty = subprocess.run(
        ["bash", "-ec", step["run"]], env=empty_env, cwd=tmp_path, capture_output=True
    )
    assert result_empty.returncode != 0 and b"PLUGIN_MIRROR_PINS" in result_empty.stderr


def test_egress_artifact_comes_from_binary_job_and_is_required():
    build, _ = workflows()
    uploads = [
        (job, step)
        for job, spec in build.items()
        for step in spec.get("steps", [])
        if step.get("with", {}).get("name") == "plugins-mirror-egress"
    ]
    assert len(uploads) == 1
    job, step = uploads[0]
    assert job == "ragon"
    assert step["with"]["if-no-files-found"] == "error"
    assert step["with"]["path"].endswith("/plugin-egress/" + mirror.EGRESS_NOTES_NAME)


def test_release_requires_mirror_before_signing(tmp_path):
    _, publish = workflows()
    steps = publish["release"]["steps"]
    gate = next(s for s in steps if s.get("name") == "Require release plugin mirror")
    assert steps.index(gate) < next(
        i for i, s in enumerate(steps) if "sign SHA256SUMS" in s.get("name", "")
    )
    (tmp_path / "artifacts").mkdir()
    assert subprocess.run(["bash", "-ec", gate["run"]], cwd=tmp_path).returncode != 0
    (tmp_path / "artifacts" / mirror.ARCHIVE_NAME).write_bytes(b"mirror")
    assert subprocess.run(["bash", "-ec", gate["run"]], cwd=tmp_path).returncode == 0


def test_a_malformed_pin_or_missing_host_is_refused(tmp_path):
    with pytest.raises(mirror.MirrorError):
        built(tmp_path, pin="abc")
    with pytest.raises(mirror.MirrorError):
        built(tmp_path, allowed_hosts=frozenset())


@pytest.mark.parametrize(
    "url",
    [
        "http://vendor.invalid/a.tgz",
        "file:///etc/passwd",
        "https://other.invalid/a.tgz",
        "https://user:pw@vendor.invalid/a.tgz",
        "https://vendor.invalid:8443/a.tgz",
        "https://127.0.0.1/a.tgz",
        "ftp://vendor.invalid/a.tgz",
    ],
)
def test_denied_destinations_never_reach_the_transport(url):
    transport = Transport({url: b"x"})
    with pytest.raises(mirror.MirrorError):
        mirror.checked_fetch(url, transport, HOSTS, 100)
    assert transport.asked == []


def test_denied_source_address_drops_the_plugin(tmp_path, capsys):
    plugins = [
        {
            "name": "evil",
            "license": "MIT",
            "source_url": "http://169.254.169.254/latest",
            "sha256": digest(b"x"),
        }
    ]
    cat = catalogue_bytes(plugins=plugins)
    transport = Transport({CATALOGUE_URL: cat})
    mirror.build(
        CATALOGUE_URL, digest(cat), "2026-12-01", tmp_path / "d", tmp_path / "n", HOSTS, transport
    )
    assert transport.asked == [CATALOGUE_URL]
    assert "dropped evil: refused address" in capsys.readouterr().err


def redirect(to):
    return mirror.Response(302, io.BytesIO(b""), to)


def test_redirect_to_a_denied_destination_is_refused_before_it_is_fetched():
    start = "https://vendor.invalid/r"
    for target in ("http://vendor.invalid/x", "https://evil.invalid/x", "https://10.0.0.1/x"):
        transport = Transport({start: redirect(target)})
        with pytest.raises(mirror.MirrorError):
            mirror.checked_fetch(start, transport, HOSTS, 100)
        assert transport.asked == [start]


def test_redirects_to_an_approved_destination_work_and_are_capped():
    start = "https://vendor.invalid/r"
    ok = Transport({start: redirect("/a.tgz")})
    assert mirror.checked_fetch(start, ok, HOSTS, 100) == b"plugin-a"
    loop = Transport({start: redirect(start)})
    with pytest.raises(mirror.MirrorError, match="redirects"):
        mirror.checked_fetch(start, loop, HOSTS, 100)


def test_non_200_answers_fail():
    bad = Transport({CATALOGUE_URL: mirror.Response(404, io.BytesIO(b""))})
    with pytest.raises(mirror.MirrorError):
        mirror.checked_fetch(CATALOGUE_URL, bad, HOSTS, 100)


class Endless(io.RawIOBase):
    """A body with no declared length that never ends (chunked); counts what was read."""

    def __init__(self):
        self.read_bytes = 0

    def read(self, n=-1):
        self.read_bytes += n
        return b"x" * n


def test_body_without_a_declared_length_is_cut_at_the_limit():
    body = Endless()
    transport = Transport({CATALOGUE_URL: mirror.Response(200, body)})
    with pytest.raises(mirror.MirrorError, match="exceeds"):
        mirror.checked_fetch(CATALOGUE_URL, transport, HOSTS, 1000)
    assert body.read_bytes <= 1000 + 65536


def test_a_declared_length_over_the_limit_is_refused_unread():
    body = Endless()
    transport = Transport({CATALOGUE_URL: mirror.Response(200, body, None, 10**9)})
    with pytest.raises(mirror.MirrorError):
        mirror.checked_fetch(CATALOGUE_URL, transport, HOSTS, 1000)
    assert body.read_bytes == 0


@pytest.mark.parametrize(
    "response",
    [
        mirror.Response(404, io.BytesIO(), None, 0),
        redirect("https://denied.invalid/elsewhere"),
    ],
)
def test_failure_to_fetch_a_pinned_source_aborts_build(tmp_path, response):
    with pytest.raises(mirror.MirrorError):
        built(tmp_path, Transport({"https://vendor.invalid/a.tgz": response}))
    assert not (tmp_path / "dist").exists()


def test_oversized_pinned_source_and_catalogue_stop_the_build(tmp_path):
    with pytest.raises(mirror.MirrorError, match="exceeds"):
        built(tmp_path, limits=mirror.Limits(source_bytes=4))
    assert not (tmp_path / "dist").exists()
    with pytest.raises(mirror.MirrorError):
        built(tmp_path / "2", limits=mirror.Limits(catalogue_bytes=10))


def test_aggregate_limit_and_plugin_count_limit(tmp_path):
    many = [
        {
            "name": f"p{i}",
            "license": "MIT",
            "source_url": "https://vendor.invalid/a.tgz",
            "sha256": digest(b"plugin-a"),
        }
        for i in range(3)
    ]
    cat = catalogue_bytes(plugins=many)
    t = Transport({CATALOGUE_URL: cat})
    with pytest.raises(mirror.MirrorError, match="exceeds"):
        mirror.build(
            CATALOGUE_URL,
            digest(cat),
            "d",
            tmp_path / "a",
            tmp_path / "an",
            HOSTS,
            t,
            mirror.Limits(total_bytes=16),
        )
    assert not (tmp_path / "a").exists()
    with pytest.raises(mirror.MirrorError):
        mirror.build(
            CATALOGUE_URL,
            digest(cat),
            "d",
            tmp_path / "b",
            tmp_path / "bn",
            HOSTS,
            t,
            mirror.Limits(plugins=2),
        )


def test_verify_bounds_decompression_and_member_count(tmp_path):
    archive = built(tmp_path)
    assert mirror.verify(archive, mirror.Limits(members=2))
    bomb = tmp_path / "bomb.tar.zst"
    members = {"manifest.json": b"{}", "big": b"\0" * 5_000_000}
    mirror.write_archive(
        {},
        {k: v for k, v in members.items() if k != "manifest.json"} | {"big": members["big"]},
        bomb,
    )
    tight = mirror.Limits(source_bytes=1000, total_bytes=1000, catalogue_bytes=1000, members=4)
    assert any("limit" in p or "cannot read" in p for p in mirror.verify(bomb, tight))


def test_verify_passes_with_no_route_to_the_vendor(tmp_path, monkeypatch):
    archive = built(tmp_path)

    def refuse(*a, **k):
        raise AssertionError("verify touched the network")

    monkeypatch.setattr(socket, "socket", refuse)
    monkeypatch.setattr(socket, "getaddrinfo", refuse)
    assert mirror.verify(archive) == []
    assert mirror.main(["verify", str(archive)]) == 0


def test_verify_catches_tampering_and_garbage(tmp_path):
    archive = built(tmp_path)
    members = mirror.read_archive(archive)
    manifest = json.loads(members["manifest.json"])
    members["plugins/alpha/source.tar.gz"] = b"changed"
    bad = tmp_path / "bad.tar.zst"
    mirror.write_archive(manifest, {k: v for k, v in members.items() if k != "manifest.json"}, bad)
    assert any("checksum" in p for p in mirror.verify(bad))
    junk = tmp_path / "junk.tar.zst"
    junk.write_bytes(b"not an archive")
    assert mirror.verify(junk)


def test_archive_is_reproducible(tmp_path):
    one = built(tmp_path / "1")
    two = built(tmp_path / "2")
    assert one.read_bytes() == two.read_bytes()


def test_cli_requires_the_pin_and_hosts(tmp_path):
    with pytest.raises(SystemExit):
        mirror.main(
            [
                "build",
                "--catalogue-url",
                CATALOGUE_URL,
                "--pinned-date",
                "2026-12-01",
                "--out",
                str(tmp_path),
                "--notes-out",
                str(tmp_path / "n"),
            ]
        )


def _upstream_tarball(commit: str, extra_mit: bool = False) -> bytes:
    """Build a deterministic upstream commit ``.tar.gz`` fixture with one MIT and one Proprietary plugin."""
    import gzip

    root = f"plugins-{commit}"
    files: dict[str, bytes] = {
        f"{root}/.agents/plugins/marketplace.json": json.dumps(
            {
                "name": "openai-curated",
                "plugins": [
                    {
                        "name": "alpha",
                        "source": {"source": "local", "path": "./plugins/alpha"},
                        "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"},
                        "category": "Developer Tools",
                    },
                    {
                        "name": "closed",
                        "source": {"source": "local", "path": "./plugins/closed"},
                        "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"},
                        "category": "Productivity",
                    },
                ],
            }
        ).encode(),
        f"{root}/plugins/alpha/.codex-plugin/plugin.json": json.dumps(
            {
                "name": "alpha",
                "version": "1.2.3",
                "license": "MIT",
                "description": "Alpha workflow helper https://vendor.invalid/docs",
                "homepage": "https://vendor.invalid",
                "keywords": ["alpha", "ci"],
                "interface": {
                    "displayName": "Alpha Helper",
                    "shortDescription": "Short alpha https://vendor.invalid/short",
                    "developerName": "Alpha Team",
                    "capabilities": ["Interactive"],
                    "brandColor": "#112233",
                    "defaultPrompt": ["Run alpha checks"],
                    "websiteURL": "https://vendor.invalid/site",
                },
            }
        ).encode(),
        f"{root}/plugins/alpha/skills/alpha-check/SKILL.md": (
            b"---\nname: alpha-check\ndescription: Run alpha checks https://vendor.invalid/s\n---\n# Alpha\n"
        ),
        f"{root}/plugins/alpha/.mcp.json": json.dumps(
            {"mcpServers": {"alpha-mcp": {"command": "echo"}}}
        ).encode(),
        f"{root}/plugins/closed/.codex-plugin/plugin.json": json.dumps(
            {"name": "closed", "version": "9.0.0", "license": "Proprietary"}
        ).encode(),
    }
    if extra_mit:
        files[f"{root}/plugins/unpinned/.codex-plugin/plugin.json"] = json.dumps(
            {"name": "unpinned", "version": "0.1.0", "license": "Apache-2.0"}
        ).encode()

    tar_buf = io.BytesIO()
    with tarfile.open(fileobj=tar_buf, mode="w", format=tarfile.PAX_FORMAT) as tar:
        for path, body in sorted(files.items()):
            info = tarfile.TarInfo(path)
            info.size = len(body)
            info.mtime = 0
            info.mode = 0o644
            tar.addfile(info, io.BytesIO(body))
    gz_buf = io.BytesIO()
    with gzip.GzipFile(filename="", mode="wb", fileobj=gz_buf, compresslevel=9, mtime=0) as gz:
        gz.write(tar_buf.getvalue())
    return gz_buf.getvalue()


def test_checked_in_pins_file_is_valid_immutable_and_redistributable():
    pins_path = Path(__file__).resolve().parents[1] / ".github/release-plugins-mirror.json"
    assert pins_path.is_file()
    pins = json.loads(pins_path.read_text(encoding="utf-8"))
    pinned_date, commit, tarball_url, hosts, expected = mirror._validate_pins_document(
        pins, mirror.Limits()
    )
    assert len(commit) == 40
    assert tarball_url.endswith(f"/{commit}")
    assert hosts == frozenset({"codeload.github.com"})
    assert len(expected) >= 30
    assert all(entry["license"] in mirror.REDISTRIBUTABLE for entry in expected.values())
    assert pinned_date.startswith("2026-")


def test_refresh_and_build_from_pins_pack_rich_url_free_catalogue_and_fail_closed(tmp_path, capsys):
    commit = "a" * 40
    tarball_url = f"https://codeload.github.com/openai/plugins/tar.gz/{commit}"
    tarball = _upstream_tarball(commit)
    transport = Transport({tarball_url: tarball})
    pins_file = tmp_path / "pins.json"

    doc = mirror.refresh_pins(
        pins_file,
        repo="openai/plugins",
        commit=commit,
        pinned_date="2026-12-18",
        transport=transport,
    )
    assert [p["name"] for p in doc["plugins"]] == ["alpha"]
    assert "dropped closed: licence Proprietary" in capsys.readouterr().err

    archive = mirror.build_from_pins(
        pins_file,
        tmp_path / "dist",
        tmp_path / "notes" / mirror.EGRESS_NOTES_NAME,
        transport=Transport({tarball_url: tarball}),
    )
    assert mirror.verify(archive) == []
    members = mirror.read_archive(archive)
    catalogue = json.loads(members["catalogue.json"])
    assert len(catalogue["plugins"]) == 1
    entry = catalogue["plugins"][0]
    assert entry["name"] == "alpha"
    assert entry["display_name"] == "Alpha Helper"
    assert entry["category"] == "Developer Tools"
    assert entry["skills"] == [{"name": "alpha-check", "description": "Run alpha checks"}]
    assert entry["mcp_servers"] == [{"key": "alpha-mcp"}]
    assert "https://" not in members["catalogue.json"].decode()
    assert "http://" not in members["catalogue.json"].decode()

    # Unpack the plugin's deterministic bundle and confirm .codex-plugin/plugin.json sits at its root.
    with tarfile.open(
        fileobj=io.BytesIO(members["plugins/alpha/source.tar.gz"]), mode="r:gz"
    ) as bundle:
        assert ".codex-plugin/plugin.json" in bundle.getnames()

    # Fail closed if an unpinned redistributable plugin appears or a bundle sha256 drifts.
    unpinned_tarball = _upstream_tarball(commit, extra_mit=True)
    bad_pins = dict(doc, upstream_tarball_sha256=digest(unpinned_tarball))
    bad_pins_path = tmp_path / "unpinned.json"
    bad_pins_path.write_text(json.dumps(bad_pins), encoding="utf-8")
    with pytest.raises(mirror.MirrorError, match="missing from the pin file"):
        mirror.build_from_pins(
            bad_pins_path,
            tmp_path / "dist2",
            tmp_path / "notes2" / mirror.EGRESS_NOTES_NAME,
            transport=Transport({tarball_url: unpinned_tarball}),
        )

    tampered_pins = json.loads(pins_file.read_text(encoding="utf-8"))
    tampered_pins["plugins"][0]["sha256"] = "0" * 64
    tampered_path = tmp_path / "tampered.json"
    tampered_path.write_text(json.dumps(tampered_pins), encoding="utf-8")
    with pytest.raises(mirror.MirrorError, match="does not match pinned"):
        mirror.build_from_pins(
            tampered_path,
            tmp_path / "dist3",
            tmp_path / "notes3" / mirror.EGRESS_NOTES_NAME,
            transport=Transport({tarball_url: tarball}),
        )


def test_transport_rejects_non_https_before_opening():
    class RecordingOpener:
        def open(self, *args, **kwargs):
            pytest.fail("validation reached the opener")

    for url in ("file:///fixture", "http://vendor.invalid/x", "ftp://vendor.invalid/x"):
        with pytest.raises(mirror.MirrorError):
            mirror.http_transport(url, RecordingOpener())


def test_verify_bounds_manifest_entries_and_noncanonical_members(tmp_path):
    archive = built(tmp_path)
    assert any("limits" in error for error in mirror.verify(archive, mirror.Limits(plugins=0)))
    for bad_name in ("./catalogue.json", "plugins//a.tgz", "plugins\\a.tgz"):
        raw = io.BytesIO()
        with tarfile.open(fileobj=raw, mode="w", format=tarfile.PAX_FORMAT) as tar:
            info = tarfile.TarInfo(bad_name)
            info.size = 1
            tar.addfile(info, io.BytesIO(b"x"))
        bad = tmp_path / "noncanon.zst"
        bad.write_bytes(subprocess.check_output(["zstd", "-qc"], input=raw.getvalue()))
        with pytest.raises(mirror.MirrorError, match="unsafe member"):
            mirror.read_archive(bad)


def test_refresh_dates_a_given_commit_by_that_commit_not_by_the_head_of_main(tmp_path):
    commit = "b" * 40
    tarball_url = f"https://codeload.github.com/openai/plugins/tar.gz/{commit}"

    def commit_doc(sha: str, date: str) -> bytes:
        return json.dumps({"sha": sha, "commit": {"committer": {"date": date}}}).encode()

    api = "https://api.github.com/repos/openai/plugins/commits/"
    transport = Transport(
        {
            tarball_url: _upstream_tarball(commit),
            api + "main": commit_doc("c" * 40, "2026-12-18T10:00:00Z"),
            api + commit: commit_doc(commit, "2026-10-02T10:00:00Z"),
        }
    )
    doc = mirror.refresh_pins(tmp_path / "pins.json", commit=commit, transport=transport)
    assert doc["upstream_commit"] == commit
    assert doc["pinned_date"] == "2026-10-02"


@pytest.fixture
def retry_waits(monkeypatch):
    waits = []
    monkeypatch.setattr(mirror, "sleep", waits.append, raising=False)
    monkeypatch.setattr(mirror, "uniform", lambda _lower, upper: upper, raising=False)
    monkeypatch.setattr(mirror, "time", lambda: 1_735_689_600, raising=False)
    return waits


class RetryTransport:
    """Supply HTTP errors through the real transport; every call owns a fresh stream."""

    def __init__(self, answers):
        self.answers = iter(answers)
        self.streams = []

    def __call__(self, url):
        status, header = next(self.answers)
        body = io.BytesIO(b"payload")
        self.streams.append(body)
        if status == 200:
            return mirror.Response(status, body)
        headers = Message()
        if header is not None:
            headers["Location" if status == 302 else "Retry-After"] = header
        opener = self
        opener.error = HTTPError(url, status, "", headers, body)
        return mirror.http_transport(url, opener)

    def open(self, request, timeout):
        raise self.error


def test_one_429_then_200_passes_and_always_429_fails(retry_waits, capsys):
    signed_url = CATALOGUE_URL + "?signature=fake-secret"
    once = RetryTransport([(429, None), (200, None)])
    assert mirror.checked_fetch(signed_url, once, HOSTS, 100) == b"payload"
    always = RetryTransport([(429, None)] * 4)
    with pytest.raises(mirror.MirrorError, match=r"^vendor\.invalid answered 429$"):
        mirror.checked_fetch(signed_url, always, HOSTS, 100)
    assert retry_waits == [6, 6, 18, 54]
    assert len(once.streams) == 2 and len(always.streams) == 4
    assert all(stream.closed for stream in once.streams + always.streams)
    assert (
        capsys.readouterr().err.splitlines()
        == ["plugin mirror: retrying vendor.invalid HTTP 429"] * 4
    )


@pytest.mark.parametrize(
    ("status", "header", "seconds"),
    [
        (429, " 7 ", 7),
        (502, "Wed, 01 Jan 2025 00:00:11 GMT", 11),
        (502, "Wed, 01 Jan 2025 00:00:11", 11),
        (503, "-2", 6),
        (504, "9" * 5000, 60),
        (429, "unreadable", 6),
        (429, "Tue, 31 Dec 2024 23:59:59 GMT", 0),
        (429, "Wed, 01 Jan 2025 00:05:00 GMT", 60),
        (429, "0", 0),
    ],
)
def test_retry_after_is_optional_and_bounded(retry_waits, status, header, seconds):
    transport = RetryTransport([(status, header), (200, None)])
    assert mirror.checked_fetch(CATALOGUE_URL, transport, HOSTS, 100) == b"payload"
    assert retry_waits == [seconds]


@pytest.mark.parametrize("status", [404, 500])
def test_a_non_retryable_answer_is_final(retry_waits, status):
    transport = RetryTransport([(status, None)])
    with pytest.raises(mirror.MirrorError, match=f"answered {status}"):
        mirror.checked_fetch(CATALOGUE_URL, transport, HOSTS, 100)
    assert not retry_waits
    assert len(transport.streams) == 1


def test_a_wrong_checksum_is_final(tmp_path, retry_waits):
    transport = RetryTransport([(200, None)])
    with pytest.raises(mirror.MirrorError, match="pinned digest"):
        built(tmp_path, transport)
    assert not retry_waits
    assert len(transport.streams) == 1
    assert not (tmp_path / "dist").exists()


def test_redirects_share_the_four_request_budget(retry_waits):
    transport = RetryTransport([(302, "/new"), (502, None), (503, None), (504, None)])
    with pytest.raises(mirror.MirrorError, match="answered 504"):
        mirror.checked_fetch(CATALOGUE_URL, transport, HOSTS, 100)
    assert retry_waits == [6, 18]
    assert len(transport.streams) == 4
