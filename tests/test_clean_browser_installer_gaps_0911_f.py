"""Gap tests for CleanBrowserInstaller archive confinement, AppArmor discovery and tree swap helpers."""

import json
import os
import stat
import zipfile
from pathlib import Path, PurePosixPath

import pytest

from dreamference.runner import clean_browser_installer as mod
from dreamference.runner.clean_browser_installer import CleanBrowserInstaller

Installer = CleanBrowserInstaller

PIN = {
    "top_dir": "top",
    "relative_executable": "top/chrome",
    "version": "1.2.3",
    "platform_key": "linux64",
    "sha256": "ab" * 32,
}


def _zip(path: Path, entries: list[tuple[str, bytes, int]]) -> Path:
    with zipfile.ZipFile(path, "w") as archive:
        for name, data, mode in entries:
            info = zipfile.ZipInfo(name)
            info.external_attr = mode << 16
            archive.writestr(info, data)
    return path


@pytest.mark.parametrize(
    "name",
    ["/top/a", "top\\a", "top/a\x00b", "top/../a", "other/a", "", "../top/a"],
)
def test_validated_member_path_refuses_unsafe_names(name):
    assert Installer._validated_member_path(name, "top") is None


def test_validated_member_path_accepts_member_under_top():
    assert Installer._validated_member_path("top/bin/x", "top") == PurePosixPath("top/bin/x")


@pytest.mark.parametrize(
    ("member", "target", "ok"),
    [
        ("top/bin/x", "y", True),
        ("top/bin/x", "../lib/y", True),
        ("top/bin/x", "../../y", False),  # lands on top itself, not below it
        ("top/bin/x", "../../../y", False),
        ("top/x", ".", False),  # resolves to the top dir itself
        ("top/x", "y", True),
        ("top/bin/x", "/etc/passwd", False),
        ("top/bin/x", "a\\b", False),
        ("top/bin/x", "", False),
        ("top/bin/x", "a\x00", False),
    ],
)
def test_safe_symlink_target(member, target, ok):
    assert Installer._safe_symlink_target(PurePosixPath(member), target, "top") is ok


def test_declared_size_refuses_total_over_limit(monkeypatch, capsys):
    monkeypatch.setattr(mod, "MAX_UNCOMPRESSED_BYTES", 10)
    big = zipfile.ZipInfo("top/a")
    big.file_size = 6
    other = zipfile.ZipInfo("top/b")
    other.file_size = 6
    assert Installer._declared_size_within_limit([big]) is True
    assert Installer._declared_size_within_limit([big, other]) is False
    assert "exceeds" in capsys.readouterr().err


def test_declared_size_refuses_negative_member(capsys):
    info = zipfile.ZipInfo("top/a")
    info.file_size = -1
    assert Installer._declared_size_within_limit([info]) is False
    assert "negative" in capsys.readouterr().err


def test_write_regular_member_enforces_shared_budget(tmp_path, capsys):
    archive_path = _zip(tmp_path / "a.zip", [("top/a", b"12345678", 0o100644)])
    with zipfile.ZipFile(archive_path) as archive:
        info = archive.infolist()[0]
        budget = [4]
        assert (
            Installer._write_regular_member(archive, info, tmp_path / "out", 0o644, budget) is False
        )
        assert "exceeds" in capsys.readouterr().err
        ok_budget = [8]
        assert (
            Installer._write_regular_member(archive, info, tmp_path / "out2", 0o755, ok_budget)
            is True
        )
        assert ok_budget[0] == 0
    assert (tmp_path / "out2").read_bytes() == b"12345678"
    if os.name != "nt":
        assert stat.S_IMODE((tmp_path / "out2").stat().st_mode) == 0o755


def test_write_regular_member_refuses_existing_destination(tmp_path):
    archive_path = _zip(tmp_path / "a.zip", [("top/a", b"x", 0o100644)])
    (tmp_path / "out").write_bytes(b"old")
    with zipfile.ZipFile(archive_path) as archive, pytest.raises(FileExistsError):
        Installer._write_regular_member(
            archive, archive.infolist()[0], tmp_path / "out", 0o644, [10]
        )
    assert (tmp_path / "out").read_bytes() == b"old"


