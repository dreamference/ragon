"""The native forge (Windows first) stays the Linux nodes' forge.

The pin builds the release the Linux image runs, the native manager's constants and backup secrets
are the Linux side's, the Linux `app.ini` renders the Rust parity test compares against are what
Python renders today, and the Windows patch set only adds Windows files and keeps the Unix ones off
Windows. Spec: specs/DREAMFERENCE_RAGON_NODE_SIDECARS.md, owner answers Q7 and Q20-Q24 of 2026-12-15;
forge/windows/README.md.
"""

import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.forge import forge_backup, forge_settings
from dreamference.forge.forge_app_ini import SECRET_KEYS, ForgeAppIni

ROOT = Path(__file__).resolve().parents[1]
NATIVE = ROOT / "forge" / "windows" / "forgejo"
CRATE = ROOT / "forge" / "windows" / "ragon-forge"


def pin() -> dict[str, str]:
    values = {}
    for line in (NATIVE / "forge.pin").read_text(encoding="utf-8").splitlines():
        if line and not line.startswith("#") and "=" in line:
            key, value = line.split("=", 1)
            values[key] = value.strip('"')
    return values


def rust_const(file: str, name: str) -> str:
    text = (CRATE / "src" / file).read_text(encoding="utf-8")
    match = re.search(rf"pub const {name}: [^=]+= ([^;]+);", text)
    assert match, f"{name} not in {file}"
    return match.group(1).strip().strip('"')


def test_the_pin_is_the_linux_images_release():
    tag = forge_settings.FORGE_IMAGE.split(":", 1)[1].split("-", 1)[0]
    assert pin()["FORGE_TAG"] == f"v{tag}"
    assert rust_const("settings.rs", "FORGE_VERSION") == tag
    assert re.fullmatch(r"[0-9a-f]{40}", pin()["FORGE_COMMIT"])


def test_the_build_uses_the_linux_binarys_tags():
    # `forgejo --version` in the Linux image lists these four.
    assert pin()["FORGE_TAGS"].split() == [
        "bindata",
        "timetzdata",
        "sqlite",
        "sqlite_unlock_notify",
    ]
    for key in ("GO_LINUX_AMD64_SHA256", "GO_LINUX_ARM64_SHA256", "ZIG_X86_64_LINUX_SHA256"):
        assert re.fullmatch(r"[0-9a-f]{64}", pin()[key])


@pytest.mark.parametrize(
    ("name", "value"),
    [
        ("HTTP_PORT", forge_settings.HTTP_PORT),
        ("SSH_PORT", forge_settings.SSH_PORT),
        ("SERVICE_TYPE", forge_settings.SERVICE_TYPE),
        ("ROLE_RECORD", forge_settings.ROLE_RECORD),
        ("ROLE_MIRROR", forge_settings.ROLE_MIRROR),
        ("WEB_PATH", forge_settings.WEB_PATH),
        ("ARTEFACT_DAYS_RECORD", forge_settings.ARTEFACT_DAYS_RECORD),
        ("ARTEFACT_DAYS_MIRROR", forge_settings.ARTEFACT_DAYS_MIRROR),
        ("MEMORY_SHARE_MIB", int(forge_settings.MEMORY_CAP_GIB * 1024)),
    ],
)
def test_the_native_constants_are_the_linux_ones(name, value):
    assert rust_const("settings.rs", name) == str(value)


def test_a_set_carries_the_same_secrets_on_both_sides():
    text = (CRATE / "src" / "backup.rs").read_text(encoding="utf-8")
    files = re.search(r"pub const SECRET_FILES: \[&str; \d+\] =\s*\[([^\]]+)\]", text).group(1)
    assert re.findall(r'"([^"]+)"', files) == list(forge_backup.SECRET_FILES)
    assert rust_const("backup.rs", "DENYLIST_KEY") == forge_backup.DENYLIST_KEY
    assert rust_const("backup.rs", "BUNDLE_LIMIT_BYTES").replace(" ", "") == "200*1000*1000"
    assert forge_backup.BUNDLE_LIMIT_BYTES == 200 * 1000 * 1000


