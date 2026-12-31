"""The Mac node's engine tarball, `scripts/mac_engine_tarball.py`: the parts that run anywhere.

otool's output, the dependency walk, the install_name_tool plan, the packing and the member and
SHA256SUMS checks install.sh makes. The build, the rewrite and the dyld check run on a Mac only
(the script's `build`/`pack`/`sign`/`verify`); nothing here calls the real otool, codesign or cmake.
"""

import hashlib
import importlib.util
import subprocess
import sys
import tarfile
from pathlib import Path

import pytest

REPO = Path(__file__).resolve().parent.parent
SCRIPT = REPO / "scripts" / "mac_engine_tarball.py"
INSTALL_CHECK = r"^/|(^|/)\.\.(/|$)"  # install.sh's grep -E over `tar -tzf`

spec = importlib.util.spec_from_file_location("mac_engine_tarball", SCRIPT)
met = importlib.util.module_from_spec(spec)
spec.loader.exec_module(met)

SERVE_OTOOL = """/build/ragon-serve:
\t/opt/homebrew/opt/pcre2/lib/libpcre2-8.0.dylib (compatibility version 15.0.0, current version 15.0.0)
\t/opt/homebrew/opt/icu4c@77/lib/libicuuc.77.dylib (compatibility version 77.0.0, current version 77.1.0)
\t/System/Library/Frameworks/Metal.framework/Versions/A/Metal (compatibility version 1.0.0, current version 370.0.0)
\t/usr/lib/libc++.1.dylib (compatibility version 1.0.0, current version 1900.180.0)
\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0, current version 1351.0.0)
"""
ICUUC_OTOOL = """/opt/homebrew/Cellar/icu4c@77/77.1/lib/libicuuc.77.1.dylib:
\t/opt/homebrew/opt/icu4c@77/lib/libicuuc.77.dylib (compatibility version 77.0.0, current version 77.1.0)
\t@loader_path/libicudata.77.dylib (compatibility version 77.0.0, current version 77.1.0)
\t/usr/lib/libc++.1.dylib (compatibility version 1.0.0, current version 1900.180.0)
"""


def test_otool_lists_dependencies_without_the_file_or_a_dylibs_own_id():
    assert met.parse_otool_l(SERVE_OTOOL, is_dylib=False) == [
        "/opt/homebrew/opt/pcre2/lib/libpcre2-8.0.dylib",
        "/opt/homebrew/opt/icu4c@77/lib/libicuuc.77.dylib",
        "/System/Library/Frameworks/Metal.framework/Versions/A/Metal",
        "/usr/lib/libc++.1.dylib",
        "/usr/lib/libSystem.B.dylib",
    ]
    assert met.parse_otool_l(ICUUC_OTOOL, is_dylib=True) == [
        "@loader_path/libicudata.77.dylib",
        "/usr/lib/libc++.1.dylib",
    ]


def test_the_closure_follows_libraries_through_each_other_and_skips_macos(tmp_path):
    # A fake Homebrew tree: the opt link resolves to the Cellar file, icudata sits beside icuuc.
    cellar = tmp_path / "Cellar"
    cellar.mkdir()
    for name in ("libpcre2-8.0.dylib", "libicuuc.77.1.dylib", "libicudata.77.1.dylib"):
        (cellar / name).write_bytes(b"\0")
    opt = tmp_path / "opt"
    opt.mkdir()
    (opt / "libpcre2-8.0.dylib").symlink_to(cellar / "libpcre2-8.0.dylib")
    (opt / "libicuuc.77.dylib").symlink_to(cellar / "libicuuc.77.1.dylib")
    (cellar / "libicudata.77.dylib").symlink_to(cellar / "libicudata.77.1.dylib")
    serve = tmp_path / "ragon-serve"
    deps = {
        serve: [
            str(opt / "libpcre2-8.0.dylib"),
            str(opt / "libicuuc.77.dylib"),
            "/usr/lib/libc++.1.dylib",
        ],
        cellar / "libicuuc.77.1.dylib": [
            "@loader_path/libicudata.77.dylib",
            "/usr/lib/libc++.1.dylib",
        ],
        cellar / "libpcre2-8.0.dylib": [],
        cellar / "libicudata.77.1.dylib": [],
    }
    libs = met.closure(serve, lambda p, is_dylib: deps[Path(p)])
    assert set(libs) == {
        cellar / "libpcre2-8.0.dylib",
        cellar / "libicuuc.77.1.dylib",
        cellar / "libicudata.77.1.dylib",
    }
    # Bundled under the names they are loaded by.
    assert sorted(met.bundle_names(libs).values()) == [
        "libicudata.77.dylib",
        "libicuuc.77.dylib",
        "libpcre2-8.0.dylib",
    ]