def test_join_posix_rel_collapses_dots_and_clamps_at_root():
    assert Installer._join_posix_rel(PurePosixPath("top/bin"), "../lib/./x") == "top/lib/x"
    assert Installer._join_posix_rel(PurePosixPath("a"), "../../x") == "x"


def test_expand_one_archive_link_replaces_first_link_prefix():
    links = {"top/lib": "real"}
    assert Installer._expand_one_archive_link("top/lib/x/y", links) == "top/real/x/y"
    assert Installer._expand_one_archive_link("top/lib", links) == "top/real"
    assert Installer._expand_one_archive_link("top/other", links) is None


def test_symlink_targets_dir_in_archive_follows_link_chain(tmp_path):
    link = 0o120777
    path = _zip(
        tmp_path / "a.zip",
        [
            ("top/real/f", b"x", 0o100644),
            ("top/mid", b"real", link),
            ("top/bin/ln", b"../mid", link),
        ],
    )
    with zipfile.ZipFile(path) as archive:
        rel = PurePosixPath("top/bin/ln")
        assert Installer._symlink_targets_dir_in_archive(archive, rel, "../mid") is True
        assert Installer._symlink_targets_dir_in_archive(archive, rel, "../real/f") is False


def test_symlink_targets_dir_in_archive_stops_on_link_loop(tmp_path):
    link = 0o120777
    path = _zip(tmp_path / "a.zip", [("top/a", b"b", link), ("top/b", b"a", link)])
    with zipfile.ZipFile(path) as archive:
        assert (
            Installer._symlink_targets_dir_in_archive(archive, PurePosixPath("top/x"), "a") is False
        )


def test_has_safe_member_ancestry(tmp_path):
    staging = tmp_path / "stage"
    (staging / "top" / "d").mkdir(parents=True)
    (staging / "top" / "file").write_text("x")
    (staging / "top" / "ln").symlink_to("d")
    ok = Installer._has_safe_member_ancestry
    assert ok(staging, PurePosixPath("top/d/new"), is_dir=False) is True
    assert ok(staging, PurePosixPath("top/missing/new"), is_dir=False) is True
    assert ok(staging, PurePosixPath("top/ln/new"), is_dir=False) is False  # symlinked parent
    assert ok(staging, PurePosixPath("top/file/new"), is_dir=False) is False  # file as parent
    assert ok(staging, PurePosixPath("top/file"), is_dir=False) is False  # existing file: O_EXCL
    assert ok(staging, PurePosixPath("top/d"), is_dir=True) is True
    assert ok(staging, PurePosixPath("top/file"), is_dir=True) is False
    assert ok(tmp_path / "nope", PurePosixPath("top/x"), is_dir=False) is False


def test_confined_top_root_refuses_top_level_file_and_escaping_top(tmp_path):
    staging = tmp_path / "stage"
    staging.mkdir()
    assert Installer._confined_top_root(staging, "top", PurePosixPath("top"), is_dir=False) is None
    assert (
        Installer._confined_top_root(staging, "top", PurePosixPath("top"), is_dir=True)
        == (staging / "top").resolve()
    )
    outside = tmp_path / "outside"
    outside.mkdir()
    (staging / "top").symlink_to(outside)
    assert (
        Installer._confined_top_root(staging, "top", PurePosixPath("top/x"), is_dir=False) is None
    )


