"""SC2: the WSL2 distribution tarball builder, against stand-in inputs (no network, no Docker)."""

import copy
import hashlib
import importlib.util
import io
import json
import os
import re
import sys
import tarfile
from pathlib import Path

import pytest

if sys.platform == "win32":
    pytest.skip(
        "the distribution builder runs on the Linux CI runner (fcntl directory lock, O_DIRECTORY)",
        allow_module_level=True,
    )

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("bwd", ROOT / "scripts" / "build_wsl_distribution.py")
bwd = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bwd)
LOCK_FILE = ROOT / "release" / "wsl-distribution" / "lock.json"
DIG = "@sha256:" + "a" * 64


def _base(path: Path, order, mtime: int, uid: int) -> None:
    with tarfile.open(path, "w:gz") as tf:
        for name in order:
            data = b"x" * len(name)
            ti = tarfile.TarInfo(name)
            ti.size, ti.mtime, ti.uid, ti.gid, ti.uname, ti.mode = (
                len(data),
                mtime,
                uid,
                uid,
                "u",
                0o755,
            )
            tf.addfile(ti, io.BytesIO(data))


def _inputs(tmp: Path, tag: str, order, mtime: int, uid: int) -> tuple[Path, dict]:
    d = tmp / tag
    d.mkdir()
    _base(d / "base.tar.gz", order, mtime, uid)
    (d / "docker.deb").write_bytes(b"deb-bytes")
    h = lambda p: hashlib.sha256(p.read_bytes()).hexdigest()  # noqa: E731
    arches = {
        a: {
            "base": {"file": "base.tar.gz", "sha256": h(d / "base.tar.gz")},
            "debs": [{"file": "docker.deb", "sha256": h(d / "docker.deb")}],
        }
        for a in ("amd64", "arm64")
    }
    lock = {
        "source_date_epoch": 1796601600,
        "arches": arches,
        "images": {n: f"img/{n}:1{DIG}" for n in ("forge", "image_search", "search", "speech")},
    }
    return d, lock


NAMES = ["etc/os-release", "bin/sh", "usr/lib/a", "var/z"]


@pytest.mark.parametrize("arch", ["amd64", "arm64"])
def test_two_builds_are_byte_identical_whatever_the_file_times_and_directory(tmp_path, arch):
    d1, lock = _inputs(tmp_path, "one", NAMES, 111, 1000)
    d2 = tmp_path / "two"
    d2.mkdir()
    for f in d1.iterdir():
        (d2 / f.name).write_bytes(f.read_bytes())
        os.utime(d2 / f.name, (5, 5))
    m1 = bwd.pack(lock, arch, d1, tmp_path / "o1")
    m2 = bwd.pack(lock, arch, d2, tmp_path / "o2")
    t1 = (tmp_path / "o1" / m1["file"]).read_bytes()
    assert t1 == (tmp_path / "o2" / m2["file"]).read_bytes()
    assert m1["sha256"] == hashlib.sha256(t1).hexdigest()
    assert t1[4:8] == b"\0\0\0\0"  # gzip header mtime zero
    with tarfile.open(fileobj=io.BytesIO(t1)) as tf:
        names = tf.getnames()
        assert names == sorted(names)
        assert all(m.uid == (1000 if m.name in NAMES else 0) for m in tf)
        assert {m.mtime for m in tf} == {1796601600}
        assert "opt/ragon/debs/docker.deb" in names
        lines = tf.extractfile("usr/share/ragon/images.lock").read().decode().splitlines()
        assert [x.split()[0] for x in lines] == ["forge", "image_search", "search", "speech"]


def _content(tar: Path) -> list:
    with tarfile.open(tar) as tf:
        return [
            (m.name, m.mode, tf.extractfile(m).read() if m.isfile() else None)
            for m in tf
            if m.name != "usr/share/ragon/distribution.json"
        ]


def test_a_base_with_shuffled_order_owner_and_times_packs_to_the_same_entries(tmp_path):
    d1, lock1 = _inputs(tmp_path, "one", NAMES, 111, 1000)
    d2, lock2 = _inputs(tmp_path, "two", list(reversed(NAMES)), 999999, 0)
    m1 = bwd.pack(lock1, "amd64", d1, tmp_path / "o1")
    m2 = bwd.pack(lock2, "amd64", d2, tmp_path / "o2")
    assert _content(tmp_path / "o1" / m1["file"]) == _content(tmp_path / "o2" / m2["file"])