def test_an_unresolved_rpath_is_named():
    with pytest.raises(SystemExit, match=r"cannot resolve @rpath/libx\.dylib"):
        met.closure(Path("/b/ragon-serve"), lambda p, d: ["@rpath/libx.dylib"])


def test_the_rewrite_makes_the_serve_load_from_its_own_lib_folder():
    uc = "/opt/homebrew/opt/icu4c@77/lib/libicuuc.77.dylib"
    plan = met.rewrite_plan(
        serve_deps=[uc, "/usr/lib/libc++.1.dylib"],
        lib_deps={
            "libicuuc.77.dylib": ["@loader_path/libicudata.77.dylib"],
            "libicudata.77.dylib": [],
        },
        names_by_load={
            uc: "libicuuc.77.dylib",
            "@loader_path/libicudata.77.dylib": "libicudata.77.dylib",
        },
    )
    assert plan == [
        [
            "install_name_tool",
            "-change",
            uc,
            "@executable_path/../lib/libicuuc.77.dylib",
            "bin/ragon-serve",
        ],
        ["install_name_tool", "-id", "@rpath/libicudata.77.dylib", "lib/libicudata.77.dylib"],
        [
            "install_name_tool",
            "-id",
            "@rpath/libicuuc.77.dylib",
            "-change",
            "@loader_path/libicudata.77.dylib",
            "@loader_path/libicudata.77.dylib",
            "lib/libicuuc.77.dylib",
        ],
    ]


def _stage(tmp_path):
    stage = tmp_path / "stage"
    (stage / "bin").mkdir(parents=True)
    (stage / "lib").mkdir()
    (stage / "bin" / "ragon-serve").write_bytes(b"serve")
    (stage / "bin" / "ragon-serve").chmod(0o755)
    (stage / "lib" / "libpcre2-8.0.dylib").write_bytes(b"lib")
    (stage / "sidecars" / "python" / "bin").mkdir(parents=True)
    (stage / "sidecars" / "python" / "bin" / "python3").write_bytes(b"py")
    return stage


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="verifies macOS engine tarball against install.sh POSIX tar/grep pipeline",
)
def test_the_tarball_passes_install_shs_member_check(tmp_path):
    tarball = tmp_path / met.asset_name("0.9.10")
    assert tarball.name == "ragon-engine-macos-arm64-0.9.10.tar.gz"
    members = met.pack(_stage(tmp_path), tarball)
    met.check_members(members)
    listing = subprocess.run(
        ["tar", "-tzf", str(tarball)], capture_output=True, text=True, check=True
    ).stdout
    names = listing.split()
    assert "bin/ragon-serve" in names and "lib/libpcre2-8.0.dylib" in names
    assert subprocess.run(["grep", "-Eq", INSTALL_CHECK], input=listing, text=True).returncode == 1
    with tarfile.open(tarball) as tar:
        serve = tar.getmember("bin/ragon-serve")
        assert serve.mode & 0o111 and serve.uid == 0 and serve.uname == ""


@pytest.mark.parametrize("name", ["/bin/ragon-serve", "../x", "bin/../../x", "bin/.."])
def test_members_outside_the_folder_are_refused(name):
    assert met.bad_member(name)
    with pytest.raises(SystemExit, match="outside"):
        met.check_members(["bin/ragon-serve", "sidecars/python/bin/python3", name])