def test_extract_symlink_member_refuses_oversize_and_escape(tmp_path, capsys):
    link = 0o120777
    long_target = b"a" * (mod.MAX_SYMLINK_TARGET_BYTES + 1)
    path = _zip(
        tmp_path / "a.zip",
        [("top/long", long_target, link), ("top/esc", b"../../x", link), ("top/ok", b"f", link)],
    )
    top = tmp_path / "stage" / "top"
    top.mkdir(parents=True)
    with zipfile.ZipFile(path) as archive:
        infos = {i.filename: i for i in archive.infolist()}
        for name in ("long", "esc"):
            rel = PurePosixPath(f"top/{name}")
            assert (
                Installer._extract_symlink_member(
                    archive, infos[rel.as_posix()], rel, top / name, top.resolve()
                )
                is False
            )
        assert not (top / "long").is_symlink() and not (top / "esc").is_symlink()
        rel = PurePosixPath("top/ok")
        assert (
            Installer._extract_symlink_member(
                archive, infos["top/ok"], rel, top / "ok", top.resolve()
            )
            is True
        )
    assert (top / "ok").is_symlink()
    err = capsys.readouterr().err
    assert "symlink size" in err and "symlink target" in err


def test_verify_extracted_tree(tmp_path):
    staging = tmp_path / "s"
    (staging / "top" / "d").mkdir(parents=True)
    (staging / "top" / "d" / "f").write_text("x")
    assert Installer._verify_extracted_tree(staging, "top") is True
    (staging / "extra").mkdir()
    assert Installer._verify_extracted_tree(staging, "top") is False  # sibling of the top dir
    (staging / "extra").rmdir()
    (staging / "top" / "esc").symlink_to(tmp_path)
    assert Installer._verify_extracted_tree(staging, "top") is False  # link leaves the tree
    assert Installer._verify_extracted_tree(staging, "missing") is False


@pytest.mark.skipif(not hasattr(os, "mkfifo"), reason="no named pipes on this platform")
def test_verify_extracted_tree_refuses_special_file(tmp_path):
    import os

    staging = tmp_path / "s"
    (staging / "top").mkdir(parents=True)
    os.mkfifo(staging / "top" / "pipe")
    assert Installer._verify_extracted_tree(staging, "top") is False


def test_extract_verified_zip_rejects_bad_archives_and_cleans_staging(tmp_path, capsys):
    bad = tmp_path / "bad.zip"
    bad.write_bytes(b"not a zip")
    staging = tmp_path / "stage"
    staging.mkdir()
    assert Installer._extract_verified_zip(bad, staging, PIN) is False
    assert not staging.exists()
    assert "Could not unpack" in capsys.readouterr().err

    trav = _zip(
        tmp_path / "t.zip", [("top/chrome", b"x", 0o100755), ("top/../evil", b"x", 0o100644)]
    )
    staging.mkdir()
    assert Installer._extract_verified_zip(trav, staging, PIN) is False
    assert not staging.exists() and not (tmp_path / "evil").exists()


def test_extract_verified_zip_sets_modes_and_leaves_tree(tmp_path):
    arc = _zip(
        tmp_path / "a.zip",
        [
            ("top/chrome", b"bin", 0o100644),
            ("top/data.txt", b"d", 0o100666),
            ("top/tool", b"t", 0o100755),
        ],
    )
    staging = tmp_path / "stage"
    staging.mkdir()
    assert Installer._extract_verified_zip(arc, staging, PIN) is True
    mode = lambda n: stat.S_IMODE((staging / "top" / n).stat().st_mode)  # noqa: E731
    assert (staging / "top" / "chrome").read_bytes() == b"bin"
    if os.name != "nt":
        assert mode("chrome") == 0o755  # pinned executable forced executable
        assert mode("data.txt") == 0o644
        assert mode("tool") == 0o755


def test_swap_tree_replaces_and_restores_on_failure(tmp_path, monkeypatch):
    final = tmp_path / "top"
    final.mkdir()
    (final / "old").write_text("old")
    staged = tmp_path / "staged"
    staged.mkdir()
    (staged / "new").write_text("new")
    Installer._swap_tree(staged, final)
    assert (final / "new").exists() and not (final / "old").exists()
    assert not (tmp_path / ".top.old").exists()

    missing = tmp_path / "missing-staged"
    with pytest.raises(OSError):
        Installer._swap_tree(missing, final)
    assert (final / "new").read_text() == "new"  # backup restored
    assert not (tmp_path / ".top.old").exists()