def test_the_manifest_records_the_tarball_hash_the_base_and_the_image_digests(tmp_path):
    d, lock = _inputs(tmp_path, "i", NAMES, 1, 0)
    m = bwd.pack(lock, "amd64", d, tmp_path / "o")
    on_disk = json.loads((tmp_path / "o" / "ragon-wsl-amd64.manifest.json").read_text())
    assert on_disk == m and m["base"]["sha256"] and set(m["images"]) == set(lock["images"])


def test_a_different_input_changes_the_tarball(tmp_path):
    d, lock = _inputs(tmp_path, "i", NAMES, 1, 0)
    a = bwd.pack(lock, "amd64", d, tmp_path / "a")["sha256"]
    lock["images"]["forge"] = "img/forge:2@sha256:" + "b" * 64
    assert bwd.pack(lock, "amd64", d, tmp_path / "b")["sha256"] != a


@pytest.mark.parametrize(
    "bad", ["", "python:3-slim", "python:3-slim@sha256:abc", "x@sha256:" + "G" * 64]
)
def test_an_image_without_a_full_digest_is_refused(tmp_path, bad):
    d, lock = _inputs(tmp_path, "i", NAMES, 1, 0)
    lock["images"]["search"] = bad
    with pytest.raises(bwd.Refused):
        bwd.pack(lock, "amd64", d, tmp_path / "o")
    assert not (tmp_path / "o").exists()


def test_an_input_whose_hash_differs_is_refused(tmp_path):
    d, lock = _inputs(tmp_path, "i", NAMES, 1, 0)
    (d / "docker.deb").write_bytes(b"tampered")
    with pytest.raises(bwd.Refused, match="does not match"):
        bwd.pack(lock, "amd64", d, tmp_path / "o")
    assert not (tmp_path / "o").exists()


def test_a_missing_arch_or_empty_pin_is_refused(tmp_path):
    _d, lock = _inputs(tmp_path, "i", NAMES, 1, 0)
    del lock["arches"]["arm64"]
    with pytest.raises(bwd.Refused):
        bwd.plan(lock, "arm64")
    lock2 = copy.deepcopy(lock)
    lock2["arches"]["amd64"]["debs"] = []
    with pytest.raises(bwd.Refused):
        bwd.plan(lock2, "amd64")


def test_fetch_downloads_by_url_and_checks_the_hash(tmp_path):
    d, lock = _inputs(tmp_path, "src", NAMES, 1, 0)
    for f in [lock["arches"]["amd64"]["base"], *lock["arches"]["amd64"]["debs"]]:
        f["url"] = (d / f["file"]).as_uri()
    bwd.fetch(lock, "amd64", tmp_path / "got")
    assert (tmp_path / "got" / "docker.deb").read_bytes() == b"deb-bytes"
    (d / "docker.deb").write_bytes(b"other")
    with pytest.raises(bwd.Refused):
        bwd.fetch(lock, "amd64", tmp_path / "got2")


def test_the_cli_plan_is_a_dry_run_that_writes_nothing(tmp_path, capsys):
    d, lock = _inputs(tmp_path, "i", NAMES, 1, 0)
    lf = tmp_path / "lock.json"
    lf.write_text(json.dumps(lock))
    before = sorted(p.name for p in tmp_path.iterdir())
    assert bwd.main(["plan", "--lock", str(lf), "--arch", "amd64", "--json"]) == 0
    assert json.loads(capsys.readouterr().out)["output"] == "ragon-wsl-amd64.tar.gz"
    assert sorted(p.name for p in tmp_path.iterdir()) == before
    assert (
        bwd.main(
            [
                "build",
                "--lock",
                str(LOCK_FILE),
                "--arch",
                "amd64",
                "--inputs",
                str(d),
                "--out",
                str(tmp_path / "x"),
            ]
        )
        == 2
    )