def test_the_serve_must_be_there_and_nothing_beside_bin_and_lib():
    with pytest.raises(SystemExit, match="no bin/ragon-serve"):
        met.check_members(["lib/libx.dylib", "sidecars/python/bin/python3"])
    with pytest.raises(SystemExit, match="outside bin/, lib/ and sidecars/"):
        met.check_members(["bin/ragon-serve", "sidecars/python/bin/python3", "share/x"])
    assert not met.bad_member("lib/lib..x.dylib")


def test_appledouble_files_are_refused(tmp_path):
    stage = _stage(tmp_path)
    (stage / "lib" / "._libpcre2-8.0.dylib").write_bytes(b"x")
    with pytest.raises(SystemExit, match="AppleDouble"):
        met.pack(stage, tmp_path / "e.tar.gz")


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="verifies macOS engine SHA256SUMS line against install.sh POSIX sh/awk",
)
def test_the_sums_line_is_what_install_shs_awk_reads(tmp_path):
    tarball = tmp_path / met.asset_name("0.9.10")
    met.pack(_stage(tmp_path), tarball)
    line = met.sums_line(tarball)
    assert line == f"{hashlib.sha256(tarball.read_bytes()).hexdigest()}  {tarball.name}\n"
    awk = 'awk -v file="$F" \'{ f = $2; sub(/^\\*/, "", f); if (f == file) { print $1; exit } }\''
    got = subprocess.run(
        ["sh", "-c", awk],
        input="0" * 64 + "  other.tar.gz\n" + line,
        capture_output=True,
        text=True,
        env={"F": tarball.name, "PATH": "/usr/bin:/bin"},
    ).stdout.strip()
    assert got == line.split()[0]
    met.check_sums(tarball, line)
    with pytest.raises(SystemExit, match="does not match"):
        met.check_sums(tarball, "0" * 64 + f"  {tarball.name}\n")
    with pytest.raises(SystemExit, match="no SHA256SUMS line"):
        met.check_sums(tarball, "")


@pytest.mark.parametrize("bad", ["", "../1", "0.9 10", "/x"])
def test_versions_are_plain(bad):
    with pytest.raises(ValueError):
        met.asset_name(bad)


def test_dyld_output_gives_image_paths_only():
    err = (
        "dyld[40708]: <ED0F67FD-70B3-3FA9-98DE-54C1DDEAE37D> /private/tmp/e/bin/ragon-serve\n"
        "dyld[40708]: <D5E8721E-717E-33FA-AFC2-43784CD7EE3A> /private/tmp/e/lib/libpcre2-8.0.dylib\n"
        "dyld[40708]: move loaded to delayed: libcmark-gfm.dylib\n"
        "usage: ragon-serve --model DIR\n"
    )
    assert met.dyld_loaded(err) == [
        "/private/tmp/e/bin/ragon-serve",
        "/private/tmp/e/lib/libpcre2-8.0.dylib",
    ]


def test_codesign_is_ad_hoc_by_default_and_hardened_with_an_identity(tmp_path):
    target = tmp_path / "ragon-serve"
    assert met.codesign_cmd(target) == ["codesign", "--force", "--sign", "-", str(target)]
    cmd = met.codesign_cmd(target, "ABCDEF", "/tmp/ragon.keychain")
    assert cmd[:5] == ["codesign", "--force", "--sign", "ABCDEF", "--keychain"]
    assert "--timestamp" in cmd and cmd[cmd.index("--options") + 1] == "runtime"
    assert cmd[-1] == str(target)
    assert "--keychain" not in met.codesign_cmd(target, "ABCDEF")


def test_a_failed_command_prints_its_output_before_raising(capsys):
    # A CI log shows only stderr: cmake's own error must reach it (the 12-15 proof run showed a bare traceback).
    fail_cmd = (
        [
            sys.executable,
            "-c",
            "import sys; sys.stderr.write('configure-said-this\\n'); raise SystemExit(3)",
        ]
        if sys.platform == "win32"
        else ["sh", "-c", "echo configure-said-this >&2; exit 3"]
    )
    with pytest.raises(subprocess.CalledProcessError):
        met.run(fail_cmd)
    assert "configure-said-this" in capsys.readouterr().err