@pytest.mark.parametrize("role", ["record", "mirror"])
def test_the_recorded_linux_render_is_what_python_renders(role):
    secrets = {f"{section}.{key}": f"{key}-value" for section, key in SECRET_KEYS}
    recorded = (CRATE / "tests" / "fixtures" / f"linux-{role}-app.ini").read_text(encoding="utf-8")
    assert ForgeAppIni.render("node", role, secrets) == recorded


def test_the_windows_patches_only_add_windows_files_and_fence_the_unix_ones():
    patches = sorted((NATIVE / "patches").glob("*.patch"))
    assert [p.name[:4] for p in patches] == [f"{n:04d}" for n in range(1, len(patches) + 1)]
    for patch in patches:
        text = patch.read_text(encoding="utf-8")
        touched = re.findall(r"^diff --git a/(\S+) b/", text, re.M)
        assert touched and all(
            t.startswith("modules/") or t.endswith("_test.go") for t in touched
        ), patch.name
        for new in re.findall(r"^\+\+\+ b/(\S+)\n@@ -0,0", text, re.M):
            assert new.endswith("_windows.go"), new
        added = [t for t in touched if t.endswith("_windows.go")]
        if all(t.endswith("_test.go") for t in touched):
            # A test-only patch keeps Unix-only tests off Windows and changes nothing else.
            assert "+//go:build !windows" in text and not re.search(r"^-[^-]", text, re.M), (
                patch.name
            )
        else:
            assert added, f"{patch.name} adds no Windows file"
        for name in added:
            body = text.split(f"b/{name}", 1)[1]
            assert "+//go:build windows" in body.split("diff --git", 1)[0]
        assert "From: dgxcoder <dgxcoder@dreamference.ai>" in text


@pytest.mark.skipif(
    sys.platform == "win32", reason="forge/native/build.sh is a POSIX bash release-build script"
)
def test_the_build_plan_checks_the_pin_and_applies_every_patch(tmp_path):
    result = subprocess.run(
        [
            "bash",
            str(NATIVE / "build.sh"),
            "windows-amd64",
            str(tmp_path / "w"),
            str(tmp_path / "o"),
        ],
        env={**os.environ, "DRY_RUN": "1"},
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
        timeout=60,
    )
    assert result.returncode == 0, result.stderr
    plan = result.stdout
    assert "check sha-256" in plan and "check HEAD of" in plan
    assert plan.count(" apply --whitespace=nowarn ") == len(
        list((NATIVE / "patches").glob("*.patch"))
    )
    assert "pe_normalize.py" in plan
    assert "TAGS=bindata\\ timetzdata\\ sqlite\\ sqlite_unlock_notify" in plan
    assert "forgejo-windows-amd64.exe" in plan