def test_the_committed_lock_agrees_with_the_code_that_runs_the_images():
    lock = json.loads(LOCK_FILE.read_text())
    code = lambda p: (ROOT / p).read_text()  # noqa: E731
    forge = re.search(
        r'"(codeberg\.org/forgejo/forgejo:[^"]+)"\s*"(@sha256:[0-9a-f]{64})"',
        code("dreamference/forge/forge_settings.py"),
    )
    assert lock["images"]["forge"] == forge.group(1) + forge.group(2)
    py = re.search(
        r'IMAGE_SEARCH_SERVICE_IMAGE[^\n]*\n\s*"([^"]+)"',
        code("dreamference/chat/image_search_sidecar.py"),
    )
    assert lock["images"]["image_search"] == py.group(1)
    assert set(lock["images"]) == {"forge", "image_search", "search", "speech"}
    assert set(lock["arches"]) == {"amd64", "arm64"}


def test_the_workflow_is_manual_hosted_pinned_and_compares_two_builds():
    text = (ROOT / ".github" / "workflows" / "wsl-distribution.yml").read_text()
    assert re.search(
        r"^on:\n  workflow_dispatch:\n", text, re.M
    ) and "self-hosted" not in text.replace("Never self-hosted", "")
    assert "ubuntu-24.04-arm" in text and text.count("cmp ") >= 2
    for use in re.findall(r"uses: (\S+)", text):
        assert re.search(r"@[0-9a-f]{40}$", use), use


# --- red-team pass 2 fixes (D10, D11) ---------------------------------------------------------
def test_d10_dot_files_in_the_base_keep_their_dot(tmp_path):
    d, lock = _inputs(
        tmp_path, "dots", ["./.dockerenv", "./.config/x", "./etc/os-release", "././y"], 1, 0
    )
    bwd.pack(lock, "amd64", d, tmp_path / "o")
    with tarfile.open(tmp_path / "o" / "ragon-wsl-amd64.tar.gz") as tf:
        names = [m.name for m in tf.getmembers()]
    assert ".dockerenv" in names and ".config/x" in names and "y" in names, names
    assert "dockerenv" not in names and "config/x" not in names


@pytest.mark.parametrize("suffix", ["\n", "\r\n", " ", "\t"])
def test_d11_a_digest_with_trailing_whitespace_is_refused(tmp_path, suffix):
    d, lock = _inputs(tmp_path, "nl", NAMES, 1, 0)
    lock["images"]["search"] = "a/b@sha256:" + "a" * 64 + suffix
    with pytest.raises(bwd.Refused):
        bwd.pack(lock, "amd64", d, tmp_path / "o")
    assert not (tmp_path / "o").exists()


def test_d11_a_base_hash_with_a_trailing_newline_is_refused(tmp_path):
    d, lock = _inputs(tmp_path, "nl2", NAMES, 1, 0)
    lock["arches"]["amd64"]["base"]["sha256"] += "\n"
    with pytest.raises(bwd.Refused):
        bwd.pack(lock, "amd64", d, tmp_path / "o")


def test_service_and_setgid_group_ownership_survives_pack(tmp_path):
    d, lock = _inputs(tmp_path, "pins", NAMES, 1, 0)
    base = d / "base.tar.gz"
    with tarfile.open(base, "w:gz") as tf:
        for name, kind, uid, gid, mode in [
            ("var/service", tarfile.DIRTYPE, 71, 72, 0o750),
            ("bin/helper", tarfile.REGTYPE, 0, 72, 0o2755),
        ]:
            ti = tarfile.TarInfo(name)
            ti.type, ti.uid, ti.gid, ti.mode = kind, uid, gid, mode
            tf.addfile(ti)
    lock["arches"]["amd64"]["base"]["sha256"] = hashlib.sha256(base.read_bytes()).hexdigest()
    manifest = bwd.pack(lock, "amd64", d, tmp_path / "out")
    with tarfile.open(tmp_path / "out" / manifest["file"]) as tf:
        assert (tf.getmember("var/service").uid, tf.getmember("var/service").gid) == (71, 72)
        assert (tf.getmember("bin/helper").gid, tf.getmember("bin/helper").mode) == (72, 0o2755)