def test_write_link_and_stamp_replaces_previous(tmp_path):
    Installer._write_link_and_stamp(tmp_path, PIN)
    link = tmp_path / mod.CHROMIUM_LINK_NAME
    assert link.is_symlink() and link.readlink() == Path(PIN["relative_executable"])
    stamp = json.loads((tmp_path / mod.STAMP_FILE_NAME).read_text())
    assert stamp == {
        k: PIN[k] for k in ("version", "platform_key", "sha256", "relative_executable")
    }
    if os.name != "nt":
        assert (
            stat.S_IMODE((tmp_path / mod.STAMP_FILE_NAME).stat().st_mode) == mod.PRIVATE_FILE_MODE
        )
    # a leftover temp from an interrupted earlier run does not block a rewrite
    (tmp_path / f"{mod.STAMP_FILE_NAME}.new").write_text("stale")
    Installer._write_link_and_stamp(tmp_path, {**PIN, "version": "9"})
    assert json.loads((tmp_path / mod.STAMP_FILE_NAME).read_text())["version"] == "9"
    assert not (tmp_path / f"{mod.STAMP_FILE_NAME}.new").exists()


BIN = "/opt/ragon/browser/bin/chrome"


@pytest.mark.parametrize(
    ("text", "attaches"),
    [
        (f'profile ragon-browser "{BIN}" flags=(unconfined) {{\n userns,\n}}\n', True),
        (f"profile {BIN} {{\n}}\n", True),
        (f'"{BIN}" {{\n}}\n', True),
        (f'# profile x "{BIN}" {{\n', False),
        (f'profile other "{BIN}-2" {{\n}}\n', False),
        (f'"{BIN}"\n', False),  # no opening brace
        ("", False),
    ],
)
def test_file_attaches_to(tmp_path, text, attaches):
    profile = tmp_path / "p"
    profile.write_text(text)
    assert Installer._file_attaches_to(profile, BIN) is attaches


def test_file_attaches_to_unreadable_file(tmp_path):
    assert Installer._file_attaches_to(tmp_path / "absent", BIN) is False


def test_profiles_attaching_and_covering_profile(tmp_path):
    d = tmp_path / "apparmor.d"
    d.mkdir()
    (d / "sub").mkdir()
    (d / "a").write_text(f'profile a "{BIN}" {{\n  userns,\n}}\n')
    (d / "unrelated").write_text("profile x /usr/bin/x {\n}\n")
    assert Installer.profiles_attaching(BIN, apparmor_dir=d) == [str(d / "a")]
    assert Installer.covering_profile(BIN, apparmor_dir=d) == str(d / "a")
    (d / "b").write_text(f'profile b "{BIN}" {{\n}}\n')
    assert Installer.covering_profile(BIN, apparmor_dir=d) is None  # two attach: conflict
    (d / "b").unlink()
    (d / "a").write_text(f'profile a "{BIN}" {{\n}}\n')
    assert Installer.covering_profile(BIN, apparmor_dir=d) is None  # attaches but no userns rule
    assert Installer.profiles_attaching(BIN, apparmor_dir=tmp_path / "nodir") == []


@pytest.mark.parametrize("bad", ['/x"y', "/x\ny", "rel/path", "/x{y}", "/x;y"])
def test_apparmor_profile_text_refuses_unsafe_path(bad):
    with pytest.raises(ValueError, match="Unsafe"):
        Installer.apparmor_profile_text(bad)


def test_apparmor_profile_text_attaches_to_its_own_binary(tmp_path):
    text = Installer.apparmor_profile_text(BIN)
    profile = tmp_path / "rendered"
    profile.write_text(text)
    assert Installer._file_attaches_to(profile, BIN) is True
    assert mod.USERNS_RULE in text


def test_validated_member_path_normalises_harmless_dot_segment():
    # pathlib drops "." parts, so the returned path is already clean
    assert Installer._validated_member_path("top/./a", "top") == PurePosixPath("top/a")