@pytest.mark.skipif(sys.platform == "win32", reason="build.sh is a POSIX bash release-build script")
@pytest.mark.parametrize("cut", [2, 9])
def test_the_build_clones_again_when_the_server_cuts_the_connection(tmp_path, cut):
    """Tracker #5333: HTTP/2 CANCEL ended the build. A git that never answers still ends it."""
    bin_dir, work = tmp_path / "bin", tmp_path / "w"
    bin_dir.mkdir()
    work.mkdir()
    # Stand-ins: a git that fails `cut` clones and leaves a folder, and the downloads, already there.
    fakes = {
        "git": f"""
[ "$1" = clone ] || {{ echo 0000; exit 0; }}
for last; do :; done
[ ! -e "$last" ] || {{ echo "the folder is not empty" >&2; exit 1; }}
mkdir "$last"; echo clone >> "{tmp_path}/calls"
[ "$(wc -l < "{tmp_path}/calls")" -gt {cut} ] || {{ echo "error: RPC failed; CANCEL (err 8)" >&2; exit 128; }}
""",
        "curl": 'for last; do :; done; : > "$last"',
        "sha256sum": "cat >/dev/null",
        "tar": "exit 0",
        "sleep": "exit 0",
    }
    for name, text in fakes.items():
        (bin_dir / name).write_text(f"#!/bin/sh\n{text}\n", encoding="utf-8")
        (bin_dir / name).chmod(0o755)
    env = {**os.environ, "PATH": f"{bin_dir}:{os.environ['PATH']}"}
    if cut == 2:
        # A check line larger than a pipe buffer makes an unread pipe fail even on a quiet host.
        checksum = "0" * (2**21)
        test_pin = tmp_path / "forge.pin"
        test_pin.write_text(
            (NATIVE / "forge.pin").read_text(encoding="utf-8")
            + f"\nGO_LINUX_AMD64_SHA256={checksum}\nGO_LINUX_ARM64_SHA256={checksum}\n",
            encoding="utf-8",
        )
        env["RAGON_FORGE_PIN"] = str(test_pin)
    result = subprocess.run(
        ["bash", str(NATIVE / "build.sh"), "windows-amd64", str(work), str(tmp_path / "o")],
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
        timeout=60,
    )
    assert result.returncode == 1, result.stderr
    assert len((tmp_path / "calls").read_text(encoding="utf-8").splitlines()) == 3
    # A clone that came through goes on to the check of its commit, which this git does not pass.
    assert ("the pin says" in result.stderr) == (cut < 3)
    assert ("could not be cloned" in result.stderr) == (cut >= 3)


@pytest.mark.skipif(
    sys.platform == "win32", reason="forge/native/build.sh is a POSIX bash release-build script"
)
def test_the_build_refuses_an_unknown_target(tmp_path):
    result = subprocess.run(
        ["bash", str(NATIVE / "build.sh"), "plan9-amd64", str(tmp_path), str(tmp_path)],
        env={**os.environ, "DRY_RUN": "1"},
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
        timeout=60,
    )
    assert result.returncode == 2 and "unknown target" in result.stderr


def _pe(stamp: int, guid: bytes, code: bytes) -> bytes:
    """A minimal PE32+ file: one section holding a debug directory (CodeView, REPRO) and code."""
    import struct

    pe, optional_size, section_raw = 0x40, 240, 0x200
    out = bytearray(0x400)
    out[:2] = b"MZ"
    struct.pack_into("<I", out, 0x3C, pe)
    out[pe : pe + 4] = b"PE\0\0"
    struct.pack_into("<HHI", out, pe + 4, 0x8664, 1, stamp)
    struct.pack_into("<H", out, pe + 20, optional_size)
    optional = pe + 24
    struct.pack_into("<H", out, optional, 0x20B)
    struct.pack_into("<II", out, optional + 112 + 6 * 8, 0x1000, 56)
    struct.pack_into(
        "<8sIIII", out, optional + optional_size, b".rdata", 0x200, 0x1000, 0x200, section_raw
    )
    rsds = section_raw + 64
    struct.pack_into("<IIHHIIII", out, section_raw, 0, stamp, 0, 0, 2, 24, 0x1040, rsds)
    struct.pack_into("<IIHHIIII", out, section_raw + 28, 0, stamp, 0, 0, 16, 0, 0, 0)
    out[rsds : rsds + 4] = b"RSDS"
    out[rsds + 4 : rsds + 20] = guid
    out[0x300 : 0x300 + len(code)] = code
    return bytes(out)