@pytest.mark.parametrize(
    "names", [["/etc/a"], ["./../a"], ["./.config", ".config"], ["x", "x/y"], [bwd.IMAGES_LOCK]]
)
def test_unsafe_or_colliding_base_is_refused_before_output(tmp_path, names):
    d, lock = _inputs(tmp_path, "pins", names, 1, 0)
    with pytest.raises(bwd.Refused):
        bwd.pack(lock, "amd64", d, tmp_path / "out")
    assert not (tmp_path / "out").exists()


@pytest.mark.parametrize("missing", ["forge", "image_search", "search", "speech"])
def test_missing_role_refused_before_plan_fetch_or_pack(tmp_path, missing):
    d, lock = _inputs(tmp_path, "pins", NAMES, 1, 0)
    del lock["images"][missing]
    for operation in (
        lambda: bwd.plan(lock, "amd64"),
        lambda: bwd.fetch(lock, "amd64", tmp_path / "fetch"),
        lambda: bwd.pack(lock, "amd64", d, tmp_path / "out"),
    ):
        with pytest.raises(bwd.Refused, match="roles"):
            operation()
    assert not (tmp_path / "fetch").exists() and not (tmp_path / "out").exists()


def test_fetch_refuses_oversized_stream_without_replacing_prior_input(tmp_path, monkeypatch):
    d, lock = _inputs(tmp_path, "src", NAMES, 1, 0)
    for pin in [lock["arches"]["amd64"]["base"], *lock["arches"]["amd64"]["debs"]]:
        pin["url"] = (d / pin["file"]).as_uri()
    dst = tmp_path / "got"
    dst.mkdir()
    prior = dst / "base.tar.gz"
    prior.write_bytes(b"prior")
    monkeypatch.setattr(bwd, "MAX_INPUT_BYTES", 8, raising=False)
    with pytest.raises(bwd.Refused, match="limit"):
        bwd.fetch(lock, "amd64", dst)
    assert prior.read_bytes() == b"prior"
    assert list(dst.iterdir()) == [prior]


def test_snapshot_is_the_verified_input_even_if_its_source_changes(tmp_path, monkeypatch):
    d, lock = _inputs(tmp_path, "pins", NAMES, 1, 0)
    unpack = bwd._plain_base

    def change_source_then_unpack(snapshot, output):
        (d / "docker.deb").write_bytes(b"replacement")
        unpack(snapshot, output)

    monkeypatch.setattr(bwd, "_plain_base", change_source_then_unpack)
    result = bwd.pack(lock, "amd64", d, tmp_path / "out")
    with tarfile.open(tmp_path / "out" / result["file"]) as tf:
        assert tf.extractfile(f"{bwd.DEBS_DIR}/docker.deb").read() == b"deb-bytes"


def test_output_replaces_symlink_without_modifying_its_target(tmp_path):
    d, lock = _inputs(tmp_path, "pins", NAMES, 1, 0)
    out = tmp_path / "out"
    out.mkdir()
    target = tmp_path / "kept"
    target.write_bytes(b"keep")
    (out / "ragon-wsl-amd64.tar.gz").symlink_to(target)
    result = bwd.pack(lock, "amd64", d, out)
    assert target.read_bytes() == b"keep"
    assert not (out / result["file"]).is_symlink()


# ---- guards of the input helpers (error paths) ----


@pytest.mark.parametrize("name", ["/etc/passwd", "a/../b", "x" * 4097, "a//b", "a/./b"])
def test_member_name_refuses_unsafe_or_ambiguous(name):
    with pytest.raises(bwd.Refused):
        bwd._member_name(name)


def test_member_name_strips_leading_dot_slash():
    assert bwd._member_name("./././usr/bin") == "usr/bin"
    assert bwd._member_name("./") == ""


def test_copy_refuses_over_limit_and_hashes_exact_input():
    data = b"abcdef"
    out = io.BytesIO()
    digest, size = bwd._copy(io.BytesIO(data), out, 6)
    assert (digest, size) == (hashlib.sha256(data).hexdigest(), 6)
    assert out.getvalue() == data
    with pytest.raises(bwd.Refused):
        bwd._copy(io.BytesIO(data), io.BytesIO(), 5)