def test_the_tarball_carries_sidecars_and_verification_requires_them(tmp_path):
    # Row 11: the packer dropped top-level sidecars/, so Mac nodes never got the sidecar daemons.
    stage = _stage(tmp_path)
    (stage / "sidecars" / "platform.json").write_text("{}")
    members = met.pack(stage, tmp_path / "e.tar.gz")
    assert "sidecars/python/bin/python3" in members and "sidecars/platform.json" in members
    met.check_members(members)
    with pytest.raises(SystemExit, match="sidecars"):
        met.check_members(["bin/ragon-serve", "lib/libx.dylib"])


def test_only_real_macho_files_are_checked_with_otool_and_codesign(tmp_path):
    # Sidecar data files (sources, JSON, text) are in the tarball but are no Mach-O binaries.
    thin = tmp_path / "thin.so"
    thin.write_bytes(b"\xcf\xfa\xed\xfe" + b"\0" * 12)
    fat = tmp_path / "fat"
    fat.write_bytes(b"\xca\xfe\xba\xbe" + (2).to_bytes(4, "big") + b"\0" * 8)
    klass = tmp_path / "A.class"
    klass.write_bytes(b"\xca\xfe\xba\xbe" + (65).to_bytes(4, "big"))
    assert met.is_macho(thin) and met.is_macho(fat)
    for name, body in {
        "x.py": b"import os\n",
        "p.json": b"{}",
        "e": b"",
        "s.sh": b"#!/bin/sh\n",
    }.items():
        (tmp_path / name).write_bytes(body)
        assert not met.is_macho(tmp_path / name)
    assert not met.is_macho(klass) and not met.is_macho(tmp_path / "missing")


def test_rpath_dependencies_resolve_inside_the_bundle(tmp_path):
    # The pinned _tkinter extension loads @rpath/libtcl9tk9.0.dylib with LC_RPATH @loader_path/../..
    root = tmp_path / "root"
    ext = root / "sidecars/python/lib/python3.12/lib-dynload/_tkinter.so"
    ext.parent.mkdir(parents=True)
    ext.touch()
    (root / "sidecars/python/lib/libtcl9tk9.0.dylib").touch()
    dep, rp = "@rpath/libtcl9tk9.0.dylib", ["@loader_path/../.."]
    met.check_dependency("x", dep, ext, rp, root)
    with pytest.raises(SystemExit, match="not in the tarball"):
        met.check_dependency("x", dep, ext, [], root)
    with pytest.raises(SystemExit, match="not in the tarball"):
        met.check_dependency("x", "@rpath/libnone.dylib", ext, rp, root)
    (tmp_path / "outside.dylib").touch()
    with pytest.raises(SystemExit, match="outside the tarball"):
        met.check_dependency(
            "x", "@rpath/outside.dylib", ext, ["@loader_path/../../../../../.."], root
        )
    with pytest.raises(SystemExit, match="still loads"):
        met.check_dependency("x", "/opt/homebrew/lib/libz.dylib", ext, rp, root)


OTOOL_L_DYLIB = """libitcl.dylib:
Load command 3
          cmd LC_ID_DYLIB
      cmdsize 48
         name libitcl4.3.8.dylib (offset 24)
Load command 12
          cmd LC_LOAD_DYLIB
      cmdsize 56
         name /usr/lib/libSystem.B.dylib (offset 24)
Load command 13
          cmd LC_LOAD_WEAK_DYLIB
      cmdsize 56
         name @rpath/libtcl9.0.dylib (offset 24)
libitcl.dylib (architecture x86_64):
Load command 12
          cmd LC_LOAD_DYLIB
      cmdsize 56
         name /usr/lib/libSystem.B.dylib (offset 24)
"""


def test_a_sidecar_dylibs_own_id_is_not_a_dependency():
    assert met.parse_otool_load_commands(OTOOL_L_DYLIB) == [
        "/usr/lib/libSystem.B.dylib",
        "@rpath/libtcl9.0.dylib",
    ]