def test_pe_normalize_makes_the_stamps_depend_on_the_code_alone():
    import importlib.util

    spec = importlib.util.spec_from_file_location("pe_normalize", NATIVE / "pe_normalize.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    one = module.normalize(_pe(111, b"a" * 16, b"code"), 1765000000)
    two = module.normalize(_pe(222, b"b" * 16, b"code"), 1765000000)
    other = module.normalize(_pe(111, b"a" * 16, b"edoc"), 1765000000)
    assert one == two
    assert one != other
    stamps, guids = module.stamp_fields(one)
    assert len(stamps) == 3 and len(guids) == 1
    import struct

    assert all(struct.unpack_from("<I", one, s)[0] == 1765000000 for s in stamps)
    with pytest.raises(ValueError):
        module.normalize(b"not a pe file" * 10, 0)


@pytest.mark.skipif(
    sys.platform == "win32" or shutil.which("unzip") is None,
    reason="forge/native/stage.sh requires POSIX bash and unzip",
)
@pytest.mark.skipif(shutil.which("sha256sum") is None, reason="Forge staging uses sha256sum")
def test_stage_lays_out_the_forge_with_busybox_as_sh_and_awk(tmp_path):
    import zipfile

    cache = tmp_path / "cache"
    cache.mkdir()
    pin_values = pin()
    zip_path = cache / f"MinGit-{pin_values['MINGIT_VERSION']}-busybox-64-bit.zip"
    with zipfile.ZipFile(zip_path, "w") as z:
        z.writestr("LICENSE.txt", "licence")
        z.writestr("ucrt64/bin/busybox.exe", "busybox")
        z.writestr("cmd/git.exe", "git")
    digest = __import__("hashlib").sha256(zip_path.read_bytes()).hexdigest()
    fake_pin = tmp_path / "forge.pin"
    fake_pin.write_text(
        (NATIVE / "forge.pin").read_text().replace(pin_values["MINGIT_BUSYBOX_64_SHA256"], digest),
        encoding="utf-8",
    )
    forgejo = tmp_path / "forgejo.exe"
    forgejo.write_text("forgejo", encoding="utf-8")
    out = tmp_path / "out"
    env = {**os.environ, "RAGON_FORGE_PIN": str(fake_pin), "MINGIT_CACHE": str(cache)}
    result = subprocess.run(
        ["bash", str(NATIVE / "stage.sh"), "windows-amd64", str(out), str(forgejo), "-"],
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
        timeout=60,
    )
    assert result.returncode == 0, result.stderr
    assert (out / "forge" / "bin" / "sh.exe").read_text(encoding="utf-8") == "busybox"
    for name in ("awk", "bash", "env"):
        assert (out / "forge" / "bin" / f"{name}.exe").read_text(encoding="utf-8") == "busybox"
    assert (out / "forge" / "git" / "cmd" / "git.exe").is_file()
    assert not (out / "ragon-forge.exe").exists()
    sums = (out / "SHA256SUMS").read_text(encoding="utf-8")
    assert "forge/forgejo.exe" in sums and "ragon-forge.exe" not in sums
    assert pin_values["FORGE_COMMIT"] in (out / "forge" / "SOURCE.txt").read_text(encoding="utf-8")


ANONYMITY_DIR = "C:/ProgramData/Ragon/forge/data/ragon"


def test_the_native_anonymity_hook_and_patterns_are_pythons():
    from dreamference.forge.forge_anonymity import ForgeAnonymity

    fixtures = CRATE / "tests" / "fixtures"
    exempt = ["tests/test_anonymity.py", "with space.txt"]
    renders = {
        "hook-full.sh": ForgeAnonymity.hook_script("full", exempt, True, ANONYMITY_DIR),
        "hook-denylist.sh": ForgeAnonymity.hook_script("denylist", exempt, False, ANONYMITY_DIR),
        "hook-off.sh": ForgeAnonymity.hook_script("off", [], False, ANONYMITY_DIR),
        "hook-off-roots.sh": ForgeAnonymity.hook_script("off", [], True, ANONYMITY_DIR),
    }
    for name, text in renders.items():
        assert (fixtures / name).read_text(encoding="utf-8") == text, (
            f"{name}: re-render it from forge_anonymity.py"
        )
    generic = (CRATE / "src" / "anonymity-generic.pcre").read_text(encoding="utf-8")
    assert generic == "\n".join(ForgeAnonymity.generic_patterns()) + "\n"


def _pe_normalize():
    import importlib.util

    spec = importlib.util.spec_from_file_location("pe_normalize", NATIVE / "pe_normalize.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_pe_normalize_rejects_a_file_with_a_bad_pe_signature_or_a_debug_rva_off_every_section():
    import struct

    module = _pe_normalize()
    good = _pe(1, b"a" * 16, b"code")
    no_signature = bytearray(good)
    no_signature[0x40:0x44] = b"XX\0\0"
    with pytest.raises(ValueError, match="PE signature"):
        module.normalize(bytes(no_signature), 0)
    off_section = bytearray(good)
    # data directory 6 (debug) points at an RVA no section holds
    struct.pack_into("<II", off_section, 0x40 + 24 + 112 + 6 * 8, 0x9000, 56)
    with pytest.raises(ValueError, match="no section"):
        module.normalize(bytes(off_section), 0)


def test_pe_normalize_main_rewrites_the_file_in_place_and_refuses_wrong_arguments(tmp_path):
    exe = tmp_path / "forgejo.exe"
    exe.write_bytes(_pe(111, b"a" * 16, b"code"))
    script = str(NATIVE / "pe_normalize.py")
    done = subprocess.run(
        [sys.executable, script, str(exe), "1765000000"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
        timeout=60,
    )
    assert done.returncode == 0, done.stderr
    assert exe.read_bytes() == _pe_normalize().normalize(_pe(111, b"a" * 16, b"code"), 1765000000)
    before = exe.read_bytes()
    bad = subprocess.run(
        [sys.executable, script, str(exe)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
        timeout=60,
    )
    assert bad.returncode == 2 and "pe_normalize.py" in bad.stderr
    assert exe.read_bytes() == before


@pytest.mark.skipif(sys.platform == "win32", reason="forge/windows stage.sh is a POSIX bash script")
@pytest.mark.skipif(shutil.which("sha256sum") is None, reason="Forge staging uses sha256sum")
def test_stage_refuses_an_unknown_target_a_missing_forgejo_and_a_wrong_zip_sum(tmp_path):
    forgejo = tmp_path / "forgejo.exe"
    forgejo.write_text("forgejo", encoding="utf-8")
    cache = tmp_path / "cache"
    cache.mkdir()
    pin_values = pin()
    # a cached zip whose sum differs from the pin: the script must not use it (it then tries the
    # download, which a bogus tag fails), and must not lay out anything
    (cache / f"MinGit-{pin_values['MINGIT_VERSION']}-busybox-64-bit.zip").write_bytes(b"tampered")
    fake_pin = tmp_path / "forge.pin"
    fake_pin.write_text(
        (NATIVE / "forge.pin").read_text(encoding="utf-8") + "\nMINGIT_TAG=v0.0.0.not-a-release\n",
        encoding="utf-8",
    )
    curl = tmp_path / "curl"
    curl.write_text(
        '#!/bin/sh\n[ "${no_proxy:-${NO_PROXY:-}}" != "*" ] || exit 28\n'
        'echo "fixture curl: refusing download" >&2\nexit 7\n',
        encoding="utf-8",
    )
    curl.chmod(0o700)
    env = {
        **os.environ,
        "RAGON_FORGE_PIN": str(fake_pin),
        "MINGIT_CACHE": str(cache),
        "PATH": str(tmp_path) + os.pathsep + os.environ["PATH"],
        "NO_PROXY": "",
        "no_proxy": "",
        "HTTPS_PROXY": "http://127.0.0.1:9",
        "https_proxy": "http://127.0.0.1:9",
    }

    def run(*args):
        return subprocess.run(
            ["bash", str(NATIVE / "stage.sh"), *args],
            env=env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=False,
            timeout=60,
        )

    unknown = run("linux-amd64", str(tmp_path / "o1"), str(forgejo), "-")
    assert unknown.returncode == 2 and "unknown target" in unknown.stderr
    missing = run("windows-amd64", str(tmp_path / "o2"), str(tmp_path / "nope.exe"), "-")
    assert missing.returncode == 1 and "is missing" in missing.stderr
    tampered = run("windows-amd64", str(tmp_path / "o3"), str(forgejo), "-")
    assert tampered.returncode == 7, tampered.stderr
    assert "fixture curl: refusing download" in tampered.stderr
    assert not (tmp_path / "o3" / "forge" / "bin").exists()