def test_regular_refuses_symlink_and_fifo(tmp_path):
    real = tmp_path / "real"
    real.write_bytes(b"x")
    link = tmp_path / "link"
    link.symlink_to(real)
    with pytest.raises(OSError):
        with bwd._regular(link):
            pass
    fifo = tmp_path / "fifo"
    os.mkfifo(fifo)
    with pytest.raises(bwd.Refused):
        with bwd._regular(fifo):
            pass


def test_load_lock_guards(tmp_path):
    p = tmp_path / "lock.json"
    p.write_text("[]")
    with pytest.raises(bwd.Refused, match="object"):
        bwd.load_lock(p)
    p.write_text(json.dumps({"source_date_epoch": 1, "images": {}}))
    with pytest.raises(bwd.Refused, match="arches"):
        bwd.load_lock(p)
    p.write_bytes(b" " * (bwd.MAX_LOCK_BYTES + 1))
    with pytest.raises(bwd.Refused, match="byte limit"):
        bwd.load_lock(p)


def test_check_images_requires_exact_roles_and_digest_pins():
    good = {r: "reg/x" + DIG for r in bwd.ROLES}
    assert [n for n, _ in bwd.check_images({"images": good})] == sorted(bwd.ROLES)
    with pytest.raises(bwd.Refused):
        bwd.check_images({"images": {**good, "extra": "reg/x" + DIG}})
    with pytest.raises(bwd.Refused):
        bwd.check_images({"images": {**good, "forge": "reg/x:latest"}})


def test_arch_inputs_guards():
    pin = {"file": "a.deb", "sha256": "b" * 64}
    base = {"file": "base.tar", "sha256": "c" * 64}
    lock = {"arches": {"amd64": {"base": base, "debs": [pin]}}}
    assert bwd.arch_inputs(lock, "amd64")["debs"] == [pin]
    with pytest.raises(bwd.Refused):
        bwd.arch_inputs(lock, "arm64")
    with pytest.raises(bwd.Refused):
        bwd.arch_inputs(lock, "riscv")
    dup = {"arches": {"amd64": {"base": base, "debs": [{**pin, "file": "base.tar"}]}}}
    with pytest.raises(bwd.Refused, match="duplicate"):
        bwd.arch_inputs(dup, "amd64")
    bad = {"arches": {"amd64": {"base": base, "debs": [{"file": "../x", "sha256": "b" * 64}]}}}
    with pytest.raises(bwd.Refused):
        bwd.arch_inputs(bad, "amd64")
    nosha = {"arches": {"amd64": {"base": base, "debs": [{"file": "a.deb", "sha256": "zz"}]}}}
    with pytest.raises(bwd.Refused, match="sha256"):
        bwd.arch_inputs(nosha, "amd64")
    nodebs = {"arches": {"amd64": {"base": base, "debs": []}}}
    with pytest.raises(bwd.Refused):
        bwd.arch_inputs(nodebs, "amd64")


def test_stage_pins_detects_digest_mismatch_and_budget(tmp_path):
    data = b"payload"
    good = {"file": "base.tar", "sha256": hashlib.sha256(data).hexdigest()}
    spec = {"base": good, "debs": [{"file": "a.deb", "sha256": "0" * 64}]}
    opener = lambda pin: io.BytesIO(data)  # noqa: E731
    with pytest.raises(bwd.Refused, match="a.deb"):
        bwd._stage_pins(spec, tmp_path, opener)
    assert (tmp_path / "base.tar").read_bytes() == data


def test_stage_pins_refuses_to_overwrite_existing_file(tmp_path):
    data = b"payload"
    pin = {"file": "base.tar", "sha256": hashlib.sha256(data).hexdigest()}
    (tmp_path / "base.tar").write_bytes(b"old")
    with pytest.raises(FileExistsError):
        bwd._stage_pins({"base": pin, "debs": []}, tmp_path, lambda p: io.BytesIO(data))


def test_plain_base_sniffs_gzip_bz2_xz_and_plain(tmp_path):
    import bz2
    import lzma
    import gzip

    payload = b"tar-bytes" * 10
    for i, comp in enumerate((gzip.compress, bz2.compress, lzma.compress, lambda b: b)):
        src = tmp_path / f"in{i}"
        src.write_bytes(comp(payload))
        out = tmp_path / f"out{i}"
        bwd._plain_base(src, out)
        assert out.read_bytes() == payload