def test_every_sidecar_macho_is_signed_before_packing(tmp_path, monkeypatch):
    stage = tmp_path / "stage"
    lib = stage / "sidecars/python/lib"
    lib.mkdir(parents=True)
    (lib / "etree.so").write_bytes(b"\xcf\xfa\xed\xfe" + b"\0" * 12)
    (lib / "link.so").symlink_to("etree.so")
    (lib / "x.py").write_text("import os\n")
    calls = []
    monkeypatch.setattr(met, "run", lambda cmd, cwd=None: calls.append(cmd) or "")
    signed = met.sign_sidecars(stage, "ID", "kc")
    assert signed == [lib / "etree.so"]
    assert calls == [met.codesign_cmd(lib / "etree.so", "ID", "kc")]
    calls.clear()
    met.sign_sidecars(stage)
    assert calls == [["codesign", "--force", "--sign", "-", str(lib / "etree.so")]]


def _cli(*args):
    """The script as the release workflow starts it: its own process and command line."""
    return subprocess.run(
        [sys.executable, str(SCRIPT), *map(str, args)], capture_output=True, text=True
    )


@pytest.mark.parametrize("command", [(), ("build",), ("pack",), ("sign",), ("verify",)])
def test_the_command_line_starts(command):
    # `--sidecars` was registered twice: argparse refused it and every command stopped.
    done = _cli(*command, "--help")
    assert done.returncode == 0, done.stderr
    assert ("--sidecars" in done.stdout) == (command in {("build",), ("pack",)})


@pytest.mark.parametrize("command", [("build", "--engine-src", "e"), ("pack", "--serve", "s")])
def test_build_and_pack_refuse_to_run_without_the_sidecars(command):
    done = _cli(*command, "--version", "0.9.12", "--out", "o")
    assert done.returncode == 2
    assert "the following arguments are required: --sidecars" in done.stderr


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in serve is a shell script")
def test_verify_runs_on_a_tarball_from_the_command_line(tmp_path):
    # No Mach-O member, so otool and codesign are not needed; the serve prints what dyld would.
    stage = _stage(tmp_path)
    (stage / "bin" / "ragon-serve").write_text(
        "#!/bin/sh\n"
        'root=$(cd "$(dirname "$0")/.." && pwd)\n'
        'echo "dyld[1]: <0> $root/lib/libpcre2-8.0.dylib" >&2\n'
    )
    tarball = tmp_path / met.asset_name("0.9.12")
    met.pack(stage, tarball)
    sums = tarball.with_name(tarball.name + ".sha256")
    sums.write_text(met.sums_line(tarball))
    done = _cli("verify", tarball)
    assert done.returncode == 0, done.stderr
    assert f"verified {tarball.name}" in done.stdout
    sums.write_text("0" * 64 + f"  {tarball.name}\n")
    assert _cli("verify", tarball).returncode != 0


MACHO = b"\xcf\xfa\xed\xfe"


@pytest.fixture
def signing(tmp_path, monkeypatch):
    """A packed tarball and stand-ins for macOS's codesign and otool, for the script's own process.

    codesign appends `signed by <identity>` to the file, or with --verify looks for it.
    """
    stage = _stage(tmp_path)
    serve = stage / "bin/ragon-serve"
    serve.write_text(f'#!/bin/sh\ntouch "{tmp_path}/started"\n')
    (stage / "sidecars/python/bin/python3").write_bytes(MACHO + b"py")
    (stage / "sidecars/python/bin/python3").chmod(0o755)
    (stage / "sidecars/python/notes.txt").write_text("text")
    tools = tmp_path / "tools"
    tools.mkdir()
    (tools / "otool").write_text("#!/bin/sh\nexit 0\n")
    (tools / "codesign").write_text(
        "#!/bin/sh\n"
        f'echo "$*" >> "{tmp_path}/codesign.log"\n'
        'for file in "$@"; do :; done\n'
        'case "$1" in\n'
        '    --verify) exec grep -aq "signed by" "$file";;\n'
        '    --force) [ -z "$REFUSE" ] || exit 1; printf "signed by %s" "$3" >> "$file";;\n'
        "    *) exit 64;;\n"
        "esac\n"
    )
    for tool in tools.iterdir():
        tool.chmod(0o755)
    monkeypatch.setenv("PATH", f"{tools}:/usr/bin:/bin")
    monkeypatch.delenv("MAC_SIGN_IDENTITY", raising=False)
    monkeypatch.delenv("MAC_SIGN_KEYCHAIN", raising=False)
    (tmp_path / "dist").mkdir()
    tarball = tmp_path / "dist" / met.asset_name("0.9.13")
    met.pack(stage, tarball)
    return tarball


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in tools are shell scripts")
@pytest.mark.xfail(
    sys.platform == "darwin",
    strict=True,
    raises=AssertionError,
    reason="bug #6581: BSD grep misses the signature marker in a UTF-8 locale",
)
def test_a_built_tarball_is_signed_whole_and_nothing_of_it_is_started(
    tmp_path, signing, monkeypatch
):
    """#3944: the signing job has the identity, so no program of the tarball may run there."""
    monkeypatch.setenv("LC_ALL", "en_US.UTF-8")
    monkeypatch.setenv("MAC_SIGN_IDENTITY", "ABCDEF")
    monkeypatch.setenv("MAC_SIGN_KEYCHAIN", "/tmp/k.keychain")
    with tarfile.open(signing) as tar:
        before = {m.name: (m.mode & 0o755, m.type) for m in tar.getmembers()}
    done = _cli("sign", signing)
    assert done.returncode == 0, done.stderr
    assert not (tmp_path / "started").exists()
    with tarfile.open(signing) as tar:
        assert {m.name: (m.mode & 0o755, m.type) for m in tar.getmembers()} == before
        for name in ("bin/ragon-serve", "lib/libpcre2-8.0.dylib", "sidecars/python/bin/python3"):
            assert tar.extractfile(name).read().endswith(b"signed by ABCDEF"), name
        assert tar.extractfile("sidecars/python/notes.txt").read() == b"text"
    calls = (tmp_path / "codesign.log").read_text().splitlines()
    made = [call for call in calls if call.startswith("--force")]
    assert len(made) == 3
    for call in made:
        assert "--sign ABCDEF --keychain /tmp/k.keychain --timestamp --options runtime" in call
    # The sums line is of the signed file, and it is the only tarball there.
    met.check_sums(signing, signing.with_name(signing.name + ".sha256").read_text())
    assert sorted(p.name for p in signing.parent.iterdir()) == [
        signing.name,
        signing.name + ".sha256",
    ]


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in tools are shell scripts")
@pytest.mark.parametrize("why", ["no identity", "codesign refuses", "a link", "a member outside"])
def test_a_tarball_that_cannot_be_signed_stays_as_it_was(tmp_path, signing, monkeypatch, why):
    if why != "no identity":
        monkeypatch.setenv("MAC_SIGN_IDENTITY", "ABCDEF")
    if why == "codesign refuses":
        monkeypatch.setenv("REFUSE", "1")
    if why in ("a link", "a member outside"):
        with tarfile.open(signing, "w:gz") as tar:
            for name in (met.SERVE, met.SIDECAR_PYTHON):
                tar.add(tmp_path / "stage" / name, arcname=name)
            info = tarfile.TarInfo("lib/more" if why == "a link" else "../outside")
            if why == "a link":
                info.type, info.linkname = tarfile.SYMTYPE, "/etc"
            tar.addfile(info)
    before = signing.read_bytes()
    done = _cli("sign", signing)
    assert done.returncode != 0
    wanted = {
        "no identity": "MAC_SIGN_IDENTITY",
        "codesign refuses": "codesign",
        "a link": "lib/more: a link",
        "a member outside": "members outside",
    }
    assert wanted[why] in done.stderr
    assert signing.read_bytes() == before
    assert not (tmp_path / "started").exists()
